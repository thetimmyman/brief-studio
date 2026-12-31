use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use clap::Args;
use packet::{Limits, Project, Timeline, normalized};
use regex::Regex;
use serde_json::{Deserializer, Map, Value, json};
use tempfile::{Builder, NamedTempFile, tempdir_in};

use crate::error::StudioError;
use crate::runner::{RunSpec, Runner};
use crate::voice::{parent_dir, path_exists, sha256_file};

const V2_FILES: [(&str, &str); 11] = [
    ("src/project.brief.json", "project.brief.json"),
    ("src/timeline.json", "build/timeline.json"),
    ("src/brief.md", "brief.md"),
    ("src/brief.html", "brief.html"),
    ("src/review.md", "review.md"),
    ("src/script.json", "script.json"),
    ("assets/generated/narration.wav", "build/narration.wav"),
    ("assets/generated/preview.mp4", "preview.mp4"),
    ("out/final.mp4", "final.mp4"),
    ("out/slides.pptx", "slides.pptx"),
    ("src/qa.json", "qa.json"),
];
const OLD_V2_SCRIPT: &str = "scripts/finish.py";
const V2_RECEIPT: &str = "src/studio-files.json";
const UNFINISHED_MASTER: &str = ".brief-studio-";
const SAMPLES_PER_FRAME: u64 = 1600;

static LUFS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"I:\s+(\S+) LUFS").ok());
static PEAK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"Peak:\s+(\S+) dBFS").ok());

