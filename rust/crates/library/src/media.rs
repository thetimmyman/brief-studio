use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::NaiveDate;
use rusqlite::{OptionalExtension, params};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use studio::runner::{STOP_POLL, stop_requested};
use studio::voice::{RATE, encode_wav};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::config::{expand_tilde, hex_encode, percent_encode, random_alnum, sha256_hex};
use crate::db::{self, Chapter, Cut, Database, Film, Note, date_to_db, uuid_to_db};
use crate::error::LibraryError;

const MAX_RANGES: usize = 16;
const STREAM_CHUNK: usize = 256 * 1024;
const MAX_FFPROBE_OUT: usize = 1024 * 1024;
const MAX_THUMB_OUT: usize = 16 * 1024 * 1024;
const MAX_PCM_OUT: usize = 32 * 1024 * 1024;
const RATE_USIZE: usize = RATE as usize;

#[derive(Debug, Clone)]
pub struct MovieInfo {
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChapterInput {
    #[serde(deserialize_with = "seconds")]
    pub start: f64,
    #[serde(deserialize_with = "text")]
    pub title: String,
    #[serde(default, deserialize_with = "text")]
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestCut {
    pub path: String,
    #[serde(deserialize_with = "text")]
    pub label: String,
    #[serde(default, deserialize_with = "text")]
    pub version: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default, deserialize_with = "optional_seconds")]
    pub poster_at: Option<f64>,
    #[serde(default)]
    pub chapters: Vec<ChapterInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFile {
    pub path: String,
    #[serde(deserialize_with = "text")]
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFilm {
    #[serde(default)]
    pub key: Option<String>,
    pub title: String,
    #[serde(default)]
    pub collection: String,
    pub date: String,
    pub cuts: Vec<ManifestCut>,
    #[serde(default)]
    pub files: Vec<ManifestFile>,
}

/// People write a version as `2` and a time as `"3"`, so both spellings count.
fn text<'de, D: Deserializer<'de>>(source: D) -> Result<String, D::Error> {
    match Value::deserialize(source)? {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        _ => Err(D::Error::custom("expected text")),
    }
}

fn optional_seconds<'de, D: Deserializer<'de>>(source: D) -> Result<Option<f64>, D::Error> {
    let number = match Value::deserialize(source)? {
        Value::Null => return Ok(None),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
    number
        .map(Some)
        .ok_or_else(|| D::Error::custom("expected a time in seconds"))
}

fn seconds<'de, D: Deserializer<'de>>(source: D) -> Result<f64, D::Error> {
    optional_seconds(source)?.ok_or_else(|| D::Error::custom("expected a time in seconds"))
}

pub trait ProcessRunner: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        program: &OsStr,
        args: &[OsString],
        cwd: Option<&Path>,
        env: &[(OsString, OsString)],
        stdin_bytes: Option<Vec<u8>>,
        timeout: Duration,
        max_stdout: usize,
    ) -> Result<Vec<u8>, LibraryError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PgProcessRunner;

impl ProcessRunner for PgProcessRunner {
    fn run(
        &self,
        program: &OsStr,
        args: &[OsString],
        cwd: Option<&Path>,
        env: &[(OsString, OsString)],
        stdin_bytes: Option<Vec<u8>>,
        timeout: Duration,
        max_stdout: usize,
    ) -> Result<Vec<u8>, LibraryError> {
        run_command_pg_sync(program, args, cwd, env, stdin_bytes, timeout, max_stdout)
    }
}

fn os_args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

pub fn fingerprint(meta: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mtime_ns = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
        format!("{}:{}:{}:{mtime_ns}", meta.dev(), meta.ino(), meta.size())
    }
    #[cfg(not(unix))]
    {
        let ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        format!("0:0:{}:{ns}", meta.len())
    }
}

pub fn identify(path: &Path) -> Result<(PathBuf, String, String), LibraryError> {
    let expanded = expand_tilde(path.to_path_buf());
    let (mut file, canon) = fs::canonicalize(&expanded)
        .and_then(|canon| Ok((File::open(&canon)?, canon)))
        .map_err(LibraryError::file(&expanded))?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(LibraryError::InvalidMedia("Select a regular file."));
    }
    let original = fingerprint(&before);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    if fingerprint(&file.metadata()?) != original || fingerprint(&fs::metadata(&canon)?) != original
    {
        return Err(LibraryError::InvalidMedia(
            "A source changed. Retry when the export is complete.",
        ));
    }
    Ok((canon, original, hex_encode(&hasher.finalize())))
}

