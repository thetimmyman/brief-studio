//! A production packet exported by the Brief Studio editor, checked before use.

mod deck;

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use zip::ZipArchive;

/// The ten entries required in every Brief Studio production ZIP.
pub const FILES: [&str; 10] = [
    "project.brief.json",
    "slides.pptx",
    "brief.html",
    "brief.md",
    "narration.txt",
    "review.md",
    "script.json",
    "build/timeline.json",
    "build/narration.wav",
    "preview.mp4",
];

const OPTIONAL_FORMAT_FILE: &str = "format.txt";
const FPS: u64 = 30;
const SAMPLES_PER_FRAME: u64 = 1600;
const VOICE_SAMPLE_RATE: u32 = 48_000;
const MAX_FRAMES: u64 = 18_000;
const TIME_TOLERANCE: f64 = 1e-6;

/// Size and membership limits applied while reading a production ZIP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_total_bytes: u64,
    pub max_project_bytes: Option<u64>,
    pub max_deck_xml_bytes: u64,
    pub strict_entries: bool,
    pub check_library_bounds: bool,
}

impl Limits {
    pub const LOCAL: Self = Self {
        max_total_bytes: 1_200_000_000,
        max_project_bytes: None,
        max_deck_xml_bytes: deck::MAX_DECK_XML_BYTES,
        strict_entries: false,
        check_library_bounds: false,
    };

    pub const LIBRARY: Self = Self {
        max_total_bytes: 540 * 1024 * 1024,
        max_project_bytes: Some(96 * 1024 * 1024),
        max_deck_xml_bytes: deck::MAX_DECK_XML_BYTES,
        strict_entries: true,
        check_library_bounds: true,
    };
}