#[derive(Debug, Clone, Default, Args)]
pub struct V2Cli {
    #[arg(long, value_name = "FOLDER")]
    pub v2: Option<String>,
    #[arg(long)]
    pub message: Option<String>,
    #[arg(long)]
    pub prompt: Option<String>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub resolves: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct FinishArgs {
    pub packet: PathBuf,
    pub output: PathBuf,
    #[command(flatten)]
    pub v2: V2Cli,
}

#[derive(Debug, Clone)]
pub struct V2Options {
    pub folder: String,
    pub message: String,
    pub prompt: String,
    pub model: String,
    pub resolves: Vec<String>,
}

impl V2Cli {
    pub fn validate(
        &self,
        runner: &dyn Runner,
        err: StudioError,
    ) -> Result<Option<V2Options>, StudioError> {
        let Some(folder) = &self.v2 else {
            return Ok(None);
        };
        let (Some(message), Some(prompt), Some(model)) = (&self.message, &self.prompt, &self.model)
        else {
            return Err(err);
        };
        if message.is_empty()
            || prompt.is_empty()
            || model.is_empty()
            || !runner.has_program("v2")
            || !runner.has_program("git")
        {
            return Err(err);
        }
        Ok(Some(V2Options {
            folder: folder.clone(),
            message: message.clone(),
            prompt: prompt.clone(),
            model: model.clone(),
            resolves: self.resolves.clone(),
        }))
    }
}

pub fn run_finish(args: &FinishArgs, runner: &dyn Runner) -> Result<(), StudioError> {
    let v2 = args
        .v2
        .validate(runner, StudioError::MissingV2Requirements)?;
    finish_with_v2_base(&args.packet, &args.output, v2.as_ref(), None, runner)
}

pub fn finish_with_v2_base(
    packet_path: &Path,
    output: &Path,
    v2: Option<&V2Options>,
    v2_base: Option<&Path>,
    runner: &dyn Runner,
) -> Result<(), StudioError> {
    if path_exists(output) {
        return Err(StudioError::NeedPacketAndNewOutput);
    }
    if v2.is_some() && (!runner.has_program("v2") || !runner.has_program("git")) {
        return Err(StudioError::MissingV2Requirements);
    }
    if !runner.has_program("ffmpeg") || !runner.has_program("ffprobe") {
        return Err(StudioError::MissingFfmpeg);
    }

    let mut pkt = packet::read(
        File::open(packet_path).map_err(StudioError::file(packet_path))?,
        Limits::LOCAL,
    )?;
    let out_parent = parent_dir(output);
    fs::create_dir_all(out_parent)?;
    let stage = tempdir_in(out_parent)?;
    let root = stage.path().join("cut");
    fs::create_dir_all(root.join("build"))?;
    pkt.extract_all(&root)?;

    let (lufs, peak) = master(
        &root.join("preview.mp4"),
        &root.join("build/narration.wav"),
        &pkt.timeline,
        &root.join("final.mp4"),
        runner,
    )?;
    let review_frames = stills(&root, &pkt.timeline, runner)?;
    let qa = json!({
        "frames": pkt.timeline.frames,
        "seconds": pkt.timeline.total,
        "lufs": lufs,
        "peak_dbtp": peak,
        "video": "H.264 1920x1080p30",
        "audio": "AAC 48000 Hz",
        "review_frames": review_frames,
        "sha256": sha256_file(&root.join("final.mp4"))?,
        "project_sha256": sha256_file(&root.join("project.brief.json"))?,
    });
    fs::write(
        root.join("qa.json"),
        serde_json::to_string_pretty(&qa).map_err(|_| StudioError::InvalidMediaReport)?,
    )?;

    if path_exists(output) {
        return Err(StudioError::NeedPacketAndNewOutput);
    }
    fs::rename(&root, output)?;
    println!("Private working folder {}", output.display());

    if let Some(v2_opts) = v2 {
        let base = match v2_base {
            Some(dir) => dir.to_path_buf(),
            None => default_videos_dir()?,
        };
        save_version_in(
            &base,
            output,
            &pkt.project,
            &pkt.project_json,
            &pkt.timeline,
            v2_opts,
            runner,
        )?;
    }
    Ok(())
}

pub fn rebuild_in(dir: &Path, runner: &dyn Runner) -> Result<(), StudioError> {
    let receipt_path = dir.join(V2_RECEIPT);
    if !dir.join(".v2").is_dir() || !receipt_path.is_file() {
        return Err(StudioError::NotInV2Project);
    }
    if !runner.has_program("ffmpeg") || !runner.has_program("ffprobe") {
        return Err(StudioError::MissingFfmpeg);
    }
    remove_unfinished_masters(&dir.join("out"))?;
    let canon = fs::canonicalize(dir)?;
    for (rel, digest) in &read_receipt(&receipt_path)? {
        if rel != "out/final.mp4" && !verify_receipt_entry(&canon, rel, digest) {
            return Err(StudioError::SavedInputsChanged);
        }
    }
    let timeline: Timeline = serde_json::from_slice(&fs::read(dir.join("src/timeline.json"))?)
        .map_err(|_| StudioError::InvalidProjectJson)?;
    master(
        &dir.join("assets/generated/preview.mp4"),
        &dir.join("assets/generated/narration.wav"),
        &timeline,
        &dir.join("out/final.mp4"),
        runner,
    )?;
    Ok(())
}

/// A rebuild that was cut off leaves its folder, which v2 then reports as unsaved work.
fn remove_unfinished_masters(out: &Path) -> Result<(), StudioError> {
    let entries = match fs::read_dir(out) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(StudioError::Io(e)),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(UNFINISHED_MASTER))
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn master(
    video: &Path,
    voice: &Path,
    timeline: &Timeline,
    dest: &Path,
    runner: &dyn Runner,
) -> Result<(f64, f64), StudioError> {
    let preview = probe(video, runner)?;
    let info = preview
        .iter()
        .find(|s| json_str(s, "codec_type") == Some("video"))
        .ok_or(StudioError::PreviewMismatch)?;
    if json_str(info, "codec_name") != Some("h264")
        || json_u64(info, "width") != Some(1920)
        || json_u64(info, "height") != Some(1080)
        || json_u64(info, "nb_frames") != Some(timeline.frames)
    {
        return Err(StudioError::PreviewMismatch);
    }

    // Dynamic loudnorm can flush a partial block beyond the last video frame.
    let samples = timeline
        .frames
        .checked_mul(SAMPLES_PER_FRAME)
        .ok_or(StudioError::InvalidMediaReport)?;
    let filters = format!(
        "{},apad=whole_len={samples},atrim=end_sample={samples},asetpts=N/SR/TB",
        normalizer(voice, runner)?
    );

    let dest_parent = parent_dir(dest);
    fs::create_dir_all(dest_parent)?;
    let temp = Builder::new()
        .prefix(UNFINISHED_MASTER)
        .tempdir_in(dest_parent)?;
    let target = temp.path().join("master.mp4");

    // Pin twoloop AAC coder: some defaults can stall on pauses in synthetic speech.
    let mut encode = RunSpec::new(
        "ffmpeg",
        crate::args![
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-threads",
            "2",
            "-i",
            video,
            "-i",
            voice,
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map_metadata",
            "-1",
            "-vf",
            "scale=in_range=auto:out_range=tv,format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "16",
            "-threads",
            "2",
            "-r",
            "30",
            "-af",
            &filters,
            "-ar",
            "48000",
            "-c:a",
            "aac",
            "-aac_coder",
            "twoloop",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            &target
        ],
    );
    encode.timeout = Some(Duration::from_secs(
        180u64.max((timeline.total * 12.0).ceil() as u64),
    ));
    runner.run(&encode).map_err(|e| match e {
        StudioError::CommandTimeout => StudioError::EncodeTimeout,
        other => other,
    })?;

    let streams = probe(&target, runner)?;
    let ok = match streams.as_slice() {
        [v, a] => {
            json_str(v, "codec_name") == Some("h264")
                && json_u64(v, "width") == Some(1920)
                && json_u64(v, "height") == Some(1080)
                && json_str(v, "pix_fmt") == Some("yuv420p")
                && json_str(v, "avg_frame_rate") == Some("30/1")
                && json_u64(v, "nb_frames") == Some(timeline.frames)
                && json_str(a, "codec_name") == Some("aac")
                && json_str(a, "sample_rate") == Some("48000")
                && [v, a].into_iter().all(|s| {
                    json_f64(s, "duration")
                        .is_some_and(|d| d.is_finite() && (d - timeline.total).abs() <= 0.04)
                })
        }
        _ => false,
    };
    if !ok {
        return Err(StudioError::MasterCheckFailed(summarize_streams(&streams)));
    }

    let eb = runner
        .run(&RunSpec::new(
            "ffmpeg",
            crate::args![
                "-nostdin",
                "-v",
                "info",
                "-i",
                &target,
                "-vn",
                "-af",
                "ebur128=peak=true",
                "-f",
                "null",
                "-"
            ],
        ))?
        .stderr;
    let summary = eb.rsplit("Summary:").next().unwrap_or("");
    let loudness = parse_metric(summary, LUFS_RE.as_ref())?;
    let peak = parse_metric(summary, PEAK_RE.as_ref())?;
    if !(-16.8..=-15.2).contains(&loudness) || peak > -1.6 {
        return Err(StudioError::VoiceLevelsOutOfRange { loudness, peak });
    }

    println!(
        "{} frames, {:.2}s, {loudness} LUFS, {peak} dBTP",
        timeline.frames, timeline.total
    );
    #[cfg(windows)]
    if path_exists(dest) {
        fs::remove_file(dest)?;
    }
    fs::rename(&target, dest)?;
    Ok((loudness, peak))
}

fn normalizer(voice: &Path, runner: &dyn Runner) -> Result<String, StudioError> {
    let mut filt = "loudnorm=I=-16:TP=-2.5:LRA=11".to_owned();
    let pass1_af = format!("{filt}:print_format=json");
    let scan = runner
        .run(&RunSpec::new(
            "ffmpeg",
            crate::args![
                "-nostdin",
                "-hide_banner",
                "-i",
                voice,
                "-af",
                &pass1_af,
                "-f",
                "null",
                "-"
            ],
        ))?
        .stderr;

    let start = scan.rfind('{').ok_or(StudioError::InvalidMediaReport)?;
    let slice = scan.get(start..).ok_or(StudioError::InvalidMediaReport)?;
    let readings: Value = Deserializer::from_str(slice)
        .into_iter::<Value>()
        .next()
        .ok_or(StudioError::InvalidMediaReport)?
        .map_err(|_| StudioError::InvalidMediaReport)?;

    for field in ["i", "tp", "lra", "thresh"] {
        let v = json_f64(&readings, &format!("input_{field}"))
            .filter(|x| x.is_finite())
            .ok_or(StudioError::NoMeasurableNarration)?;
        filt.push_str(&format!(":measured_{field}={v}"));
    }
    let offset = json_f64(&readings, "target_offset")
        .filter(|x| x.is_finite())
        .ok_or(StudioError::NoMeasurableNarration)?;
    filt.push_str(&format!(":offset={offset},aresample=48000"));

    // The peak constraint can leave dynamic speech below target even in two-pass mode.
    let pass2_af = format!("{filt},ebur128=peak=true");
    let eb = runner
        .run(&RunSpec::new(
            "ffmpeg",
            crate::args![
                "-nostdin",
                "-hide_banner",
                "-i",
                voice,
                "-af",
                &pass2_af,
                "-f",
                "null",
                "-"
            ],
        ))?
        .stderr;
    let level = parse_metric(eb.rsplit("Summary:").next().unwrap_or(""), LUFS_RE.as_ref())?;
    let gain = (-16.0 - level).clamp(-3.0, 3.0);
    Ok(format!(
        "{filt},volume={gain:.2}dB,alimiter=limit=0.76:level=disabled:attack=3:release=40:latency=1"
    ))
}

fn probe(path: &Path, runner: &dyn Runner) -> Result<Vec<Value>, StudioError> {
    let out = runner.run(&RunSpec::new(
        "ffprobe",
        crate::args!["-v", "error", "-show_streams", "-of", "json", path],
    ))?;
    let parsed: Value =
        serde_json::from_str(&out.stdout).map_err(|_| StudioError::InvalidMediaReport)?;
    parsed
        .get("streams")
        .and_then(Value::as_array)
        .cloned()
        .ok_or(StudioError::InvalidMediaReport)
}

fn stills(
    root: &Path,
    timeline: &Timeline,
    runner: &dyn Runner,
) -> Result<Vec<Value>, StudioError> {
    fs::create_dir(root.join("frames"))?;
    let final_mp4 = root.join("final.mp4");
    let mut checks = Vec::with_capacity(timeline.scenes.len());
    for (idx, scene) in timeline.scenes.iter().enumerate() {
        let i = idx + 1;
        let time = scene.start + scene.dur - 0.35_f64.min(scene.dur / 4.0);
        let rel = format!("frames/{i:02}.png");
        let path = root.join(&rel);
        let ss = format!("{time:.5}");
        runner.run(&RunSpec::new(
            "ffmpeg",
            crate::args![
                "-nostdin",
                "-v",
                "error",
                "-ss",
                &ss,
                "-threads",
                "2",
                "-i",
                &final_mp4,
                "-frames:v",
                "1",
                "-threads",
                "1",
                &path
            ],
        ))?;
        if !fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(StudioError::NoReviewFrame(i));
        }
        checks.push(json!({
            "id": scene.id,
            "time": (time * 10_000.0).round_ties_even() / 10_000.0,
            "frame": rel,
        }));
    }
    Ok(checks)
}