/// Whether a stored fingerprint still describes a file. The first part is the device
/// number, which a disk can change at every start of the computer, so it does not count.
pub fn same_fingerprint(stored: &str, current: &str) -> bool {
    match (stored.split_once(':'), current.split_once(':')) {
        (Some((_, stored)), Some((_, current))) => stored == current,
        _ => false,
    }
}

/// Why a film or file of the library does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileProblem {
    Missing,
    Changed,
}

impl FileProblem {
    pub fn is_changed(&self) -> bool {
        *self == Self::Changed
    }

    pub fn word(&self) -> &'static str {
        match self {
            Self::Missing => "Missing",
            Self::Changed => "Changed",
        }
    }

    /// Ends a sentence that starts with the file.
    pub fn verdict(&self) -> &'static str {
        match self {
            Self::Missing => "is missing",
            Self::Changed => "was changed",
        }
    }
}

/// Opens a file only if it is still the one the library recorded.
pub fn open_recorded(path: &str, stored: &str) -> Result<(File, u64), FileProblem> {
    let file = File::open(path).map_err(|_| FileProblem::Missing)?;
    let meta = file.metadata().map_err(|_| FileProblem::Missing)?;
    if !meta.is_file() || !same_fingerprint(stored, &fingerprint(&meta)) {
        return Err(FileProblem::Changed);
    }
    Ok((file, meta.len()))
}

pub fn open_verified(path: &str, stored: &str) -> Result<(File, u64), LibraryError> {
    open_recorded(path, stored).map_err(|_| LibraryError::NotFound)
}

pub fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        let target = format!("-{pid}");
        for bin in ["kill", "/bin/kill", "/usr/bin/kill"] {
            if Command::new(bin)
                .args(["-KILL", "--", &target])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
            {
                return;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Run an external program in its own process group with bounded stdout and a hard deadline.
/// On timeout or oversize stdout (including detached grandchildren holding pipes open), the
/// entire process group is killed.
pub fn run_command_pg_sync(
    program: &OsStr,
    args: &[OsString],
    cwd: Option<&Path>,
    env: &[(OsString, OsString)],
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<Vec<u8>, LibraryError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(|_| {
        LibraryError::InvalidMedia(if program == "ffmpeg" || program == "ffprobe" {
            "Install FFmpeg and ffprobe on PATH."
        } else {
            "External program failed to start."
        })
    })?;
    let pid = child.id();
    let deadline = Instant::now() + timeout;

    let (in_rx, stdin_t) = match (stdin_bytes, child.stdin.take()) {
        (Some(bytes), Some(mut pipe)) => {
            let (tx, rx) = mpsc::channel();
            let handle = thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
                drop(pipe);
                let _ = tx.send(());
            });
            (Some(rx), Some(handle))
        }
        _ => (None, None),
    };

    let (out_rx, stdout_t) = match child.stdout.take() {
        Some(mut pipe) => {
            let (tx, rx) = mpsc::channel();
            let handle = thread::spawn(move || {
                let (mut out, mut buf) = (Vec::new(), [0u8; 8192]);
                let result = loop {
                    match pipe.read(&mut buf) {
                        Ok(0) => break Some(out),
                        Ok(n) if out.len().saturating_add(n) > max_stdout => {
                            kill_process_group(pid);
                            break None;
                        }
                        Ok(n) => {
                            if let Some(slice) = buf.get(..n) {
                                out.extend_from_slice(slice);
                            }
                        }
                        Err(_) => break None,
                    }
                };
                let _ = tx.send(result);
            });
            (Some(rx), Some(handle))
        }
        None => (None, None),
    };

    let (wait_tx, wait_rx) = mpsc::channel();
    let wait_t = thread::spawn(move || {
        let _ = wait_tx.send(child.wait());
    });

    let finish = |kill: bool,
                  wait_t: thread::JoinHandle<()>,
                  stdin_t: Option<thread::JoinHandle<()>>,
                  stdout_t: Option<thread::JoinHandle<()>>| {
        if kill {
            kill_process_group(pid);
            let _ = wait_rx.recv_timeout(Duration::from_secs(5));
        }
        let _ = wait_t.join();
        if let Some(h) = stdin_t {
            let _ = h.join();
        }
        if let Some(h) = stdout_t {
            let _ = h.join();
        }
    };

    let ended = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match wait_rx.recv_timeout(left.min(STOP_POLL)) {
            Err(mpsc::RecvTimeoutError::Timeout) if !left.is_zero() && !stop_requested() => {}
            ended => break ended,
        }
    };
    let status = match ended {
        Ok(Ok(s)) => s,
        _ => {
            finish(true, wait_t, stdin_t, stdout_t);
            return Err(LibraryError::InvalidMedia("External program timed out."));
        }
    };
    let output = match out_rx {
        Some(rx) => match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                finish(true, wait_t, stdin_t, stdout_t);
                return Err(LibraryError::InvalidMedia("Output limit exceeded."));
            }
            Err(_) => {
                finish(true, wait_t, stdin_t, stdout_t);
                return Err(LibraryError::InvalidMedia("External program timed out."));
            }
        },
        None => Vec::new(),
    };
    if let Some(rx) = in_rx
        && rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
    {
        finish(true, wait_t, stdin_t, stdout_t);
        return Err(LibraryError::InvalidMedia("External program timed out."));
    }
    finish(false, wait_t, stdin_t, stdout_t);

    if !status.success() {
        return Err(LibraryError::InvalidMedia(
            "External program exited with error.",
        ));
    }
    Ok(output)
}