#[derive(Debug, Error)]
pub enum PacketError {
    #[error("Select the Production ZIP exported by Brief Studio.")]
    InvalidPacket,
    #[error("Unsupported contents")]
    UnsupportedContents,
    #[error("Split this large project into sections.")]
    TooLarge,
    #[error("Split a large project before saving it")]
    LibraryTooLarge,
    #[error("The project exceeds the revision limit")]
    ProjectTooLarge,
    #[error("Unsupported project format")]
    UnsupportedFormat,
    #[error("Check project title and scene count")]
    TitleOrSceneCount,
    #[error("Inconsistent scene IDs")]
    InconsistentSceneIds,
    #[error("Regenerate narration for {0}")]
    RegenerateNarration(String),
    #[error("Timing mismatch in {0}")]
    TimingMismatch(String),
    #[error("Inconsistent project duration")]
    InconsistentDuration,
    #[error("Voice track does not match the timeline")]
    VoiceTrack,
    #[error("PowerPoint slide count differs from the project")]
    SlideCount,
    #[error("Check the editable title on slide {0}")]
    SlideTitle(usize),
    #[error("Check the narration and sources on slide {0}")]
    SlideNotes(usize),
    #[error("Check the editable chart on slide {0}")]
    SlideChart(usize),
    #[error("Could not read PowerPoint deck in the production ZIP.")]
    BadDeck,
    #[error("Could not read {0} in the production ZIP.")]
    MalformedJson(&'static str),
    #[error("Cannot write extracted files to disk.")]
    Io(#[source] io::Error),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Project {
    pub version: u64,
    pub title: String,
    pub scenes: Vec<Scene>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Scene {
    pub id: String,
    pub layout: String,
    pub title: String,
    pub say: String,
    pub source: String,
    pub audio: Option<SceneAudio>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneAudio {
    pub text: String,
    pub seconds: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Timeline {
    pub fps: u64,
    pub frames: u64,
    pub total: f64,
    pub scenes: Vec<TimelineScene>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TimelineScene {
    pub id: String,
    pub frame: u64,
    pub start: f64,
    pub frames: u64,
    pub dur: f64,
    pub estimated: bool,
    pub beats: Vec<TimelineBeat>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TimelineBeat {
    pub text: String,
}

#[derive(Deserialize)]
struct Script {
    scenes: Vec<ScriptScene>,
}

#[derive(Deserialize)]
struct ScriptScene {
    id: String,
    beats: Vec<ScriptBeat>,
}

#[derive(Deserialize)]
struct ScriptBeat {
    say: String,
}

/// A validated production ZIP ready for reading or bounded extraction.
pub struct Packet<R: Read + Seek> {
    pub project: Project,
    /// Full untouched JSON of `project.brief.json` with original field order and number text.
    pub project_json: Value,
    pub timeline: Timeline,
    archive: ZipArchive<R>,
    limits: Limits,
}

impl<R: Read + Seek> Packet<R> {
    pub fn extract_all(&mut self, dest: &Path) -> Result<(), PacketError> {
        let mut remaining = self.limits.max_total_bytes;
        let too_large = too_large_error(self.limits);
        for name in FILES {
            let target = dest.join(name);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(PacketError::Io)?;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(PacketError::Io)?;
            copy_entry(
                &mut self.archive,
                name,
                &mut file,
                &mut remaining,
                too_large,
                PacketError::Io,
            )?;
        }
        Ok(())
    }

    pub fn extract_file(&mut self, name: &str, out: &mut impl Write) -> Result<u64, PacketError> {
        if !FILES.contains(&name) {
            return Err(PacketError::UnsupportedContents);
        }
        let mut remaining = self.limits.max_total_bytes;
        copy_entry(
            &mut self.archive,
            name,
            out,
            &mut remaining,
            too_large_error(self.limits),
            PacketError::Io,
        )
    }
}

/// Open and validate a Brief Studio production ZIP from any `Read + Seek` source.
pub fn read<R: Read + Seek>(reader: R, limits: Limits) -> Result<Packet<R>, PacketError> {
    let archive = ZipArchive::new(reader).map_err(|_| PacketError::InvalidPacket)?;
    let cd_start = archive.central_directory_start();
    let mut reader = archive.into_inner();
    let entry_names = read_central_directory_names(&mut reader, cd_start)?;
    let has_format_txt = check_entries(&entry_names, limits)?;
    let mut archive = ZipArchive::new(reader).map_err(|_| PacketError::InvalidPacket)?;

    let too_large = too_large_error(limits);
    let mut remaining = limits.max_total_bytes;

    let project_bytes = read_entry(
        &mut archive,
        "project.brief.json",
        &mut remaining,
        limits.max_project_bytes,
        too_large,
        PacketError::ProjectTooLarge,
    )?;
    let timeline_bytes = read_entry(
        &mut archive,
        "build/timeline.json",
        &mut remaining,
        None,
        too_large,
        PacketError::TooLarge,
    )?;
    let script_bytes = read_entry(
        &mut archive,
        "script.json",
        &mut remaining,
        None,
        too_large,
        PacketError::TooLarge,
    )?;
    let deck_bytes = read_entry(
        &mut archive,
        "slides.pptx",
        &mut remaining,
        None,
        too_large,
        PacketError::TooLarge,
    )?;

    let project_json: Value = serde_json::from_slice(&project_bytes)
        .map_err(|_| PacketError::MalformedJson("project.brief.json"))?;
    let timeline_json: Value = serde_json::from_slice(&timeline_bytes)
        .map_err(|_| PacketError::MalformedJson("build/timeline.json"))?;
    if project_json.get("version").and_then(Value::as_u64) != Some(1)
        || timeline_json.get("fps").and_then(Value::as_u64) != Some(FPS)
    {
        return Err(PacketError::UnsupportedFormat);
    }

    let project: Project = serde_json::from_slice(&project_bytes)
        .map_err(|_| PacketError::MalformedJson("project.brief.json"))?;
    let timeline: Timeline = serde_json::from_slice(&timeline_bytes)
        .map_err(|_| PacketError::MalformedJson("build/timeline.json"))?;
    let script: Script = serde_json::from_slice(&script_bytes)
        .map_err(|_| PacketError::MalformedJson("script.json"))?;

    let frames = check_scenes(&project, &timeline, &script)?;
    check_voice_wav(&mut archive, frames, &mut remaining, too_large)?;

    for name in [
        "brief.html",
        "brief.md",
        "narration.txt",
        "review.md",
        "preview.mp4",
    ] {
        copy_entry(
            &mut archive,
            name,
            &mut io::sink(),
            &mut remaining,
            too_large,
            |_| PacketError::InvalidPacket,
        )?;
    }
    if limits.strict_entries && has_format_txt {
        copy_entry(
            &mut archive,
            OPTIONAL_FORMAT_FILE,
            &mut io::sink(),
            &mut remaining,
            too_large,
            |_| PacketError::InvalidPacket,
        )?;
    }

    deck::check_deck(&deck_bytes, &project, limits.max_deck_xml_bytes, too_large)?;

    if limits.check_library_bounds {
        let title_len = project.title.trim().chars().count();
        if !(1..=60).contains(&project.scenes.len()) || !(1..=180).contains(&title_len) {
            return Err(PacketError::TitleOrSceneCount);
        }
    }

    Ok(Packet {
        project,
        project_json,
        timeline,
        archive,
        limits,
    })
}

pub fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn valid_scene_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 64
        && first.is_ascii_alphabetic()
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn too_large_error(limits: Limits) -> fn() -> PacketError {
    if limits.strict_entries {
        || PacketError::LibraryTooLarge
    } else {
        || PacketError::TooLarge
    }
}

/// `zip::ZipArchive` deduplicates filenames in its internal `IndexMap`, so read raw
/// central directory headers to observe every entry name including duplicates.
pub(crate) fn read_central_directory_names<R: Read + Seek>(
    reader: &mut R,
    cd_start: u64,
) -> Result<Vec<String>, PacketError> {
    reader
        .seek(io::SeekFrom::Start(cd_start))
        .map_err(|_| PacketError::InvalidPacket)?;
    let mut names = Vec::new();
    let mut sig = [0u8; 4];
    loop {
        reader
            .read_exact(&mut sig)
            .map_err(|_| PacketError::InvalidPacket)?;
        if matches!(&sig, b"PK\x05\x06" | b"PK\x06\x06" | b"PK\x05\x05") {
            break;
        }
        if &sig != b"PK\x01\x02" {
            return Err(PacketError::InvalidPacket);
        }
        let mut rest = [0u8; 42];
        reader
            .read_exact(&mut rest)
            .map_err(|_| PacketError::InvalidPacket)?;
        let (Some(&[n0, n1]), Some(&[e0, e1]), Some(&[c0, c1])) =
            (rest.get(24..26), rest.get(26..28), rest.get(28..30))
        else {
            return Err(PacketError::InvalidPacket);
        };
        let mut name_bytes = vec![0u8; u16::from_le_bytes([n0, n1]) as usize];
        reader
            .read_exact(&mut name_bytes)
            .map_err(|_| PacketError::InvalidPacket)?;
        names.push(String::from_utf8_lossy(&name_bytes).into_owned());
        let skip =
            u64::from(u16::from_le_bytes([e0, e1])) + u64::from(u16::from_le_bytes([c0, c1]));
        reader
            .seek(io::SeekFrom::Current(skip as i64))
            .map_err(|_| PacketError::InvalidPacket)?;
        if names.len() > 10_000 {
            return Err(PacketError::InvalidPacket);
        }
    }
    Ok(names)
}

fn check_entries(entry_names: &[String], limits: Limits) -> Result<bool, PacketError> {
    let mut counts = [0usize; 10];
    let (mut non_dir, mut format_count) = (0usize, 0usize);
    for name in entry_names {
        if name.ends_with('/') {
            continue;
        }
        non_dir += 1;
        if let Some(pos) = FILES.iter().position(|&f| f == name) {
            if let Some(slot) = counts.get_mut(pos) {
                *slot += 1;
            }
        } else if name == OPTIONAL_FORMAT_FILE {
            format_count += 1;
        } else if limits.strict_entries {
            return Err(PacketError::UnsupportedContents);
        }
    }
    if limits.strict_entries && non_dir > FILES.len() + 1 {
        return Err(PacketError::LibraryTooLarge);
    }
    if counts.iter().any(|&c| c != 1) {
        return Err(PacketError::InvalidPacket);
    }
    if limits.strict_entries && format_count > 1 {
        return Err(PacketError::LibraryTooLarge);
    }
    Ok(format_count == 1)
}

fn check_scenes(
    project: &Project,
    timeline: &Timeline,
    script: &Script,
) -> Result<u64, PacketError> {
    if project.scenes.len() != timeline.scenes.len() || project.scenes.len() != script.scenes.len()
    {
        return Err(PacketError::InconsistentSceneIds);
    }
    let mut frames = 0u64;
    let mut seen = HashSet::with_capacity(project.scenes.len());

    for ((s, t), spoken) in project
        .scenes
        .iter()
        .zip(&timeline.scenes)
        .zip(&script.scenes)
    {
        let key = s.id.as_str();
        if !seen.insert(key) || !valid_scene_id(key) || key != t.id || key != spoken.id {
            return Err(PacketError::InconsistentSceneIds);
        }
        let beats: Vec<&str> = s
            .say
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let Some(audio) = &s.audio else {
            return Err(PacketError::RegenerateNarration(key.to_owned()));
        };
        let spoken_ok = spoken.beats.len() == beats.len()
            && spoken.beats.iter().zip(&beats).all(|(b, e)| b.say == *e);
        let timeline_ok =
            t.beats.len() == beats.len() && t.beats.iter().zip(&beats).all(|(b, e)| b.text == *e);
        if beats.is_empty() || t.estimated || audio.text != s.say || !spoken_ok || !timeline_ok {
            return Err(PacketError::RegenerateNarration(key.to_owned()));
        }
        let expected_f = ((audio.seconds + 0.4) * FPS as f64).ceil();
        let valid_f = audio.seconds.is_finite()
            && audio.seconds >= 0.0
            && (0.0..=1_000_000_000.0).contains(&expected_f);
        if !valid_f
            || t.frame != frames
            || !is_close(t.start, frames as f64 / FPS as f64)
            || t.frames != expected_f as u64
            || !is_close(t.dur, t.frames as f64 / FPS as f64)
        {
            return Err(PacketError::TimingMismatch(key.to_owned()));
        }
        frames = frames
            .checked_add(t.frames)
            .ok_or(PacketError::InconsistentDuration)?;
    }

    if frames == 0
        || frames > MAX_FRAMES
        || frames != timeline.frames
        || !is_close(frames as f64 / FPS as f64, timeline.total)
    {
        return Err(PacketError::InconsistentDuration);
    }
    Ok(frames)
}

fn is_close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= TIME_TOLERANCE
}

fn check_voice_wav<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    frames: u64,
    remaining: &mut u64,
    too_large: fn() -> PacketError,
) -> Result<(), PacketError> {
    let expected_samples = frames
        .checked_mul(SAMPLES_PER_FRAME)
        .ok_or(PacketError::VoiceTrack)?;
    let entry = archive
        .by_name("build/narration.wav")
        .map_err(|_| PacketError::InvalidPacket)?;
    let mut bounded = BoundedReader::new(entry, *remaining);

    let header_ok = match hound::WavReader::new(&mut bounded) {
        Ok(wav) => {
            let spec = wav.spec();
            spec.channels == 1
                && spec.bits_per_sample == 16
                && spec.sample_format == hound::SampleFormat::Int
                && spec.sample_rate == VOICE_SAMPLE_RATE
                && u64::from(wav.len()) == expected_samples
        }
        Err(_) => {
            return Err(if bounded.exceeded {
                too_large()
            } else {
                PacketError::VoiceTrack
            });
        }
    };
    if !header_ok {
        return Err(PacketError::VoiceTrack);
    }

    let before_data = bounded.read;
    let drained = match io::copy(&mut bounded, &mut io::sink()) {
        Ok(n) => n,
        Err(_) if bounded.exceeded => return Err(too_large()),
        Err(_) => return Err(PacketError::VoiceTrack),
    };
    let total_read = before_data.saturating_add(drained);
    if bounded.exceeded || total_read > *remaining {
        return Err(too_large());
    }
    *remaining -= total_read;
    if drained < expected_samples.saturating_mul(2) {
        return Err(PacketError::VoiceTrack);
    }
    Ok(())
}

/// Counts decompressed bytes and aborts immediately once `limit` is exceeded.
struct BoundedReader<R> {
    inner: R,
    limit: u64,
    read: u64,
    exceeded: bool,
}

impl<R> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            limit,
            read: 0,
            exceeded: false,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let allow = self.limit.saturating_sub(self.read).saturating_add(1);
        let len = buf.len().min(allow.min(usize::MAX as u64) as usize);
        let Some(slice) = buf.get_mut(..len) else {
            return Ok(0);
        };
        let n = self.inner.read(slice)?;
        self.read = self.read.saturating_add(n as u64);
        if self.read > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("size limit exceeded"));
        }
        Ok(n)
    }
}

fn read_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    remaining: &mut u64,
    file_cap: Option<u64>,
    too_large: fn() -> PacketError,
    cap_err: PacketError,
) -> Result<Vec<u8>, PacketError> {
    let cap = file_cap.map_or(*remaining, |c| (*remaining).min(c));
    let mut entry = archive
        .by_name(name)
        .map_err(|_| PacketError::InvalidPacket)?;
    let mut buf = Vec::new();
    let n = entry
        .by_ref()
        .take(cap.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| PacketError::InvalidPacket)? as u64;
    if file_cap.is_some_and(|c| n > c) {
        return Err(cap_err);
    }
    if n > *remaining {
        return Err(too_large());
    }
    *remaining -= n;
    Ok(buf)
}

fn copy_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    out: &mut impl Write,
    remaining: &mut u64,
    too_large: fn() -> PacketError,
    on_io: fn(io::Error) -> PacketError,
) -> Result<u64, PacketError> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| PacketError::InvalidPacket)?;
    let mut bounded = BoundedReader::new(&mut entry, *remaining);
    let copied = match io::copy(&mut bounded, out) {
        Ok(n) => n,
        Err(_) if bounded.exceeded => return Err(too_large()),
        Err(e) => return Err(on_io(e)),
    };
    if bounded.exceeded || copied > *remaining {
        return Err(too_large());
    }
    *remaining -= copied;
    Ok(copied)
}
