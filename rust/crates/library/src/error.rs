use std::path::{Path, PathBuf};

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("Choose a private data folder outside the source tree.")]
    DataInsideSourceTree,
    #[error("The library directory must be private to this OS account.")]
    DataDirNotPrivate,
    #[error("Missing local application settings.")]
    MissingAppSettings,
    #[error("Use a port between 1024 and 65535.")]
    InvalidPort,
    #[error("Another Brief Studio library instance is already running for this data folder.")]
    AlreadyRunning,
    #[error("No matching local library. Run brief-studio library serve.")]
    NoMatchingInstance,
    #[error("Run this in the Brief Studio folder, or name that folder with --root.")]
    RootUnknown,
    #[error("Build the editor first: run brief-studio kit build in {}.", .0.display())]
    EditorNotBuilt(PathBuf),
    #[error("{} is not a folder.", .0.display())]
    NotAFolder(PathBuf),
    #[error("Active user not found.")]
    UserNotFound,
    #[error("{0}")]
    AccountUnavailable(String),
    #[error("Pass --yes to confirm without an interactive terminal.")]
    ConfirmationRequired,
    #[error("Password reset cancelled.")]
    Cancelled,
    #[error("A different default is already present. Review it in My brand.")]
    DifferentBrandPresent,
    #[error("{0}")]
    InvalidStyle(&'static str),
    #[error("{0}")]
    InvalidManifest(String),
    #[error("{0}")]
    InvalidMedia(&'static str),
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("Request body is too large.")]
    PayloadTooLarge,
    #[error("Not found.")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    BadGateway(&'static str),
    #[error("Packet validation failed.")]
    Packet(#[from] packet::PacketError),
    #[error("Media processing failed.")]
    Studio(#[from] studio::error::StudioError),
    #[error("Database operation failed.")]
    Db(#[from] rusqlite::Error),
    #[error("Template rendering failed.")]
    Template(#[from] askama::Error),
    #[error("Background task failed.")]
    TaskJoin,
    #[error("File operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("{}", studio::error::file_problem(path, source))]
    File {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{source} ({path})")]
    InFile { path: String, source: Box<Self> },
}

impl LibraryError {
    /// Turns a failed read of `path` into an error that names it.
    pub fn file(path: &Path) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.to_path_buf();
        move |source| Self::File { path, source }
    }

    /// Says which file an import stopped at, unless the message already does.
    #[must_use]
    pub fn in_file(self, path: &str) -> Self {
        match self {
            Self::File { .. } | Self::Db(_) | Self::TaskJoin => self,
            other => Self::InFile {
                path: path.to_owned(),
                source: Box::new(other),
            },
        }
    }
}

impl IntoResponse for LibraryError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND.into_response(),
            Self::Forbidden(msg) => (
                StatusCode::FORBIDDEN,
                [("content-type", "text/plain; charset=utf-8")],
                msg,
            )
                .into_response(),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                [("content-type", "text/plain; charset=utf-8")],
                "Request body is too large.",
            )
                .into_response(),
            Self::InvalidInput(msg) | Self::InvalidMedia(msg) | Self::InvalidStyle(msg) => (
                StatusCode::BAD_REQUEST,
                [("content-type", "text/plain; charset=utf-8")],
                msg,
            )
                .into_response(),
            Self::Conflict(msg) => {
                (StatusCode::CONFLICT, Json(json!({ "error": msg }))).into_response()
            }
            Self::BadGateway(msg) => {
                (StatusCode::BAD_GATEWAY, Json(json!({ "error": msg }))).into_response()
            }
            Self::DataInsideSourceTree
            | Self::DataDirNotPrivate
            | Self::MissingAppSettings
            | Self::InvalidPort
            | Self::AlreadyRunning
            | Self::NoMatchingInstance
            | Self::RootUnknown
            | Self::EditorNotBuilt(_)
            | Self::NotAFolder(_)
            | Self::UserNotFound
            | Self::AccountUnavailable(_)
            | Self::ConfirmationRequired
            | Self::Cancelled
            | Self::DifferentBrandPresent
            | Self::InvalidManifest(_)
            | Self::Packet(_)
            | Self::Studio(_)
            | Self::Db(_)
            | Self::Template(_)
            | Self::TaskJoin
            | Self::Io(_)
            | Self::File { .. }
            | Self::InFile { .. } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [("content-type", "text/plain; charset=utf-8")],
                "Internal server error.",
            )
                .into_response(),
        }
    }
}
