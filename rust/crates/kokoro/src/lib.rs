pub mod engine;
pub mod espeak;
mod punctuation;
pub mod tokens;
pub mod voices;

use std::io;

use thiserror::Error;

pub use crate::engine::{Kokoro, KokoroConfig, SAMPLE_RATE};
pub use crate::espeak::{
    ESPEAK_INSTALL_HELP, Espeak, EspeakPaths, Platform, discover_espeak, discover_espeak_in,
};
pub use crate::tokens::{MAX_PHONEME_LENGTH, Vocab};
pub use crate::voices::{MAX_VOICE_BYTES, STYLE_DIM, VoiceStyle};

#[derive(Debug, Error)]
pub enum KokoroError {
    #[error(
        "espeak-ng is already initialized in this process; only one instance may exist at a time"
    )]
    EspeakAlreadyActive,
    #[error("{ESPEAK_INSTALL_HELP}")]
    EspeakNotFound,
    #[error("espeak-ng library path was not found")]
    EspeakExplicitLibNotFound,
    #[error("espeak-ng data folder path was not found")]
    EspeakExplicitDataNotFound,
    #[error("could not load espeak-ng shared library")]
    EspeakLoad,
    #[error("espeak-ng data directory is missing phontab or exceeds path length limit")]
    EspeakDataInvalid,
    #[error("could not initialize espeak-ng")]
    EspeakInit,
    #[error("language is not supported by espeak-ng")]
    UnsupportedLanguage,
    #[error("could not select espeak-ng voice")]
    EspeakVoiceSelect,
    #[error("input text contains a NUL byte")]
    InvalidInputText,
    #[error("espeak-ng lock was poisoned")]
    EspeakLockPoisoned,

    #[error("phoneme sequence has {len} symbols, exceeding limit of {limit}")]
    PhonemesTooLong { len: usize, limit: usize },
    #[error("text produced no speakable phonemes")]
    EmptyPhonemes,
    #[error("speed must be between 0.5 and 2.0")]
    InvalidSpeed,
    #[error("thread count must be at least 1")]
    InvalidThreadCount,
    #[error("invalid vocabulary configuration")]
    InvalidVocab,

    #[error("could not open voices archive")]
    VoicesArchive,
    #[error("requested voice was not found in voices archive")]
    VoiceNotFound,
    #[error("voice data exceeds maximum allowed size")]
    VoiceTooLarge,
    #[error("invalid voice .npy data: {0}")]
    InvalidNpy(&'static str),

    #[error("ONNX Runtime is already loaded from a different library path")]
    RuntimeAlreadyLoaded,
    #[error("could not load ONNX Runtime library")]
    RuntimeLoad,
    #[error("ONNX Runtime error: {0}")]
    Onnx(&'static str),
    #[error("model is missing required input or output tensor: {0}")]
    ModelSchema(&'static str),
    #[error("file operation failed: {0}")]
    Io(#[from] io::Error),
}