pub fn inspect_movie(
    path: &Path,
    timeout: Duration,
    runner: &dyn ProcessRunner,
) -> Result<MovieInfo, LibraryError> {
    let mut args = os_args(&[
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mov",
        "-select_streams",
        "v:0",
        "-show_entries",
        "format=duration:stream=width,height,codec_name",
        "-of",
        "json",
    ]);
    args.push(path.as_os_str().to_os_string());
    let raw = runner.run(
        OsStr::new("ffprobe"),
        &args,
        None,
        &[],
        None,
        timeout,
        MAX_FFPROBE_OUT,
    )?;
    let info: Value = serde_json::from_slice(&raw)
        .map_err(|_| LibraryError::InvalidMedia("Choose a video with a duration."))?;
    let stream = info
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or(LibraryError::InvalidMedia(
            "Choose a video with a duration.",
        ))?;
    let seconds = info
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(json_f64)
        .ok_or(LibraryError::InvalidMedia(
            "Choose a video with a duration.",
        ))?;
    let width = stream
        .get("width")
        .and_then(json_u32)
        .ok_or(LibraryError::InvalidMedia(
            "Check the video duration and dimensions.",
        ))?;
    let height = stream
        .get("height")
        .and_then(json_u32)
        .ok_or(LibraryError::InvalidMedia(
            "Check the video duration and dimensions.",
        ))?;
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if !seconds.is_finite()
        || seconds <= 0.0
        || seconds > 24.0 * 3600.0
        || pixels == 0
        || pixels > 33_554_432
    {
        return Err(LibraryError::InvalidMedia(
            "Check the video duration and dimensions.",
        ));
    }
    if stream.get("codec_name").and_then(Value::as_str) != Some("h264") {
        return Err(LibraryError::InvalidMedia(
            "Choose an H.264 MP4 for browser playback.",
        ));
    }
    Ok(MovieInfo {
        seconds,
        width,
        height,
    })
}

pub fn thumbnail(
    path: &Path,
    seconds: f64,
    offset: Option<f64>,
    timeout: Duration,
    runner: &dyn ProcessRunner,
) -> Result<Vec<u8>, LibraryError> {
    let t = match offset {
        None => (seconds * 0.5).min(4.3),
        Some(o) if o.is_finite() => o.max(0.0).min((seconds * 0.96).max(0.0)),
        Some(_) => return Err(LibraryError::InvalidMedia("Invalid poster timestamp.")),
    };
    let t_str = t.to_string();
    let mut args = os_args(&[
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-ss",
        &t_str,
        "-threads",
        "1",
        "-f",
        "mov",
        "-i",
    ]);
    args.push(path.as_os_str().to_os_string());
    args.extend(os_args(&[
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-vf",
        "scale=640:360:force_original_aspect_ratio=decrease,pad=640:360:(ow-iw)/2:(oh-ih)/2",
        "-q:v",
        "4",
        "-threads",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "mjpeg",
        "-",
    ]));
    let bytes = runner.run(
        OsStr::new("ffmpeg"),
        &args,
        None,
        &[],
        None,
        timeout,
        MAX_THUMB_OUT,
    )?;
    if bytes.is_empty() {
        return Err(LibraryError::InvalidMedia("Could not read a video frame."));
    }
    Ok(bytes)
}

pub fn build_chapters(items: &[ChapterInput], duration: f64) -> Result<Vec<Chapter>, LibraryError> {
    let mut out: Vec<Chapter> = Vec::with_capacity(items.len());
    for item in items {
        if !item.start.is_finite()
            || item.start < 0.0
            || item.start >= duration
            || out.last().is_some_and(|prev| item.start <= prev.start)
        {
            return Err(LibraryError::InvalidMedia(
                "Chapters must be in order and inside the cut.",
            ));
        }
        let secs = item.start as i64;
        out.push(Chapter {
            title: item.title.chars().take(150).collect(),
            start: item.start,
            text: item.text.clone(),
            time: format!("{}:{:02}", secs / 60, secs % 60),
        });
    }
    Ok(out)
}