fn save_version_in(
    base: &Path,
    root: &Path,
    project: &Project,
    project_json: &Value,
    timeline: &Timeline,
    v2: &V2Options,
    runner: &dyn Runner,
) -> Result<(), StudioError> {
    if !valid_v2_name(&v2.folder) {
        return Err(StudioError::InvalidV2FolderName);
    }
    fs::create_dir_all(base)?;
    let canon_base = fs::canonicalize(base)?;
    let dest = canon_base.join(&v2.folder);
    if fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(StudioError::InvalidV2FolderPath);
    }
    fs::create_dir_all(&dest)?;
    if fs::symlink_metadata(&dest)?.file_type().is_symlink() {
        return Err(StudioError::InvalidV2FolderPath);
    }
    let canon_dest = fs::canonicalize(&dest)?;
    if canon_dest.parent() != Some(canon_base.as_path()) {
        return Err(StudioError::InvalidV2FolderPath);
    }

    let receipt = canon_dest.join(V2_RECEIPT);
    let (mut old_project, mut had_old_script) = (None, false);

    if fs::read_dir(&canon_dest)?.next().is_none() {
        let mut init = RunSpec::new("v2", crate::args!["init"]);
        init.cwd = Some(canon_dest.clone());
        runner.run(&init)?;
    } else if receipt.is_file() && canon_dest.join(".v2").is_dir() {
        let mut status_spec = RunSpec::new("git", crate::args!["status", "--porcelain"]);
        status_spec.cwd = Some(canon_dest.clone());
        if !runner.run(&status_spec)?.stdout.trim().is_empty() {
            return Err(StudioError::DirtyV2Workspace);
        }
        let stored = read_receipt(&receipt)?;
        for (rel, digest) in &stored {
            if !verify_receipt_entry(&canon_dest, rel, digest) {
                return Err(StudioError::LocalChangesInV2(rel.clone()));
            }
        }
        had_old_script = stored.iter().any(|(rel, _)| rel == OLD_V2_SCRIPT);
        old_project = Some(
            serde_json::from_slice(&fs::read(canon_dest.join("src/project.brief.json"))?)
                .map_err(|_| StudioError::InvalidProjectJson)?,
        );
    } else {
        return Err(StudioError::NotEmptyOrV2Folder);
    }

    for (rel, source) in V2_FILES {
        write_atomic(&canon_dest.join(rel), &fs::read(root.join(source))?)?;
    }
    if had_old_script {
        match fs::remove_file(canon_dest.join(OLD_V2_SCRIPT)) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(StudioError::Io(e)),
        }
        let _ = fs::remove_dir(canon_dest.join("scripts"));
    }

    let readme = format!(
        "# {}\n\nLocal-only Brief Studio project. Open src/project.brief.json in Brief Studio to edit. \
         Export another Production ZIP. Never upload work projects. Use v2 diff for feedback and v2 comments before revising.\n",
        normalized(&project.title)
    );
    write_atomic(&canon_dest.join("README.md"), readme.as_bytes())?;

    let mut receipt_map = Map::new();
    for (rel, _) in V2_FILES {
        receipt_map.insert(
            rel.into(),
            Value::String(sha256_file(&canon_dest.join(rel))?),
        );
    }
    receipt_map.insert(
        "README.md".into(),
        Value::String(sha256_file(&canon_dest.join("README.md"))?),
    );
    write_atomic(
        &receipt,
        serde_json::to_string_pretty(&Value::Object(receipt_map))
            .map_err(|_| StudioError::InvalidProjectJson)?
            .as_bytes(),
    )?;

    let config_path = canon_dest.join(".v2/config.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&config_path)?)
        .map_err(|_| StudioError::InvalidProjectJson)?;
    let obj = settings
        .as_object_mut()
        .ok_or(StudioError::InvalidProjectJson)?;
    obj.insert("render".into(), Value::String("out/final.mp4".into()));
    obj.insert(
        "assemble".into(),
        Value::String("brief-studio rebuild".into()),
    );
    write_atomic(
        &config_path,
        serde_json::to_string_pretty(&settings)
            .map_err(|_| StudioError::InvalidProjectJson)?
            .as_bytes(),
    )?;

    let mut save_args = crate::args![
        "save",
        "-m",
        &v2.message,
        "--prompt",
        &v2.prompt,
        "--model",
        &v2.model,
        "--render",
        "out/final.mp4"
    ];
    for c in changes(old_project.as_ref(), project_json, timeline) {
        save_args.push(OsString::from("--change"));
        save_args.push(OsString::from(c));
    }
    for comment in &v2.resolves {
        save_args.push(OsString::from("--resolves"));
        save_args.push(OsString::from(comment));
    }
    let mut save_spec = RunSpec::new("v2", save_args);
    save_spec.cwd = Some(canon_dest.clone());
    runner.run(&save_spec)?;

    let mut log_spec = RunSpec::new("v2", crate::args!["log"]);
    log_spec.cwd = Some(canon_dest);
    log_spec.echo_stdout = true;
    runner.run(&log_spec)?;

    println!("Review locally in {} with v2 diff", dest.display());
    Ok(())
}

