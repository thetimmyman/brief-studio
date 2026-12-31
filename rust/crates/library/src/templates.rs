use askama::Template;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};

use crate::db::User;
use crate::error::LibraryError;
use crate::media::FileProblem;

#[derive(Default)]
pub struct BaseCtx {
    pub authenticated: bool,
    pub username: String,
    pub user_initial: String,
    pub is_staff: bool,
    pub nav_videos: bool,
    pub nav_revisions: bool,
    pub messages: Vec<String>,
}

impl BaseCtx {
    pub fn anonymous() -> Self {
        Self::default()
    }

    pub fn for_user(
        user: &User,
        nav_videos: bool,
        nav_revisions: bool,
        messages: Vec<String>,
    ) -> Self {
        let user_initial = user
            .username
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        Self {
            authenticated: true,
            username: user.username.clone(),
            user_initial,
            is_staff: user.is_staff,
            nav_videos,
            nav_revisions,
            messages,
        }
    }
}

pub struct FilmCard {
    pub cover_id: String,
    pub title: String,
    pub collection: String,
    pub date_ymd: String,
    pub date_short: String,
    pub more: String,
    pub cover_duration: String,
    pub cut_count: usize,
}

#[derive(Template)]
#[template(path = "home.html")]
pub struct HomeTemplate {
    pub base: BaseCtx,
    pub unavailable: bool,
    pub films: Vec<FilmCard>,
    pub cut_count: usize,
    pub writer_name: String,
    pub collections: Vec<String>,
}

pub struct CutPill {
    pub id: String,
    pub label: String,
    pub duration: String,
    pub current: bool,
}

pub struct DocView {
    pub problem: Option<FileProblem>,
    pub id: String,
    pub suffix: String,
    pub label: String,
    pub is_brief_json: bool,
}

pub struct NoteView {
    pub id: String,
    pub at: String,
    pub stamp: String,
    pub text: String,
    pub done: bool,
}

pub struct ChapterView {
    pub start: String,
    pub time: String,
    pub title: String,
    pub text: String,
}

pub struct DeliveryPartView {
    pub problem: Option<FileProblem>,
    pub key: &'static str,
    pub label: &'static str,
    pub badge: &'static str,
}

pub struct PriorProductionView {
    pub id: String,
    pub created: String,
}

#[derive(Template)]
#[template(path = "watch.html")]
pub struct WatchTemplate {
    pub base: BaseCtx,
    pub film_id: String,
    pub film_title: String,
    pub film_collection: String,
    pub film_date: String,
    pub cut_id: String,
    pub cut_label: String,
    pub cut_width: u32,
    pub cut_height: u32,
    pub cut_duration: String,
    pub cut_version: String,
    pub allow_reuse: bool,
    pub capture_failed: bool,
    /// Set if the film does not play, with the name of its file.
    pub problem: Option<FileProblem>,
    pub file_name: String,
    /// Whether one of the listed files does not open.
    pub files_lost: bool,
    pub production_id: Option<String>,
    /// The same production, if the editor can open it.
    pub editable_id: Option<String>,
    pub downloads: Vec<DeliveryPartView>,
    pub prior: Vec<PriorProductionView>,
    pub cuts: Vec<CutPill>,
    pub files: Vec<DocView>,
    pub notes: Vec<NoteView>,
    pub chapters: Vec<ChapterView>,
}

#[derive(Template, Default)]
#[template(path = "add.html")]
pub struct AddTemplate {
    pub base: BaseCtx,
    pub is_add_cut: bool,
    pub film_title: String,
    pub cancel_href: String,
    pub title_val: String,
    pub collection_val: String,
    pub label_val: String,
    pub video_errors: Vec<String>,
    pub title_errors: Vec<String>,
    pub collection_errors: Vec<String>,
    pub label_errors: Vec<String>,
}

#[derive(Template, Default)]
#[template(path = "auth.html")]
pub struct AuthTemplate {
    pub base: BaseCtx,
    pub activation: bool,
    pub is_password_change: bool,
    pub account: String,
    pub code: String,
    pub next_url: String,
    pub username_val: String,
    pub non_field_errors: Vec<String>,
    pub old_password_errors: Vec<String>,
    pub new_password2_errors: Vec<String>,
}

pub struct MemberRow {
    pub id: i64,
    pub username: String,
    pub status: &'static str,
    pub is_active: bool,
    pub can_setup: bool,
}

#[derive(Template)]
#[template(path = "accounts.html")]
pub struct AccountsTemplate {
    pub base: BaseCtx,
    pub username_val: String,
    pub username_errors: Vec<String>,
    pub members: Vec<MemberRow>,
}

pub struct BrandPreview {
    pub name: String,
    pub accent_upper: String,
    pub logo: String,
    pub background: String,
}

#[derive(Template)]
#[template(path = "brand.html")]
pub struct BrandTemplate {
    pub base: BaseCtx,
    pub style: Option<BrandPreview>,
}

pub struct RevisionRow {
    pub id: String,
    pub title: String,
    pub scenes: u16,
    pub created: String,
}

#[derive(Template)]
#[template(path = "revisions.html")]
pub struct RevisionsTemplate {
    pub base: BaseCtx,
    pub items: Vec<RevisionRow>,
}

#[derive(Template)]
#[template(path = "expired.html")]
pub struct ExpiredTemplate {
    pub base: BaseCtx,
}

#[derive(Template)]
#[template(path = "lost.html")]
pub struct LostTemplate {
    pub base: BaseCtx,
    pub label: String,
    pub problem: FileProblem,
}

pub fn render_html<T: Template>(tmpl: &T, status: StatusCode) -> Result<Response, LibraryError> {
    Ok((
        status,
        [(CONTENT_TYPE, "text/html; charset=utf-8")],
        tmpl.render()?,
    )
        .into_response())
}