pub fn index_film(
    db: &Database,
    owner_id: i64,
    record: &ManifestFilm,
    timeout: Duration,
    runner: &dyn ProcessRunner,
) -> Result<Uuid, LibraryError> {
    let title = record.title.trim();
    if title.is_empty() || title.chars().count() > 180 || record.cuts.is_empty() {
        return Err(LibraryError::InvalidMedia(
            "Provide a title and at least one cut.",
        ));
    }
    let film_date = ["%Y-%m-%d", "%Y%m%d"]
        .into_iter()
        .find_map(|form| NaiveDate::parse_from_str(&record.date, form).ok())
        .ok_or(LibraryError::InvalidMedia(
            "Write the date like 2026-01-15.",
        ))?;
    let mut key = record.key.clone().filter(|k| !k.is_empty());

    let mut read_cut = |rank: usize, item: &ManifestCut| {
        let (path, stamp, digest) = identify(Path::new(&item.path))?;
        if item.sha256.as_ref().is_some_and(|exp| exp != &digest) {
            return Err(LibraryError::InvalidMedia(
                "The master does not match the recorded version.",
            ));
        }
        let film_key = key.get_or_insert_with(|| digest.clone()).clone();
        let info = inspect_movie(&path, timeout, runner)?;
        let story = serde_json::to_string(&build_chapters(&item.chapters, info.seconds)?)
            .map_err(|_| LibraryError::InvalidMedia("Could not encode chapters."))?;
        let poster = match if item.poster_at.is_none() {
            db.run_sync(|c| db::find_previous_poster(c, owner_id, &film_key, &digest, &stamp))?
        } else {
            None
        } {
            Some(p) => p,
            None => thumbnail(&path, info.seconds, item.poster_at, timeout, runner)?,
        };
        if fingerprint(&fs::metadata(&path)?) != stamp {
            return Err(LibraryError::InvalidMedia(
                "The master changed during import.",
            ));
        }
        Ok((
            digest,
            path.to_string_lossy().into_owned(),
            stamp,
            rank as i64,
            item.label.clone(),
            poster,
            item.version.clone(),
            story,
            info,
        ))
    };
    let mut cuts = Vec::with_capacity(record.cuts.len());
    for (rank, item) in record.cuts.iter().enumerate() {
        cuts.push(read_cut(rank, item).map_err(|e: LibraryError| e.in_file(&item.path))?);
    }

    let mut docs = Vec::with_capacity(record.files.len());
    for (rank, item) in record.files.iter().enumerate() {
        let (path, stamp, digest) =
            identify(Path::new(&item.path)).map_err(|e| e.in_file(&item.path))?;
        let ext = path
            .extension()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(
            ext.as_str(),
            "pdf" | "pptx" | "srt" | "vtt" | "docx" | "zip" | "json"
        ) {
            return Err(
                LibraryError::InvalidMedia("Unsupported companion file.").in_file(&item.path)
            );
        }
        docs.push((
            digest,
            path.to_string_lossy().into_owned(),
            stamp,
            rank as i64,
            item.label.clone(),
        ));
    }

    let film_key = key.ok_or(LibraryError::InvalidMedia(
        "Provide a title and at least one cut.",
    ))?;
    let (title_o, coll_o, date_s) = (
        title.to_owned(),
        record.collection.clone(),
        date_to_db(film_date),
    );
    db.run_sync(|conn| {
        let tx = conn.transaction()?;
        let film_id = match tx
            .query_row("SELECT id FROM library_film WHERE owner_id = ?1 AND key = ?2", params![owner_id, &film_key], |r| r.get::<_, String>(0))
            .optional()?
        {
            Some(raw) => {
                tx.execute("UPDATE library_film SET title = ?1, collection = ?2, date = ?3 WHERE id = ?4", params![&title_o, &coll_o, &date_s, &raw])?;
                db::uuid_from_db(&raw)?
            }
            None => {
                let id = Uuid::new_v4();
                tx.execute(
                    "INSERT INTO library_film (id, owner_id, key, title, collection, date) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![uuid_to_db(id), owner_id, &film_key, &title_o, &coll_o, &date_s],
                )?;
                id
            }
        };
        let fdb = uuid_to_db(film_id);
        for (digest, path, stamp, rank, label, poster, version, chapters, info) in &cuts {
            if let Some(cid) = tx.query_row("SELECT id FROM library_cut WHERE film_id = ?1 AND digest = ?2", params![&fdb, digest], |r| r.get::<_, String>(0)).optional()? {
                tx.execute(
                    "UPDATE library_cut SET path=?1, fingerprint=?2, rank=?3, label=?4, poster=?5, version=?6, chapters=?7, seconds=?8, width=?9, height=?10 WHERE id=?11",
                    params![path, stamp, rank, label, poster, version, chapters, info.seconds, info.width, info.height, cid],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO library_cut (id, film_id, label, path, fingerprint, digest, rank, seconds, width, height, chapters, version, poster)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![uuid_to_db(Uuid::new_v4()), &fdb, label, path, stamp, digest, rank, info.seconds, info.width, info.height, chapters, version, poster],
                )?;
            }
        }
        for (digest, path, stamp, rank, label) in &docs {
            if let Some(aid) = tx.query_row("SELECT id FROM library_attachment WHERE film_id = ?1 AND digest = ?2", params![&fdb, digest], |r| r.get::<_, String>(0)).optional()? {
                tx.execute("UPDATE library_attachment SET path=?1, fingerprint=?2, rank=?3, label=?4 WHERE id=?5", params![path, stamp, rank, label, aid])?;
            } else {
                tx.execute(
                    "INSERT INTO library_attachment (id, film_id, label, path, fingerprint, digest, rank) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![uuid_to_db(Uuid::new_v4()), &fdb, label, path, stamp, digest, rank],
                )?;
            }
        }
        tx.commit()?;
        Ok(film_id)
    })
}

