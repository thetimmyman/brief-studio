pub mod access;
pub mod app;
pub mod auth;
pub mod brand;
pub mod cli;
pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod media;
pub mod moved;
pub mod stop;
pub mod templates;
pub mod writing;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{get, post};
use tokio::sync::Semaphore;
use tower_http::limit::RequestBodyLimitLayer;

use crate::access::security_and_access_middleware;
use crate::config::{Config, MAX_REQUEST_BYTES};
use crate::db::Database;
use crate::media::{PgProcessRunner, ProcessRunner};

pub struct AppState {
    pub config: Config,
    pub db: Database,
    pub writer_busy: Arc<Semaphore>,
    pub narrator_busy: Arc<Semaphore>,
    pub runner: Arc<dyn ProcessRunner>,
}

impl AppState {
    pub fn new(config: Config, db: Database) -> Self {
        Self::with_runner(config, db, Arc::new(PgProcessRunner))
    }

    pub fn with_runner(config: Config, db: Database, runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            config,
            db,
            writer_busy: Arc::new(Semaphore::new(1)),
            narrator_busy: Arc::new(Semaphore::new(1)),
            runner,
        }
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/favicon.ico", get(handlers::favicon))
        .route("/", get(handlers::home))
        .route(
            "/watch/{pk}/",
            get(handlers::watch_get).post(handlers::watch_post),
        )
        .route("/narrate/", post(handlers::narrate_post))
        .route("/writer/{stage}/", post(handlers::writer_post))
        .route("/studio/", get(handlers::editor_get))
        .route(
            "/brand/",
            get(handlers::brand_get).post(handlers::brand_post),
        )
        .route("/produce/", post(handlers::produce_post))
        .route("/assemble/{pk}/", get(handlers::assemble))
        .route("/deliver/{pk}/{part}/", get(handlers::deliver))
        .route(
            "/revisions/",
            get(handlers::revisions_get).post(handlers::revisions_post),
        )
        .route("/revision/{pk}/", get(handlers::revision_get))
        .route("/scenes/{pk}/", post(handlers::scenes_post))
        .route("/script/{pk}/", get(handlers::script_get))
        .route("/source/{pk}/", get(handlers::source_get))
        .route("/assets/{name}", get(handlers::asset))
        .route("/add/", get(handlers::add_get).post(handlers::add_post))
        .route(
            "/add/{pk}/",
            get(handlers::add_get).post(handlers::add_post),
        )
        .route("/notes/{pk}/", get(handlers::summary))
        .route("/movie/{pk}/", get(handlers::movie))
        .route("/poster/{pk}/", get(handlers::poster))
        .route("/file/{pk}/", get(handlers::attachment))
        .route(
            "/login/",
            get(handlers::login_get).post(handlers::login_post),
        )
        .route("/logout/", post(handlers::logout_post))
        .route(
            "/password/",
            get(handlers::password_get).post(handlers::password_post),
        )
        .route(
            "/activate/{pk}/",
            get(handlers::activate_get).post(handlers::activate_post),
        )
        .route(
            "/accounts/",
            get(handlers::accounts_get).post(handlers::accounts_post),
        )
        .route("/accounts/{pk}/{action}/", post(handlers::member_post))
        .layer(RequestBodyLimitLayer::new(MAX_REQUEST_BYTES))
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_and_access_middleware,
        ))
        .with_state(state)
}