pub fn stamp(seconds: f64) -> String {
    let total_tenths = (seconds * 10.0).round_ties_even() as i64;
    let (minutes, tenths) = (total_tenths.div_euclid(600), total_tenths.rem_euclid(600));
    let (secs, frac) = (tenths / 10, tenths % 10);
    if frac == 0 {
        format!("{minutes}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}.{frac}")
    }
}

pub fn changes(old: Option<&Value>, new: &Value, timeline: &Timeline) -> Vec<String> {
    let empty = Value::Object(Map::new());
    let old_val = old.unwrap_or(&empty);
    let old_scenes = old_val
        .get("scenes")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut prev_idx: HashMap<&str, usize> = old_scenes
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.get("id").and_then(Value::as_str).map(|id| (id, i)))
        .collect();
    let mut consumed = vec![false; old_scenes.len()];
    let style = ["brand", "theme", "style"]
        .into_iter()
        .any(|k| opt_field(old_val, k) != opt_field(new, k));
    let new_scenes = new
        .get("scenes")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    let mut result = Vec::new();
    for (i, (s, t)) in new_scenes.iter().zip(&timeline.scenes).enumerate() {
        let id = s.get("id").and_then(Value::as_str).unwrap_or("");
        let prior = prev_idx.remove(id).and_then(|j| {
            if let Some(f) = consumed.get_mut(j) {
                *f = true;
            }
            old_scenes.get(j).map(|scene| (j, scene))
        });
        let span = format!("{}-{}", stamp(t.start), stamp(t.start + t.dur));
        let title = normalized(s.get("title").and_then(Value::as_str).unwrap_or(""));
        let prior_scene = prior.map_or(&empty, |(_, p)| p);
        let visual = ["title", "value", "body", "layout", "data", "image"]
            .into_iter()
            .any(|k| opt_field(s, k) != opt_field(prior_scene, k));
        if style || prior.is_none_or(|(j, _)| j != i) || visual {
            result.push(format!("{span} graphics src/project.brief.json: {title}"));
        }
        if prior.is_some() && opt_field(s, "audio") != opt_field(prior_scene, "audio") {
            result.push(format!(
                "{span} voice assets/generated/narration.wav: updated narration for {title}"
            ));
        }
    }
    for (j, s) in old_scenes.iter().enumerate() {
        if consumed.get(j) == Some(&false) {
            let title = normalized(s.get("title").and_then(Value::as_str).unwrap_or(""));
            result.push(format!("video src/project.brief.json: removed {title}"));
        }
    }
    if result.is_empty() {
        result.push("video src/project.brief.json: refreshed cut and review materials".into());
    }
    result
}