pub fn note_indices(starts: &[f64], seconds: f64, notes: &[f64]) -> Vec<Vec<usize>> {
    let mut groups = vec![Vec::new(); starts.len()];
    if starts.is_empty() {
        return groups;
    }
    let end = seconds + 0.01;
    let sorted = starts.is_sorted() && starts.last().is_some_and(|s| *s <= end);
    for (idx, &at) in notes.iter().enumerate() {
        if sorted {
            if at < end {
                let slot = starts.get(1..).unwrap_or(&[]).partition_point(|&s| s <= at);
                if let Some(b) = groups.get_mut(slot) {
                    b.push(idx);
                }
            }
        } else {
            for (i, &start) in starts.iter().enumerate() {
                if (i == 0 || at >= start)
                    && at < starts.get(i + 1).copied().unwrap_or(end)
                    && let Some(b) = groups.get_mut(i)
                {
                    b.push(idx);
                }
            }
        }
    }
    groups
}

pub fn intervals(
    starts: &[f64],
    seconds: f64,
    frames: Option<usize>,
) -> Result<Vec<usize>, &'static str> {
    const SPLIT: &str = "Split long chapters before bringing in media";
    if starts.is_empty()
        || starts.len() > 60
        || !seconds.is_finite()
        || seconds + 0.45 * starts.len() as f64 > 600.0
    {
        return Err(SPLIT);
    }
    let sample = |v: f64| (v * RATE_USIZE as f64).round_ties_even().max(0.0) as usize;
    let mut marks: Vec<usize> = starts.iter().copied().map(sample).collect();
    if let Some(first) = marks.first_mut() {
        *first = 0;
    }
    let expected = sample(seconds);
    marks.push(expected);
    if marks.windows(2).any(|w| match w {
        [a, b] => b <= a || b - a > 180 * RATE_USIZE,
        _ => true,
    }) {
        return Err(SPLIT);
    }
    if let Some(actual) = frames {
        if actual.abs_diff(expected) > RATE_USIZE / 4 {
            return Err("Movie and soundtrack duration differ");
        }
        let prev = marks
            .get(starts.len().saturating_sub(1))
            .copied()
            .unwrap_or(0);
        if actual <= prev || actual - prev > 180 * RATE_USIZE {
            return Err("Check the final cue.");
        }
        if let Some(last) = marks.last_mut() {
            *last = actual;
        }
    }
    Ok(marks)
}

pub fn soundtrack(pcm: &[u8], first: usize, last: usize) -> Result<String, LibraryError> {
    if last <= first || last > pcm.len() / 2 || last - first > 180 * RATE_USIZE {
        return Err(LibraryError::InvalidMedia("Check the final cue."));
    }
    let samples = pcm
        .get(2 * first..2 * last)
        .ok_or(LibraryError::InvalidMedia("Check the final cue."))?;
    Ok(format!(
        "data:audio/wav;base64,{}",
        STANDARD.encode(encode_wav(samples)?)
    ))
}

