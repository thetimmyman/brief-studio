use std::io;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum KitError {
    #[error("Missing {path}. Run npm ci --ignore-scripts first.")]
    MissingNodeModule { path: String },
    #[error("Missing {path}.")]
    MissingFile { path: String },
    #[error("Refusing symlink or path outside root: {path}.")]
    UnsafePath { path: String },
    #[error("Invalid scene ID in sample.json.")]
    InvalidSceneId,
    #[error("Invalid JSON in {path}.")]
    InvalidJson { path: &'static str },
    #[error("Update demo voice for {scene}")]
    DemoVoiceMismatch { scene: String },
    #[error("Invalid UTF-8 in {path}.")]
    InvalidUtf8 { path: String },
    #[error("Invalid tools folder.")]
    InvalidToolsDir,
    #[error("Release check failed for {file}: {finding}.")]
    ReleaseCheckFailed { file: String, finding: String },
    #[error("ZIP operation failed: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Could not write the example into the editor: {0}")]
    Studio(#[from] studio::error::StudioError),
    #[error("File operation failed: {0}")]
    Io(#[from] io::Error),
}