fn opt_field<'a>(obj: &'a Value, key: &str) -> Option<&'a Value> {
    match obj.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v),
    }
}

fn valid_v2_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 80
        && first.is_ascii_alphanumeric()
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn default_videos_dir() -> Result<PathBuf, StudioError> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("Videos"))
        .ok_or(StudioError::NoHomeDir)
}

fn read_receipt(path: &Path) -> Result<Vec<(String, String)>, StudioError> {
    let val: Value =
        serde_json::from_slice(&fs::read(path)?).map_err(|_| StudioError::InvalidProjectJson)?;
    val.as_object()
        .ok_or(StudioError::InvalidProjectJson)?
        .iter()
        .map(|(k, v)| {
            v.as_str()
                .map(|s| (k.clone(), s.to_owned()))
                .ok_or(StudioError::InvalidProjectJson)
        })
        .collect()
}

fn verify_receipt_entry(canon_root: &Path, rel: &str, expected_digest: &str) -> bool {
    fs::canonicalize(canon_root.join(rel)).is_ok_and(|canon| {
        canon.starts_with(canon_root)
            && canon.is_file()
            && sha256_file(&canon).is_ok_and(|actual| actual == expected_digest)
    })
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), StudioError> {
    let parent = parent_dir(path);
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn parse_metric(text: &str, re: Option<&Regex>) -> Result<f64, StudioError> {
    let val: f64 = re
        .and_then(|r| r.captures(text))
        .and_then(|c| c.get(1))
        .ok_or(StudioError::InvalidMediaReport)?
        .as_str()
        .parse()
        .map_err(|_| StudioError::InvalidMediaReport)?;
    if !val.is_finite() {
        return Err(StudioError::InvalidMediaReport);
    }
    Ok(val)
}

fn json_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Value::as_str)
}

fn json_u64(val: &Value, key: &str) -> Option<u64> {
    match val.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn json_f64(val: &Value, key: &str) -> Option<f64> {
    match val.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn summarize_streams(streams: &[Value]) -> String {
    const KEYS: [&str; 8] = [
        "codec_name",
        "width",
        "height",
        "pix_fmt",
        "avg_frame_rate",
        "nb_frames",
        "sample_rate",
        "duration",
    ];
    let items: Vec<Value> = streams
        .iter()
        .map(|s| {
            Value::Object(
                KEYS.into_iter()
                    .map(|k| (k.into(), s.get(k).cloned().unwrap_or(Value::Null)))
                    .collect(),
            )
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".into())
}