pub fn script_project(film: &Film, cut: &Cut, notes: &[Note]) -> Result<Value, LibraryError> {
    if cut.chapters.is_empty() || cut.chapters.len() > 60 {
        return Err(LibraryError::NotFound);
    }
    let starts: Vec<f64> = cut.chapters.iter().map(|c| c.start).collect();
    let times: Vec<f64> = notes.iter().map(|n| n.at).collect();
    let groups = note_indices(&starts, cut.seconds, &times);
    let scenes: Vec<Value> = cut
        .chapters
        .iter()
        .zip(groups)
        .enumerate()
        .map(|(i, (ch, group))| {
            let headline = if i == 0 {
                film.title.clone()
            } else if ch.title.starts_with("Scene ") {
                let first = ch.text.split('\n').next().unwrap_or_default();
                if (1..=72).contains(&first.chars().count()) {
                    first.to_owned()
                } else {
                    ch.title.clone()
                }
            } else {
                ch.title.clone()
            };
            let start = starts.get(i).copied().unwrap_or(0.0);
            let items: Vec<Value> = group
                .into_iter()
                .filter_map(|idx| notes.get(idx))
                .map(|n| {
                    let off = n.at - start;
                    let at = if off <= 0.0 {
                        Value::from(0)
                    } else {
                        Value::from((off * 1000.0).round_ties_even() / 1000.0)
                    };
                    json!({"text": n.text, "done": n.done, "at": at})
                })
                .collect();
            json!({
                "id": format!("s{}", i + 1),
                "layout": if i == 0 { "cover" } else { "decision" },
                "title": headline,
                "say": ch.text,
                "notes": items,
                "source": format!("{} / {} / {}", film.title, cut.label, ch.time),
            })
        })
        .collect();
    Ok(json!({"version": 1, "title": film.title, "theme": "Harbor", "scenes": scenes}))
}

pub fn rebuild_scenes(
    film: &Film,
    cut: &Cut,
    notes: &[Note],
    media_timeout: Duration,
    runner: &dyn ProcessRunner,
) -> Result<Value, LibraryError> {
    let mut draft = script_project(film, cut, notes)?;
    let starts: Vec<f64> = cut.chapters.iter().map(|c| c.start).collect();
    intervals(&starts, cut.seconds, None).map_err(LibraryError::InvalidMedia)?;
    let (_hold, _) = open_verified(&cut.path, &cut.fingerprint)?;

    let base = os_args(&[
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-threads",
        "1",
        "-f",
        "mov",
    ]);
    let (rate_s, sec_s) = (RATE.to_string(), cut.seconds.to_string());
    let mut pcm_args = base.clone();
    pcm_args.extend(os_args(&[
        "-i", &cut.path, "-map", "0:a:0", "-vn", "-ac", "1", "-ar", &rate_s, "-t", &sec_s, "-f",
        "s16le", "pipe:1",
    ]));
    let pcm = runner.run(
        OsStr::new("ffmpeg"),
        &pcm_args,
        None,
        &[],
        None,
        media_timeout.max(Duration::from_secs(70)),
        MAX_PCM_OUT,
    )?;

    let marks =
        intervals(&starts, cut.seconds, Some(pcm.len() / 2)).map_err(LibraryError::InvalidMedia)?;
    let scenes = draft
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .ok_or(LibraryError::InvalidMedia("Invalid draft."))?;
    for (i, scene_val) in scenes.iter_mut().enumerate() {
        let scene = scene_val
            .as_object_mut()
            .ok_or(LibraryError::InvalidMedia("Invalid scene."))?;
        let (Some(&a), Some(&b), Some(ch)) = (marks.get(i), marks.get(i + 1), cut.chapters.get(i))
        else {
            return Err(LibraryError::InvalidMedia("Missing mark."));
        };
        let instant = ((a as f64 + 0.76 * (b - a) as f64) / RATE_USIZE as f64).to_string();
        let mut frame_args = base.clone();
        frame_args.extend(os_args(&[
            "-ss",
            &instant,
            "-i",
            &cut.path,
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            "scale=1280:720:force_original_aspect_ratio=decrease",
            "-q:v",
            "3",
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "pipe:1",
        ]));
        let image = runner.run(
            OsStr::new("ffmpeg"),
            &frame_args,
            None,
            &[],
            None,
            media_timeout,
            MAX_THUMB_OUT,
        )?;
        if image.is_empty() {
            return Err(LibraryError::InvalidMedia("Missing reference frame"));
        }
        let mut title = scene
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if title.chars().count() > 34 {
            title = if ch.title.chars().count() <= 34 {
                ch.title.clone()
            } else {
                format!("Scene {}", i + 1)
            };
        }
        let trimmed = title.trim_end_matches('.');
        let final_title = if trimmed.is_empty() {
            format!("Scene {}", i + 1)
        } else {
            trimmed.to_owned()
        };
        let say = scene
            .get("say")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let caption = say
            .lines()
            .find(|l| {
                (5..=53).contains(&l.chars().count()) && l.trim_end_matches('.') != final_title
            })
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "{} · {}",
                    film.title.chars().take(36).collect::<String>(),
                    ch.time
                )
            });

        scene.insert("title".into(), Value::String(final_title));
        scene.insert("body".into(), Value::String(caption));
        scene.insert("layout".into(), Value::String("image".into()));
        scene.insert(
            "image".into(),
            Value::String(format!("data:image/jpeg;base64,{}", STANDARD.encode(image))),
        );
        scene.insert(
            "audio".into(),
            json!({
                "data": soundtrack(&pcm, a, b)?,
                "text": say,
                "seconds": (b - a) as f64 / RATE_USIZE as f64,
                "provider": "Movie soundtrack",
                "cues": [],
            }),
        );
    }
    drop(_hold);
    let _ = open_verified(&cut.path, &cut.fingerprint)?;
    Ok(draft)
}

