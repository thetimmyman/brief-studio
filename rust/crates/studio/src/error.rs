use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StudioError {
    #[error("Stopped.")]
    Stopped,
    #[error(transparent)]
    Packet(#[from] packet::PacketError),
    #[error(transparent)]
    Kokoro(#[from] kokoro::KokoroError),

    #[error("{tail}")]
    CommandFailed { tail: String },
    #[error(
        "The final encode timed out. The source packet is unchanged. Check FFmpeg and try a shorter cut."
    )]
    EncodeTimeout,
    #[error("Voice adapter timed out.")]
    AdapterTimeout,
    #[error("External command timed out.")]
    CommandTimeout,
    #[error("Could not run external program {0}.")]
    SpawnFailed(String),

    #[error("Supply a production ZIP and a new output folder")]
    NeedPacketAndNewOutput,
    #[error("For local v2, install git and v2, then specify --message, --prompt and --model")]
    MissingV2Requirements,
    #[error("Install FFmpeg and ffprobe on PATH")]
    MissingFfmpeg,
    #[error("Run inside your saved Studio project")]
    NotInV2Project,
    #[error("The saved inputs changed. Export a new Production ZIP to update slide visuals.")]
    SavedInputsChanged,
    #[error("Preview does not match the 1080p timeline")]
    PreviewMismatch,
    #[error("No measurable narration")]
    NoMeasurableNarration,
    #[error("Master failed checks. {0}")]
    MasterCheckFailed(String),
    #[error("Review voice levels before delivery ({loudness} LUFS, {peak} dBTP)")]
    VoiceLevelsOutOfRange { loudness: f64, peak: f64 },
    #[error("No review frame for scene {0}")]
    NoReviewFrame(usize),
    #[error("Could not parse FFmpeg or ffprobe output.")]
    InvalidMediaReport,
    #[error("Use a short folder name with letters, digits, hyphens or underscores")]
    InvalidV2FolderName,
    #[error("Choose a dedicated local video folder")]
    InvalidV2FolderPath,
    #[error("Unsaved work in v2. Preserve it before importing a new cut.")]
    DirtyV2Workspace,
    #[error("Local changes to {0}. Preserve them first.")]
    LocalChangesInV2(String),
    #[error("Choose an empty folder or a Brief Studio v2 project")]
    NotEmptyOrV2Folder,
    #[error("Could not locate home directory for local v2 projects.")]
    NoHomeDir,

    #[error("Choose a new output name to preserve previous versions.")]
    VoiceOutputExists,
    #[error("Use a speed between 1 and 1.5")]
    InvalidSpeed,
    #[error("Unsupported project version")]
    UnsupportedProjectVersion,
    #[error("Check scene IDs")]
    InvalidSceneIds,
    #[error("Missing Kokoro {kind}: set {flag} or {env}.")]
    MissingKokoroPath {
        flag: &'static str,
        env: &'static str,
        kind: &'static str,
    },
    #[error("Kokoro {kind} for {flag} was not found.")]
    KokoroPathNotFound {
        flag: &'static str,
        kind: &'static str,
    },
    #[error("No usable Kokoro speech")]
    NoUsableKokoroSpeech,
    #[error("Choose either --adapter or --windows, not both.")]
    ConflictingVoiceMode,
    #[error(
        "Supply local Kokoro --weights, --voices and --runtime (with espeak-ng installed, or --espeak / --espeak-data), or --adapter PROGRAM or --windows."
    )]
    MissingVoiceSource,
    #[error("This adapter requires Windows with System.Speech.")]
    WindowsOnly,
    #[error("Could not find voice adapter program.")]
    AdapterNotFound,
    #[error("Manual recording changed. Record again or use --only with --replace.")]
    ManualRecordingChanged,
    #[error("Add narration to {0}")]
    MissingNarration(String),
    #[error("Split long scene {0}")]
    SceneTooLong(String),
    #[error("Expected 24 kHz mono signed PCM16 WAV, up to three minutes")]
    InvalidVoiceWav,
    #[error("Empty or truncated voice")]
    EmptyOrTruncatedVoice,
    #[error("Could not read project JSON.")]
    InvalidProjectJson,

    #[error(
        "Could not find the editor {}. Build it with brief-studio kit build, or name one with --editor.",
        .0.display()
    )]
    MissingEditor(PathBuf),
    #[error("Use a fresh output name.")]
    ProduceOutputExists,
    #[error("A review needs a .zip destination and skips voice generation and v2.")]
    InvalidReviewOptions,
    #[error("Install FFmpeg and ffprobe for final masters.")]
    MissingFfmpegForMaster,
    #[error("v2 requires git, v2, --message, --model and --prompt.")]
    MissingProduceV2Requirements,
    #[error("Install Node.js with Playwright, or use the browser editor.")]
    MissingNode,
    #[error("Provide --adapter and --speaker.")]
    MissingAdapterOrSpeaker,
    #[error(
        "This copy of the program has no render.cjs. Run produce from a built Brief Studio folder."
    )]
    MissingRenderScript,

    #[error("{}", file_problem(path, source))]
    File { path: PathBuf, source: io::Error },
    #[error("File operation failed: {0}")]
    Io(#[from] io::Error),
}

impl StudioError {
    /// Turns a failed read of `path` into an error that names it.
    pub fn file(path: &Path) -> impl FnOnce(io::Error) -> Self {
        let path = path.to_path_buf();
        move |source| Self::File { path, source }
    }
}

/// Says in plain words why the file at `path` could not be read.
pub fn file_problem(path: &Path, err: &io::Error) -> String {
    let path = path.display();
    match err.kind() {
        io::ErrorKind::NotFound => format!("Could not find {path}."),
        io::ErrorKind::PermissionDenied => format!("No permission to read {path}."),
        _ => format!("Could not read {path}: {err}."),
    }
}