pub fn parse_ranges(header: &str, size: u64) -> Option<Vec<(u64, u64)>> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.is_empty() || size == 0 {
        return None;
    }
    let size_128 = u128::from(size);
    let mut out = Vec::new();
    for raw in spec.split(',') {
        if out.len() >= MAX_RANGES {
            return None;
        }
        let (a, b) = raw.trim().split_once('-')?;
        if (a.is_empty() && b.is_empty())
            || a.len() > 20
            || b.len() > 20
            || !a.bytes().all(|c| c.is_ascii_digit())
            || !b.bytes().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let pair = match (a.is_empty(), b.is_empty()) {
            (true, false) => {
                let sfx = b.parse::<u128>().ok()?;
                (sfx > 0).then(|| (size_128.saturating_sub(sfx) as u64, size - 1))?
            }
            (false, true) => {
                let s = a.parse::<u128>().ok()?;
                (s < size_128).then_some((s as u64, size - 1))?
            }
            (false, false) => {
                let (s, e) = (a.parse::<u128>().ok()?, b.parse::<u128>().ok()?);
                (s <= e && s < size_128).then_some((s as u64, e.min(size_128 - 1) as u64))?
            }
            (true, true) => return None,
        };
        out.push(pair);
    }
    (!out.is_empty()).then_some(out)
}

pub fn range_not_satisfiable(size: u64) -> Response {
    let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
        resp.headers_mut().insert(CONTENT_RANGE, v);
    }
    resp
}

pub async fn stream_movie_response(
    file: File,
    size: u64,
    range_header: Option<&str>,
    is_head: bool,
) -> Result<Response, LibraryError> {
    let Some(raw) = range_header else {
        let body = if is_head {
            Body::empty()
        } else {
            Body::from_stream(ReaderStream::with_capacity(
                tokio::fs::File::from_std(file),
                STREAM_CHUNK,
            ))
        };
        return Ok(movie_headers(
            Response::new(body),
            StatusCode::OK,
            "video/mp4",
            size,
            None,
        ));
    };
    let Some(ranges) = parse_ranges(raw, size) else {
        return Ok(range_not_satisfiable(size));
    };
    if let [(start, end)] = ranges.as_slice() {
        let len = end - start + 1;
        let body = if is_head {
            Body::empty()
        } else {
            let mut f = tokio::fs::File::from_std(file);
            f.seek(SeekFrom::Start(*start)).await?;
            Body::from_stream(ReaderStream::with_capacity(f.take(len), STREAM_CHUNK))
        };
        return Ok(movie_headers(
            Response::new(body),
            StatusCode::PARTIAL_CONTENT,
            "video/mp4",
            len,
            Some(format!("bytes {start}-{end}/{size}")),
        ));
    }

    let boundary = format!("briefstudio{}", random_alnum(16));
    let mut parts = Vec::with_capacity(ranges.len());
    let mut total_len = 0u64;
    for &(start, end) in &ranges {
        let hdr = format!(
            "--{boundary}\r\nContent-Type: video/mp4\r\nContent-Range: bytes {start}-{end}/{size}\r\n\r\n"
        );
        let len = end - start + 1;
        total_len = total_len.saturating_add(hdr.len() as u64 + len + 2);
        parts.push((hdr, start, len));
    }
    let closing = format!("--{boundary}--\r\n");
    total_len = total_len.saturating_add(closing.len() as u64);

    let body = if is_head {
        Body::empty()
    } else {
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let mut f = tokio::fs::File::from_std(file);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            for (hdr, start, mut rem) in parts {
                if writer.write_all(hdr.as_bytes()).await.is_err()
                    || f.seek(SeekFrom::Start(start)).await.is_err()
                {
                    return;
                }
                while rem > 0 {
                    let cap = (rem as usize).min(buf.len());
                    let Some(slice) = buf.get_mut(..cap) else {
                        return;
                    };
                    match f.read(slice).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            let Some(data) = slice.get(..n) else { return };
                            if writer.write_all(data).await.is_err() {
                                return;
                            }
                            rem -= n as u64;
                        }
                    }
                }
                if writer.write_all(b"\r\n").await.is_err() {
                    return;
                }
            }
            let _ = writer.write_all(closing.as_bytes()).await;
        });
        Body::from_stream(ReaderStream::with_capacity(reader, 64 * 1024))
    };
    let ct = format!("multipart/byteranges; boundary={boundary}");
    Ok(movie_headers(
        Response::new(body),
        StatusCode::PARTIAL_CONTENT,
        &ct,
        total_len,
        None,
    ))
}

fn movie_headers(
    mut resp: Response,
    status: StatusCode,
    ct: &str,
    len: u64,
    range: Option<String>,
) -> Response {
    *resp.status_mut() = status;
    if let Ok(v) = HeaderValue::from_str(ct) {
        resp.headers_mut().insert(CONTENT_TYPE, v);
    }
    resp.headers_mut()
        .insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&len.to_string()) {
        resp.headers_mut().insert(CONTENT_LENGTH, v);
    }
    if let Some(r) = range
        && let Ok(v) = HeaderValue::from_str(&r)
    {
        resp.headers_mut().insert(CONTENT_RANGE, v);
    }
    resp
}

pub fn stream_download_response(
    file: File,
    size: u64,
    filename: &str,
    content_type: &'static str,
    as_attachment: bool,
    is_head: bool,
) -> Response {
    let body = if is_head {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::with_capacity(
            tokio::fs::File::from_std(file),
            STREAM_CHUNK,
        ))
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(v) = HeaderValue::from_str(&size.to_string()) {
        resp.headers_mut().insert(CONTENT_LENGTH, v);
    }
    if as_attachment {
        let header = attachment_disposition(filename);
        if let Ok(v) = HeaderValue::from_str(&header) {
            resp.headers_mut().insert(CONTENT_DISPOSITION, v);
        }
    }
    resp
}

fn attachment_disposition(filename: &str) -> String {
    let clean: String = filename
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, '"' | '\\'))
        .collect();
    let name = if clean.is_empty() {
        "file"
    } else {
        clean.as_str()
    };
    if name.is_ascii() {
        return format!("attachment; filename=\"{name}\"");
    }
    let fallback: String = name
        .chars()
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    let encoded = percent_encode(name, false);
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

pub fn slugify(text: &str) -> String {
    let (mut out, mut dash) = (String::new(), false);
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if ch == '_' {
            out.push('_');
            dash = false;
        } else if (ch.is_whitespace() || ch == '-') && !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches(|c| c == '-' || c == '_').to_owned()
}

/// Tells saved versions of a project apart.
pub fn project_hash(project: &Value) -> Result<String, LibraryError> {
    Ok(sha256_hex(canonical_python_json(project)?.as_bytes()))
}

pub fn canonical_python_json(value: &Value) -> Result<String, LibraryError> {
    let mut out = String::new();
    write_canonical(value, &mut out)?;
    Ok(out)
}

fn write_canonical(value: &Value, out: &mut String) -> Result<(), LibraryError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let s = n.to_string();
            if s.contains("NaN") || s.contains("inf") {
                return Err(LibraryError::InvalidInput("Invalid number."));
            }
            out.push_str(&s);
        }
        Value::String(s) => write_py_str(s, out),
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => write_sorted_obj(map, out)?,
    }
    Ok(())
}

fn write_sorted_obj(map: &Map<String, Value>, out: &mut String) -> Result<(), LibraryError> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    out.push('{');
    for (i, k) in keys.into_iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_py_str(k, out);
        out.push_str(": ");
        if let Some(v) = map.get(k) {
            write_canonical(v, out)?;
        }
    }
    out.push('}');
    Ok(())
}

fn write_py_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if c.is_ascii() => out.push(c),
            c => {
                let mut u = [0u16; 2];
                for unit in c.encode_utf16(&mut u) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

fn json_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn json_u32(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}
