use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Multipart, Path as AxumPath, RawQuery, State};
use axum::http::header::{
    CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, RANGE, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{Duration as ChronoDuration, Utc};
use packet::Limits;
use rusqlite::ErrorCode;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::AppState;
use crate::access::{AuthContext, redirect_response};
use crate::auth::{
    activation_page, check_activation_token, clear_session_cookie_header, dummy_password_work,
    generate_session_token, hash_password, make_unusable_password, password_auth_hash,
    safe_next_url, session_set_cookie_header, setup_file_path, valid_username, validate_password,
    verify_password,
};
use crate::brand::read_style;
use crate::config::{
    MAX_BRAND_BYTES, MAX_FORM_BYTES, MAX_NARRATE_BODY_BYTES, MAX_REVISION_BYTES, MAX_UPLOAD_BYTES,
    MAX_WRITER_BODY_BYTES, SESSION_AGE_SECONDS, TempFileGuard, create_private_dir, random_urlsafe,
};
use crate::db::{self, NewCutRow, SessionPayload, User};
use crate::error::LibraryError;
use crate::media::{
    ChapterInput, FileProblem, build_chapters, fingerprint, identify, inspect_movie, open_recorded,
    open_verified, project_hash, range_not_satisfiable, rebuild_scenes, script_project, slugify,
    stream_download_response, stream_movie_response, thumbnail,
};
use crate::templates::{
    AccountsTemplate, AddTemplate, AuthTemplate, BaseCtx, BrandPreview, BrandTemplate, ChapterView,
    CutPill, DeliveryPartView, DocView, ExpiredTemplate, FilmCard, HomeTemplate, LostTemplate,
    MemberRow, NoteView, PriorProductionView, RevisionRow, RevisionsTemplate, WatchTemplate,
    render_html,
};
use crate::writing::{
    NarratorStatus, narrator_status, plain, request_for, run_narration, run_writer, valid_stage,
    writer_name,
};

pub const PARTS: [(&str, &str, &str, &str); 6] = [
    ("movie", "preview.mp4", "Video", "MP4"),
    ("deck", "slides.pptx", "Slides", "PPTX"),
    ("brief", "brief.html", "Printable brief", "HTML"),
    ("voice", "build/narration.wav", "Voiceover", "WAV"),
    ("source", "project.brief.json", "Project", "JSON"),
    ("packet", "production.zip", "Production ZIP for v2", "ZIP"),
];

async fn blocking<F, T>(f: F) -> Result<T, LibraryError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| LibraryError::TaskJoin)
}

fn require_user(auth: &AuthContext) -> Result<(&User, &str), LibraryError> {
    match (&auth.user, &auth.session_hash) {
        (Some(u), Some(s)) => Ok((u, s.as_str())),
        _ => Err(LibraryError::Forbidden("Authentication required.")),
    }
}

fn require_staff(auth: &AuthContext) -> Result<(&User, &str), LibraryError> {
    let (user, hash) = require_user(auth)?;
    if !user.is_staff {
        return Err(LibraryError::Forbidden("Owner access required."));
    }
    Ok((user, hash))
}

async fn take_flashes(state: &AppState, session_hash: &str) -> Vec<String> {
    let (hash, now) = (session_hash.to_owned(), Utc::now());
    state
        .db
        .run(
            move |conn| Ok(db::mutate_flash(conn, &hash, now, std::mem::take)?.unwrap_or_default()),
        )
        .await
        .unwrap_or_default()
}

async fn add_flash(state: &AppState, session_hash: &str, message: &str) {
    let (hash, msg, now) = (session_hash.to_owned(), message.to_owned(), Utc::now());
    let _ = state
        .db
        .run(move |conn| {
            let _ = db::mutate_flash(conn, &hash, now, |f| f.push(msg))?;
            Ok(())
        })
        .await;
}

fn json_err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn decode_pct(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'+' {
            out.push(b' ');
            i += 1;
        } else if b == b'%'
            && let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(v1), Some(v2)) = (hex_val(h1), hex_val(h2))
        {
            out.push((v1 << 4) | v2);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_urlencoded(bytes: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in bytes.split(|&b| b == b'&').filter(|p| !p.is_empty()) {
        let (k, v) = match pair.iter().position(|&b| b == b'=') {
            Some(pos) => (
                pair.get(..pos).unwrap_or(&[]),
                pair.get(pos + 1..).unwrap_or(&[]),
            ),
            None => (pair, &[][..]),
        };
        map.insert(decode_pct(k), decode_pct(v));
    }
    map
}

async fn read_form_map(body: Body) -> Result<HashMap<String, String>, LibraryError> {
    let bytes = to_bytes(body, MAX_FORM_BYTES)
        .await
        .map_err(|_| LibraryError::PayloadTooLarge)?;
    Ok(parse_urlencoded(&bytes))
}

fn query_param(raw: Option<&str>, key: &str) -> String {
    raw.map(|q| parse_urlencoded(q.as_bytes()))
        .and_then(|mut m| m.remove(key))
        .unwrap_or_default()
}

async fn read_field_text(
    mut field: axum::extract::multipart::Field<'_>,
) -> Result<String, LibraryError> {
    let mut buf = Vec::new();
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|_| LibraryError::InvalidInput("Upload interrupted."))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_FORM_BYTES {
            return Err(LibraryError::PayloadTooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|_| LibraryError::InvalidInput("Invalid text encoding."))
}

async fn drain_field(mut field: axum::extract::multipart::Field<'_>) -> Result<(), LibraryError> {
    while field
        .chunk()
        .await
        .map_err(|_| LibraryError::InvalidInput("Upload interrupted."))?
        .is_some()
    {}
    Ok(())
}

async fn read_json_body(headers: &HeaderMap, body: Body, limit: usize) -> Option<Value> {
    let is_json = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return None;
    }
    serde_json::from_slice(&to_bytes(body, limit).await.ok()?).ok()
}

fn json_script(value: &Value, id: &str) -> Result<String, LibraryError> {
    let raw =
        serde_json::to_string(value).map_err(|_| LibraryError::InvalidInput("JSON failed"))?;
    let mut esc = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '<' => esc.push_str("\\u003C"),
            '>' => esc.push_str("\\u003E"),
            '&' => esc.push_str("\\u0026"),
            _ => esc.push(ch),
        }
    }
    Ok(format!(
        "<script id=\"{id}\" type=\"application/json\">{esc}</script>"
    ))
}

fn with_cookie(mut resp: Response, cookie_header: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(cookie_header) {
        resp.headers_mut().append(SET_COOKIE, v);
    }
    resp
}

fn base_for_optional(user: Option<&User>) -> BaseCtx {
    user.map_or_else(BaseCtx::anonymous, |u| {
        BaseCtx::for_user(u, false, false, Vec::new())
    })
}

async fn open_verified_async(path: String, stamp: String) -> Result<(File, u64), LibraryError> {
    blocking(move || open_verified(&path, &stamp)).await?
}

fn new_session(
    uid: i64,
    encoded_password: &str,
    now: chrono::DateTime<Utc>,
) -> (String, String, SessionPayload, chrono::DateTime<Utc>) {
    let (raw, hash) = generate_session_token();
    let payload = SessionPayload {
        uid,
        auth_hash: password_auth_hash(encoded_password),
        flash: Vec::new(),
    };
    (
        raw,
        hash,
        payload,
        now + ChronoDuration::seconds(SESSION_AGE_SECONDS),
    )
}

async fn load_owned_cut(
    state: &AppState,
    auth: &AuthContext,
    pk: Uuid,
) -> Result<(db::Cut, db::Film), LibraryError> {
    let uid = require_user(auth)?.0.id;
    state
        .db
        .run(move |c| db::get_owned_cut(c, pk, uid))
        .await?
        .ok_or(LibraryError::NotFound)
}

fn take_field(form: &mut HashMap<String, String>, key: &str) -> String {
    form.remove(key).unwrap_or_default()
}

async fn load_owned_cut_with_notes(
    state: &AppState,
    auth: &AuthContext,
    pk: Uuid,
) -> Result<(db::Cut, db::Film, Vec<db::Note>), LibraryError> {
    let uid = require_user(auth)?.0.id;
    state
        .db
        .run(move |c| {
            let (cut, film) = db::get_owned_cut(c, pk, uid)?.ok_or(LibraryError::NotFound)?;
            let notes = db::list_notes_for_cut(c, cut.id)?;
            Ok((cut, film, notes))
        })
        .await
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

pub async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}

pub async fn asset(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    method: Method,
) -> Result<Response, LibraryError> {
    let ctype = match name.as_str() {
        "dock.jpg" => "image/jpeg",
        "style.css" => "text/css",
        "bridge.js" | "app.js" | "writer.js" | "drafts.js" | "rewrite.js" | "narration.js" => {
            "text/javascript"
        }
        _ => return Err(LibraryError::NotFound),
    };
    let path = state
        .config
        .asset_path(&name)
        .ok_or(LibraryError::NotFound)?;
    let (file, size) = blocking(move || -> Result<(File, u64), LibraryError> {
        let f = File::open(&path).map_err(|_| LibraryError::NotFound)?;
        let len = f.metadata().map_err(|_| LibraryError::NotFound)?.len();
        Ok((f, len))
    })
    .await??;
    Ok(stream_download_response(
        file,
        size,
        &name,
        ctype,
        false,
        method == Method::HEAD,
    ))
}

pub async fn login_get(
    Extension(auth): Extension<AuthContext>,
    RawQuery(raw): RawQuery,
) -> Result<Response, LibraryError> {
    render_html(
        &AuthTemplate {
            base: base_for_optional(auth.user.as_ref()),
            next_url: query_param(raw.as_deref(), "next"),
            ..Default::default()
        },
        StatusCode::OK,
    )
}

pub async fn login_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    body: Body,
) -> Result<Response, LibraryError> {
    let mut form = read_form_map(body).await?;
    let (username, password, next) = (
        take_field(&mut form, "username"),
        take_field(&mut form, "password"),
        take_field(&mut form, "next"),
    );
    let uname = username.clone();
    let user_opt = state
        .db
        .run(move |c| db::get_user_by_username(c, &uname))
        .await?;
    let rounds = state.config.password_rounds;
    let verified = blocking(move || match user_opt {
        Some(u) if u.is_active && u.has_usable_password() => {
            verify_password(&password, &u.password).then_some(u)
        }
        _ => {
            dummy_password_work(&password, rounds);
            None
        }
    })
    .await?;

    if let Some(user) = verified {
        let (old, now) = (auth.session_hash, Utc::now());
        let (raw, hash, payload, exp) = new_session(user.id, &user.password, now);
        let accepted = state
            .db
            .run(move |c| {
                let tx = c.transaction()?;
                let still_valid = db::get_user_by_id(&tx, user.id)?
                    .is_some_and(|cur| cur.is_active && cur.password == user.password);
                if !still_valid {
                    return Ok(false);
                }
                if let Some(o) = old {
                    let _ = db::delete_session(&tx, &o);
                }
                db::update_user_last_login(&tx, user.id, now)?;
                db::insert_session(&tx, &hash, &payload, exp)?;
                tx.commit()?;
                Ok(true)
            })
            .await?;
        if accepted {
            return Ok(with_cookie(
                redirect_response(safe_next_url(&next)),
                &session_set_cookie_header(&state.config, &raw),
            ));
        }
    }

    render_html(
        &AuthTemplate {
            base: base_for_optional(auth.user.as_ref()),
            next_url: next,
            username_val: username,
            non_field_errors: vec![
                "Please enter a correct username and password. Note that both fields may be case-sensitive.".into(),
            ],
            ..Default::default()
        },
        StatusCode::OK,
    )
}

pub async fn logout_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    if let Some(hash) = auth.session_hash {
        state.db.run(move |c| db::delete_session(c, &hash)).await?;
    }
    Ok(with_cookie(
        redirect_response("/login/"),
        &clear_session_cookie_header(&state.config),
    ))
}

pub async fn password_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    render_html(
        &AuthTemplate {
            base: BaseCtx::for_user(user, false, false, flashes),
            is_password_change: true,
            ..Default::default()
        },
        StatusCode::OK,
    )
}

pub async fn password_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let mut form = read_form_map(body).await?;
    let (old_pw, new_pw1, new_pw2) = (
        take_field(&mut form, "old_password"),
        take_field(&mut form, "new_password1"),
        take_field(&mut form, "new_password2"),
    );
    let cur_hash = user.password.clone();
    let old_ok = blocking(move || verify_password(&old_pw, &cur_hash)).await?;
    let old_errors = if old_ok {
        Vec::new()
    } else {
        vec!["Your old password was entered incorrectly. Please enter it again.".into()]
    };
    let p2_errors = check_new_passwords(&new_pw1, &new_pw2, user);

    if old_errors.is_empty() && p2_errors.is_empty() {
        let rounds = state.config.password_rounds;
        let encoded = blocking(move || hash_password(&new_pw1, rounds)).await?;
        let (old_sess, uid, prev_hash) = (session_hash.to_owned(), user.id, user.password.clone());
        let (raw, new_hash, payload, exp) = new_session(uid, &encoded, Utc::now());
        let updated = state
            .db
            .run(move |c| {
                let tx = c.transaction()?;
                let changed = db::activate_user_password_cas(&tx, uid, &prev_hash, &encoded)?;
                if changed {
                    db::delete_session(&tx, &old_sess)?;
                    db::insert_session(&tx, &new_hash, &payload, exp)?;
                    tx.commit()?;
                }
                Ok(changed)
            })
            .await?;
        if !updated {
            return Ok(with_cookie(
                redirect_response("/login/"),
                &clear_session_cookie_header(&state.config),
            ));
        }
        return Ok(with_cookie(
            redirect_response("/"),
            &session_set_cookie_header(&state.config, &raw),
        ));
    }

    render_html(
        &AuthTemplate {
            base: BaseCtx::for_user(user, false, false, Vec::new()),
            is_password_change: true,
            old_password_errors: old_errors,
            new_password2_errors: p2_errors,
            ..Default::default()
        },
        StatusCode::OK,
    )
}

fn check_new_passwords(p1: &str, p2: &str, user: &User) -> Vec<String> {
    if p1 != p2 {
        vec!["The two password fields didn't match.".into()]
    } else {
        validate_password(p1, user)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
}

pub async fn activate_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<i64>,
) -> Result<Response, LibraryError> {
    if auth.user.is_some() {
        return Ok(redirect_response("/"));
    }
    let user = state
        .db
        .run(move |c| db::get_user_by_id(c, pk))
        .await?
        .filter(|u| u.is_active)
        .ok_or(LibraryError::NotFound)?;
    if user.has_usable_password() {
        return Ok(redirect_response("/login/"));
    }
    render_html(
        &AuthTemplate {
            activation: true,
            account: user.username,
            ..Default::default()
        },
        StatusCode::OK,
    )
}

pub async fn activate_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<i64>,
    body: Body,
) -> Result<Response, LibraryError> {
    if auth.user.is_some() {
        return Ok(redirect_response("/"));
    }
    let mut form = read_form_map(body).await?;
    let (code, new_pw1, new_pw2) = (
        take_field(&mut form, "code"),
        take_field(&mut form, "new_password1"),
        take_field(&mut form, "new_password2"),
    );
    let user = state
        .db
        .run(move |c| db::get_user_by_id(c, pk))
        .await?
        .filter(|u| u.is_active)
        .ok_or(LibraryError::NotFound)?;
    if user.has_usable_password() {
        return Ok(redirect_response("/login/"));
    }
    let now = Utc::now();
    if !check_activation_token(&state.config.signing_key, &user, &code, now) {
        return render_html(
            &ExpiredTemplate {
                base: BaseCtx::anonymous(),
            },
            StatusCode::BAD_REQUEST,
        );
    }

    let p2_errors = check_new_passwords(&new_pw1, &new_pw2, &user);
    if p2_errors.is_empty() {
        let rounds = state.config.password_rounds;
        let encoded = blocking(move || hash_password(&new_pw1, rounds)).await?;
        let prev = user.password.clone();
        let (raw, hash, payload, exp) = new_session(user.id, &encoded, now);
        let ok = state
            .db
            .run(move |c| {
                let tx = c.transaction()?;
                let updated = db::activate_user_password_cas(&tx, pk, &prev, &encoded)?;
                if updated {
                    db::update_user_last_login(&tx, pk, now)?;
                    db::insert_session(&tx, &hash, &payload, exp)?;
                }
                tx.commit()?;
                Ok(updated)
            })
            .await?;
        if !ok {
            return Ok(redirect_response("/login/"));
        }
        let _ = tokio::fs::remove_file(setup_file_path(&state.config.data_dir, &user)).await;
        return Ok(with_cookie(
            redirect_response("/"),
            &session_set_cookie_header(&state.config, &raw),
        ));
    }

    render_html(
        &AuthTemplate {
            activation: true,
            account: user.username,
            code,
            new_password2_errors: p2_errors,
            ..Default::default()
        },
        StatusCode::OK,
    )
}

pub async fn accounts_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_staff(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    render_html(
        &AccountsTemplate {
            base: BaseCtx::for_user(user, false, false, flashes),
            username_val: String::new(),
            username_errors: Vec::new(),
            members: load_member_rows(&state).await?,
        },
        StatusCode::OK,
    )
}

pub async fn accounts_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_staff(&auth)?;
    let mut form = read_form_map(body).await?;
    let raw_username = take_field(&mut form, "username");
    let name = raw_username.trim().to_owned();
    let error = if !valid_username(&name) {
        Some("Use letters, numbers, periods, dashes or underscores.")
    } else {
        let (n, pw) = (name.clone(), make_unusable_password());
        let created = state
            .db
            .run(move |c| {
                let tx = c.transaction()?;
                if db::username_exists_iexact(&tx, &n)? {
                    return Ok(false);
                }
                match db::create_user(&tx, &n, &pw, false) {
                    Ok(_) => {
                        tx.commit()?;
                        Ok(true)
                    }
                    Err(LibraryError::Db(rusqlite::Error::SqliteFailure(err, _)))
                        if err.code == ErrorCode::ConstraintViolation =>
                    {
                        Ok(false)
                    }
                    Err(err) => Err(err),
                }
            })
            .await?;
        if created {
            add_flash(
                &state,
                session_hash,
                "Account created. Download its private setup file to choose a password.",
            )
            .await;
            return Ok(redirect_response("/accounts/"));
        }
        Some("That name is taken.")
    };

    render_html(
        &AccountsTemplate {
            base: BaseCtx::for_user(user, false, false, Vec::new()),
            username_val: raw_username,
            username_errors: error.into_iter().map(str::to_owned).collect(),
            members: load_member_rows(&state).await?,
        },
        StatusCode::OK,
    )
}

async fn load_member_rows(state: &AppState) -> Result<Vec<MemberRow>, LibraryError> {
    let users = state.db.run(|c| db::list_members(c)).await?;
    Ok(users
        .into_iter()
        .map(|u| {
            let usable = u.has_usable_password();
            MemberRow {
                id: u.id,
                username: u.username,
                status: if !u.is_active {
                    "Disabled"
                } else if usable {
                    "Active"
                } else {
                    "Pending setup"
                },
                is_active: u.is_active,
                can_setup: u.is_active && !usable,
            }
        })
        .collect())
}

pub async fn member_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath((pk, action)): AxumPath<(i64, String)>,
) -> Result<Response, LibraryError> {
    let _ = require_staff(&auth)?;
    let person = state
        .db
        .run(move |c| db::get_user_by_id(c, pk))
        .await?
        .filter(|u| !u.is_staff)
        .ok_or(LibraryError::NotFound)?;
    if action == "toggle" {
        let next_active = !person.is_active;
        let new_pw = (!person.has_usable_password()).then(make_unusable_password);
        state
            .db
            .run(move |c| {
                let tx = c.transaction()?;
                db::update_member_active(&tx, pk, next_active, new_pw.as_deref())?;
                db::delete_sessions_for_user(&tx, pk)?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        return Ok(redirect_response("/accounts/"));
    }
    if action == "setup" && person.is_active && !person.has_usable_password() {
        let prev = person.password.clone();
        let fresh = make_unusable_password();
        let fresh_db = fresh.clone();
        let rotated = state
            .db
            .run(move |c| db::activate_user_password_cas(c, pk, &prev, &fresh_db))
            .await?;
        if !rotated {
            return Err(LibraryError::NotFound);
        }
        let mut updated_person = person;
        updated_person.password = fresh;
        let page = activation_page(
            &state.config.signing_key,
            &updated_person,
            &format!("{}/", state.config.site_origin),
            Utc::now(),
        );
        return Ok((
            StatusCode::OK,
            [
                (CONTENT_TYPE, "text/html; charset=utf-8"),
                (
                    CONTENT_DISPOSITION,
                    "attachment; filename=\"Set up Brief Studio.html\"",
                ),
            ],
            page,
        )
            .into_response());
    }
    Err(LibraryError::NotFound)
}

pub async fn home(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    RawQuery(raw): RawQuery,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    let uid = user.id;
    let rows = state
        .db
        .run(move |c| db::list_films_with_cuts(c, uid))
        .await?;

    let (mut cut_count, mut collections, mut films) =
        (0usize, BTreeSet::new(), Vec::with_capacity(rows.len()));
    for (film, cuts) in rows {
        cut_count += cuts.len();
        if !film.collection.is_empty() {
            collections.insert(film.collection.clone());
        }
        let Some(main) = (if film.key.starts_with("studio-") {
            cuts.last()
        } else {
            cuts.first()
        }) else {
            continue;
        };
        let more = cuts.iter().fold(String::new(), |mut acc, c| {
            acc.push_str(&c.label);
            acc.push(' ');
            acc.push_str(&c.version);
            acc.push(' ');
            acc
        });
        films.push(FilmCard {
            cover_id: main.id.hyphenated().to_string(),
            title: film.title,
            collection: film.collection,
            date_ymd: film.date.format("%Y%m%d").to_string(),
            date_short: film.date.format("%b %-d").to_string(),
            more,
            cover_duration: main.duration(),
            cut_count: cuts.len(),
        });
    }

    let (data_dir, u_clone) = (state.config.data_dir.clone(), user.clone());
    let wname = blocking(move || writer_name(&data_dir, &u_clone)).await?;
    render_html(
        &HomeTemplate {
            base: BaseCtx::for_user(user, true, false, flashes),
            unavailable: !query_param(raw.as_deref(), "unavailable").is_empty(),
            films,
            cut_count,
            writer_name: wname,
            collections: collections.into_iter().collect(),
        },
        StatusCode::OK,
    )
}

/// The file name in quotes. The library's own copies have names that nobody knows.
fn file_name_for_people(path: &str, data_dir: &Path) -> String {
    let path = Path::new(path);
    match path.file_name() {
        Some(name) if !path.starts_with(data_dir) => format!("“{}”", name.to_string_lossy()),
        _ => "It".to_owned(),
    }
}

/// A page instead of a download for a file that does not open.
fn lost_page(user: &User, label: &str, problem: FileProblem) -> Result<Response, LibraryError> {
    render_html(
        &LostTemplate {
            base: BaseCtx::for_user(user, true, false, Vec::new()),
            label: label.to_owned(),
            problem,
        },
        StatusCode::NOT_FOUND,
    )
}

pub async fn watch_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
    RawQuery(raw): RawQuery,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    let uid = user.id;
    let (cut, film, cuts, files, notes, versions) = state
        .db
        .run(move |c| {
            let (cut, film) = db::get_owned_cut(c, pk, uid)?.ok_or(LibraryError::NotFound)?;
            Ok((
                cut.clone(),
                film.clone(),
                db::list_cuts_for_film(c, film.id)?,
                db::list_attachments_for_film(c, film.id)?,
                db::list_notes_for_cut(c, cut.id)?,
                db::list_productions_for_cut(c, cut.id)?,
            ))
        })
        .await?;

    let (cut, versions, files, problem, zip_problem) = blocking(move || {
        let problem = |path: &str, stamp: &str| open_recorded(path, stamp).err();
        let files: Vec<DocView> = files
            .into_iter()
            .map(|d| {
                let suffix = d.suffix();
                DocView {
                    problem: problem(&d.path, &d.fingerprint),
                    is_brief_json: suffix == "JSON" && d.path.contains(".brief.json"),
                    id: d.id.hyphenated().to_string(),
                    suffix,
                    label: d.label,
                }
            })
            .collect();
        let film = problem(&cut.path, &cut.fingerprint);
        let zip = versions
            .first()
            .and_then(|p| problem(&p.path, &p.fingerprint));
        (cut, versions, files, film, zip)
    })
    .await?;
    let production_id = versions.first().map(|p| p.id.hyphenated().to_string());

    render_html(
        &WatchTemplate {
            problem,
            file_name: file_name_for_people(&cut.path, &state.config.data_dir),
            files_lost: zip_problem.is_some() || files.iter().any(|d| d.problem.is_some()),
            editable_id: production_id.clone().filter(|_| zip_problem.is_none()),
            production_id,
            base: BaseCtx::for_user(user, true, false, flashes),
            film_id: film.id.hyphenated().to_string(),
            film_title: film.title,
            film_collection: film.collection,
            film_date: film.date.format("%b %-d, %Y").to_string(),
            cut_id: cut.id.hyphenated().to_string(),
            cut_label: cut.label.clone(),
            cut_width: cut.width,
            cut_height: cut.height,
            cut_duration: cut.duration(),
            cut_version: cut.version.clone(),
            allow_reuse: cut.seconds < 600.0,
            capture_failed: !query_param(raw.as_deref(), "capture").is_empty(),
            downloads: PARTS
                .iter()
                .map(|&(key, _, label, badge)| DeliveryPartView {
                    problem: if key == "movie" { problem } else { zip_problem },
                    key,
                    label,
                    badge,
                })
                .collect(),
            prior: versions
                .iter()
                .skip(1)
                .map(|p| PriorProductionView {
                    id: p.id.hyphenated().to_string(),
                    created: p.created.format("%b %-d, %Y · %H:%M:%S").to_string(),
                })
                .collect(),
            cuts: cuts
                .into_iter()
                .map(|c| CutPill {
                    current: c.id == cut.id,
                    duration: c.duration(),
                    id: c.id.hyphenated().to_string(),
                    label: c.label,
                })
                .collect(),
            files,
            notes: notes
                .into_iter()
                .map(|n| NoteView {
                    id: n.id.hyphenated().to_string(),
                    at: format!("{}", normalize_zero(n.at)),
                    stamp: n.stamp(),
                    text: n.text,
                    done: n.done,
                })
                .collect(),
            chapters: cut
                .chapters
                .into_iter()
                .map(|ch| ChapterView {
                    start: format!("{}", ch.start),
                    time: ch.time,
                    title: ch.title,
                    text: ch.text,
                })
                .collect(),
        },
        StatusCode::OK,
    )
}

pub async fn watch_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
    body: Body,
) -> Result<Response, LibraryError> {
    let (cut, _) = load_owned_cut(&state, &auth, pk).await?;
    let form = read_form_map(body).await?;
    let action = form.get("action").map(String::as_str).unwrap_or("");

    match action {
        "add" => {
            let at: f64 = form
                .get("at")
                .map(String::as_str)
                .unwrap_or("")
                .trim()
                .parse()
                .map_err(|_| LibraryError::InvalidInput("Invalid timestamp."))?;
            let text = form
                .get("text")
                .map(String::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if !at.is_finite()
                || !(0.0..=cut.seconds).contains(&at)
                || !(1..=1500).contains(&text.chars().count())
            {
                return Err(LibraryError::InvalidInput("Invalid note."));
            }
            let (cid, rounded) = (
                cut.id,
                normalize_zero((at * 1000.0).round_ties_even() / 1000.0),
            );
            state
                .db
                .run(move |c| db::create_note(c, cid, rounded, &text))
                .await?;
        }
        "resolve" | "reopen" => {
            let note_raw = form.get("note").map(String::as_str).unwrap_or("").trim();
            let note_id = Uuid::parse_str(note_raw).map_err(|_| LibraryError::NotFound)?;
            let (cid, done) = (cut.id, action == "resolve");
            if !state
                .db
                .run(move |c| db::set_note_done(c, cid, note_id, done))
                .await?
            {
                return Err(LibraryError::NotFound);
            }
        }
        _ => return Err(LibraryError::InvalidInput("Unsupported action.")),
    }
    Ok(redirect_response(&format!(
        "/watch/{}/?notes=1",
        cut.id.hyphenated()
    )))
}

pub async fn movie(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
    headers: HeaderMap,
    method: Method,
) -> Result<Response, LibraryError> {
    let (cut, _) = load_owned_cut(&state, &auth, pk).await?;
    let (file, size) = open_verified_async(cut.path, cut.fingerprint).await?;
    let range_hdr = match headers.get(RANGE) {
        None => None,
        Some(raw) => match raw.to_str() {
            Ok("") => None,
            Ok(s) => Some(s),
            Err(_) => return Ok(range_not_satisfiable(size)),
        },
    };
    stream_movie_response(file, size, range_hdr, method == Method::HEAD).await
}

pub async fn poster(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (cut, _) = load_owned_cut(&state, &auth, pk).await?;
    Ok((StatusCode::OK, [(CONTENT_TYPE, "image/jpeg")], cut.poster).into_response())
}

pub async fn attachment(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
    method: Method,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let item = state
        .db
        .run(move |c| db::get_owned_attachment(c, pk, uid))
        .await?
        .ok_or(LibraryError::NotFound)?;
    let filename = Path::new(&item.path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    let opened = blocking(move || open_recorded(&item.path, &item.fingerprint)).await?;
    let (file, size) = match opened {
        Ok(opened) => opened,
        Err(problem) => return lost_page(user, &item.label, problem),
    };
    Ok(stream_download_response(
        file,
        size,
        &filename,
        "application/octet-stream",
        true,
        method == Method::HEAD,
    ))
}

pub async fn summary(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (cut, film, notes) = load_owned_cut_with_notes(&state, &auth, pk).await?;
    let mut lines = vec![
        film.title,
        format!("{}  {}", cut.label, cut.version),
        String::new(),
    ];
    lines.extend(notes.into_iter().map(|n| {
        format!(
            "{}  {}  {}",
            n.stamp(),
            if n.done { "Done" } else { "Open" },
            n.text
        )
    }));
    Ok((
        StatusCode::OK,
        [
            (CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=\"Review notes.txt\"",
            ),
        ],
        lines.join("\n"),
    )
        .into_response())
}

pub async fn add_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    film_pk: Option<AxumPath<Uuid>>,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let film_pk = film_pk.map(|AxumPath(id)| id);
    let flashes = take_flashes(&state, session_hash).await;
    let (film_title, cancel_href) = load_film_cancel(&state, user.id, film_pk).await?;
    render_html(
        &AddTemplate {
            base: BaseCtx::for_user(user, false, false, flashes),
            is_add_cut: film_pk.is_some(),
            film_title,
            cancel_href,
            ..Default::default()
        },
        StatusCode::OK,
    )
}

async fn load_film_cancel(
    state: &AppState,
    uid: i64,
    film_pk: Option<Uuid>,
) -> Result<(String, String), LibraryError> {
    let Some(fid) = film_pk else {
        return Ok((String::new(), "/".into()));
    };
    state
        .db
        .run(move |c| {
            let film = db::get_owned_film(c, fid, uid)?.ok_or(LibraryError::NotFound)?;
            let cuts = db::list_cuts_for_film(c, film.id)?;
            let href = cuts.first().map_or_else(
                || "/".into(),
                |cut| format!("/watch/{}/", cut.id.hyphenated()),
            );
            Ok((film.title, href))
        })
        .await
}

enum StreamErr {
    TooLarge,
    Broken,
}

async fn stream_field_to_disk(
    mut field: axum::extract::multipart::Field<'_>,
    dir: &Path,
    prefix: &str,
    limit: u64,
) -> Result<(TempFileGuard, u64), StreamErr> {
    let (dir_o, pfx) = (dir.to_path_buf(), prefix.to_owned());
    let (guard, std_file) = blocking(move || TempFileGuard::create_in(&dir_o, &pfx, ".part"))
        .await
        .map_err(|_| StreamErr::Broken)?
        .map_err(|_| StreamErr::Broken)?;
    let mut file = tokio::fs::File::from_std(std_file);
    let mut written = 0u64;
    while let Some(chunk) = field.chunk().await.map_err(|_| StreamErr::Broken)? {
        written = written.saturating_add(chunk.len() as u64);
        if written > limit {
            return Err(StreamErr::TooLarge);
        }
        file.write_all(&chunk)
            .await
            .map_err(|_| StreamErr::Broken)?;
    }
    file.flush().await.map_err(|_| StreamErr::Broken)?;
    Ok((guard, written))
}

pub async fn add_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    film_pk: Option<AxumPath<Uuid>>,
    mut multipart: Multipart,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let uid = user.id;
    let film_pk = film_pk.map(|AxumPath(id)| id);
    let (film_title, cancel_href) = load_film_cancel(&state, uid, film_pk).await?;
    let upload_dir = state.config.data_dir.join("uploads").join(uid.to_string());

    let (mut title, mut collection, mut label) = (String::new(), String::new(), String::new());
    let (mut video_guard, mut video_size) = (None, 0u64);
    let (mut video_errors, mut title_errors, mut collection_errors, mut label_errors) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| LibraryError::InvalidInput("Upload interrupted."))?
    {
        match field.name().unwrap_or("") {
            "video" => {
                if !field
                    .file_name()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .ends_with(".mp4")
                {
                    video_errors.push("Choose an MP4 up to 512 MB.".into());
                    drain_field(field).await?;
                } else {
                    match stream_field_to_disk(field, &upload_dir, "vid", MAX_UPLOAD_BYTES).await {
                        Ok((g, n)) => {
                            video_guard = Some(g);
                            video_size = n;
                        }
                        Err(StreamErr::TooLarge) => {
                            video_errors.push("Choose an MP4 up to 512 MB.".into())
                        }
                        Err(StreamErr::Broken) => {
                            return Err(LibraryError::InvalidInput("Upload interrupted."));
                        }
                    }
                }
            }
            "title" => title = read_field_text(field).await?.trim().into(),
            "collection" => collection = read_field_text(field).await?.trim().into(),
            "label" => label = read_field_text(field).await?.trim().into(),
            _ => drain_field(field).await?,
        }
    }

    if video_errors.is_empty() && (video_guard.is_none() || video_size == 0) {
        video_errors.push("Choose an MP4 up to 512 MB.".into());
    }
    if film_pk.is_none() {
        if title.is_empty() || title.chars().count() > 180 {
            title_errors.push("Enter a title up to 180 characters.".into());
        }
        if collection.chars().count() > 90 {
            collection_errors.push("Enter a collection up to 90 characters.".into());
        }
    }
    if label.chars().count() > 100 {
        label_errors.push("Enter a cut name up to 100 characters.".into());
    }

    if video_errors.is_empty()
        && title_errors.is_empty()
        && collection_errors.is_empty()
        && label_errors.is_empty()
        && let Some(mut guard) = video_guard
    {
        let (db, runner, timeout) = (
            state.db.clone(),
            Arc::clone(&state.runner),
            state.config.media_timeout,
        );
        let (t, col, lbl, dir_c) = (
            title.clone(),
            collection.clone(),
            label.clone(),
            upload_dir.clone(),
        );
        let res = blocking(move || -> Result<(Uuid, bool), LibraryError> {
            let tmp = guard
                .path()
                .ok_or(LibraryError::InvalidMedia("Missing upload."))?
                .to_path_buf();
            let (canon, stamp, digest) = identify(&tmp)?;
            if let Some(existing) =
                db.run_sync(|c| db::find_existing_cut(c, uid, film_pk, &digest))?
            {
                return Ok((existing.id, false));
            }
            let info = inspect_movie(&canon, timeout, runner.as_ref())?;
            let poster = thumbnail(&canon, info.seconds, None, timeout, runner.as_ref())?;
            let final_path = dir_c.join(format!("{}.mp4", Uuid::new_v4().simple()));
            let mut final_guard = TempFileGuard::from_path(final_path.clone());
            guard.persist_to(&final_path)?;
            let path_str = final_path.to_string_lossy().into_owned();
            let (cut_id, created) = db.run_sync(|c| {
                db::save_uploaded_cut(
                    c,
                    uid,
                    film_pk,
                    &t,
                    &col,
                    &lbl,
                    &NewCutRow {
                        path: &path_str,
                        fingerprint: &stamp,
                        digest: &digest,
                        seconds: info.seconds,
                        width: info.width,
                        height: info.height,
                        chapters_json: "[]",
                        poster: &poster,
                    },
                )
            })?;
            if created {
                final_guard.disarm();
            }
            Ok((cut_id, created))
        })
        .await?;

        match res {
            Ok((cut_id, created)) => {
                if !created {
                    add_flash(&state, session_hash, "You already have this cut. Opened the existing copy.").await;
                }
                return Ok(redirect_response(&format!("/watch/{}/", cut_id.hyphenated())));
            }
            Err(_) => video_errors.push(
                "Could not read the movie. Use a complete H.264 MP4 and check that FFmpeg is installed.".into(),
            ),
        }
    }

    render_html(
        &AddTemplate {
            base: BaseCtx::for_user(user, false, false, Vec::new()),
            is_add_cut: film_pk.is_some(),
            film_title,
            cancel_href,
            title_val: title,
            collection_val: collection,
            label_val: label,
            video_errors,
            title_errors,
            collection_errors,
            label_errors,
        },
        StatusCode::OK,
    )
}

pub async fn produce_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    mut multipart: Multipart,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let uid = user.id;
    let prod_dir = state
        .config
        .data_dir
        .join("productions")
        .join(uid.to_string());
    let (mut action, mut parent_raw, mut packet_guard, mut packet_size, mut too_large) =
        (String::new(), String::new(), None, 0u64, false);

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| LibraryError::InvalidInput("Upload interrupted."))?
    {
        match field.name().unwrap_or("") {
            "action" => action = read_field_text(field).await?,
            "parent" => parent_raw = read_field_text(field).await?.trim().into(),
            "packet" => match stream_field_to_disk(field, &prod_dir, "pkt", MAX_UPLOAD_BYTES).await
            {
                Ok((g, n)) => {
                    packet_guard = Some(g);
                    packet_size = n;
                }
                Err(StreamErr::TooLarge) => too_large = true,
                Err(StreamErr::Broken) => {
                    return Err(LibraryError::InvalidInput("Upload interrupted."));
                }
            },
            _ => drain_field(field).await?,
        }
    }

    let importing = action == "import";
    let parent_film_id = if !parent_raw.is_empty() {
        let pid = Uuid::parse_str(&parent_raw).map_err(|_| LibraryError::NotFound)?;
        let (_, _, film) = state
            .db
            .run(move |c| db::get_owned_production(c, pid, uid))
            .await?
            .ok_or(LibraryError::NotFound)?;
        Some(film.id)
    } else {
        None
    };

    let Some(mut archive_guard) = packet_guard.filter(|_| !too_large && packet_size > 0) else {
        return Ok(produce_problem(
            &state,
            session_hash,
            importing,
            "Choose a Production ZIP up to 512 MB.",
        )
        .await);
    };

    let (db, runner, timeout) = (
        state.db.clone(),
        Arc::clone(&state.runner),
        state.config.media_timeout,
    );
    let res = blocking(move || -> Result<(Uuid, Uuid), LibraryError> {
        create_private_dir(&prod_dir)?;
        let tmp_zip = archive_guard
            .path()
            .ok_or(LibraryError::InvalidMedia("Missing archive."))?
            .to_path_buf();
        let mut pkt = packet::read(File::open(&tmp_zip)?, Limits::LIBRARY)?;
        let (mut prev_guard, mut prev_file) =
            TempFileGuard::create_in(&prod_dir, "preview", ".mp4.part")?;
        pkt.extract_file("preview.mp4", &mut prev_file)?;
        prev_file.sync_all()?;
        drop(prev_file);

        let prev_path = prev_guard
            .path()
            .ok_or(LibraryError::InvalidMedia("Missing preview."))?
            .to_path_buf();
        let (canon_prev, prev_stamp, digest) = identify(&prev_path)?;
        let info = inspect_movie(&canon_prev, timeout, runner.as_ref())?;
        let delta = (info.seconds - pkt.timeline.total).abs();
        if delta.is_nan() || delta > 0.15 {
            return Err(LibraryError::InvalidMedia(
                "Movie and narration duration differ",
            ));
        }
        let chapter_inputs: Vec<ChapterInput> = pkt
            .project
            .scenes
            .iter()
            .zip(&pkt.timeline.scenes)
            .map(|(s, t)| ChapterInput {
                title: s.title.clone(),
                text: s.say.clone(),
                start: t.start,
            })
            .collect();
        let chapters_json = serde_json::to_string(&build_chapters(&chapter_inputs, info.seconds)?)
            .map_err(|_| LibraryError::InvalidMedia("Chapter encoding failed."))?;
        let poster = thumbnail(&canon_prev, info.seconds, None, timeout, runner.as_ref())?;
        let source_hash = project_hash(&pkt.project_json)?;
        let archive_stamp = fingerprint(&fs::metadata(&tmp_zip)?);

        let stem = Uuid::new_v4().simple().to_string();
        let (final_zip, final_mp4) = (
            prod_dir.join(format!("{stem}.zip")),
            prod_dir.join(format!("{stem}.mp4")),
        );
        let (mut fz_guard, mut fm_guard) = (
            TempFileGuard::from_path(final_zip.clone()),
            TempFileGuard::from_path(final_mp4.clone()),
        );
        archive_guard.persist_to(&final_zip)?;
        prev_guard.persist_to(&final_mp4)?;

        let (zip_s, mp4_s) = (
            final_zip.to_string_lossy().into_owned(),
            final_mp4.to_string_lossy().into_owned(),
        );
        let (cut_id, prod_id, keep_zip, keep_mp4) = db.run_sync(|c| {
            db::save_production_bundle(
                c,
                uid,
                parent_film_id,
                &pkt.project.title,
                &source_hash,
                &zip_s,
                &archive_stamp,
                &NewCutRow {
                    path: &mp4_s,
                    fingerprint: &prev_stamp,
                    digest: &digest,
                    seconds: info.seconds,
                    width: info.width,
                    height: info.height,
                    chapters_json: &chapters_json,
                    poster: &poster,
                },
            )
        })?;
        if keep_zip {
            fz_guard.disarm();
        }
        if keep_mp4 {
            fm_guard.disarm();
        }
        Ok((cut_id, prod_id))
    })
    .await?;

    match res {
        Ok((cut_id, _)) if importing => Ok(redirect_response(&format!("/watch/{}/", cut_id.hyphenated()))),
        Ok((cut_id, prod_id)) => Ok((
            StatusCode::CREATED,
            Json(json!({
                "watch": format!("/watch/{}/", cut_id.hyphenated()),
                "source": format!("/assemble/{}/", prod_id.hyphenated()),
            })),
        )
            .into_response()),
        Err(_) => Ok(produce_problem(
            &state,
            session_hash,
            importing,
            "Couldn\u{2019}t verify the movie, narration and slides. Choose a complete Brief Studio Production ZIP.",
        )
        .await),
    }
}

async fn produce_problem(
    state: &AppState,
    session_hash: &str,
    importing: bool,
    msg: &str,
) -> Response {
    if importing {
        add_flash(state, session_hash, msg).await;
        redirect_response("/add/")
    } else {
        json_err(StatusCode::BAD_REQUEST, msg)
    }
}

pub async fn deliver(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath((pk, part)): AxumPath<(Uuid, String)>,
    method: Method,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let (_, entry_path, label, _) = PARTS
        .iter()
        .find(|&&(k, _, _, _)| k == part)
        .copied()
        .ok_or(LibraryError::NotFound)?;
    let (production, cut, film) = state
        .db
        .run(move |c| db::get_owned_production(c, pk, uid))
        .await?
        .ok_or(LibraryError::NotFound)?;

    let slug = slugify(&film.title);
    let prefix: String = if slug.is_empty() {
        "brief".into()
    } else {
        slug.chars().take(80).collect()
    };
    let leaf = Path::new(entry_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(entry_path);
    let filename = format!("{prefix}-{leaf}");
    let data_dir = state.config.data_dir.clone();

    let whole = matches!(part.as_str(), "movie" | "packet");
    let (path, stamp) = if part == "movie" {
        (cut.path, cut.fingerprint)
    } else {
        (production.path, production.fingerprint)
    };
    let (source, source_size) = match blocking(move || open_recorded(&path, &stamp)).await? {
        Ok(opened) => opened,
        Err(problem) => return lost_page(user, label, problem),
    };

    let (file, size) = blocking(move || -> Result<(File, u64), LibraryError> {
        if whole {
            return Ok((source, source_size));
        }
        let mut pkt = packet::read(source, Limits::LIBRARY)?;
        let (guard, mut out_file) = TempFileGuard::create_in(&data_dir, "deliver", ".part")?;
        let out_path = guard
            .path()
            .ok_or(LibraryError::InvalidMedia("Missing temp file."))?
            .to_path_buf();
        pkt.extract_file(entry_path, &mut out_file)?;
        out_file.sync_all()?;
        drop(out_file);
        let mut read_back = File::open(&out_path)?;
        let len = read_back.metadata()?.len();
        read_back.seek(SeekFrom::Start(0))?;
        drop(guard);
        Ok((read_back, len))
    })
    .await??;

    Ok(stream_download_response(
        file,
        size,
        &filename,
        "application/octet-stream",
        true,
        method == Method::HEAD,
    ))
}

pub async fn assemble(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let (production, notes) = state
        .db
        .run(move |c| {
            let (prod, cut, _) =
                db::get_owned_production(c, pk, uid)?.ok_or(LibraryError::NotFound)?;
            Ok((prod, db::list_notes_for_cut(c, cut.id)?))
        })
        .await?;

    let project = blocking(move || -> Result<Value, LibraryError> {
        let (archive_file, _) = open_verified(&production.path, &production.fingerprint)?;
        let pkt = packet::read(archive_file, Limits::LIBRARY)?;
        let (mut project, timeline) = (pkt.project_json, pkt.timeline);
        if let Some(scenes) = project.get_mut("scenes").and_then(Value::as_array_mut) {
            for note in notes {
                let idx = timeline
                    .scenes
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.start <= note.at)
                    .map(|(i, _)| i)
                    .max()
                    .unwrap_or(0);
                let start = timeline.scenes.get(idx).map_or(0.0, |s| s.start);
                let at = normalize_zero(((note.at - start) * 1000.0).round_ties_even() / 1000.0);
                let item = json!({ "text": note.text, "at": at, "done": note.done });
                if let Some(obj) = scenes.get_mut(idx).and_then(Value::as_object_mut)
                    && let Some(arr) = obj
                        .entry("notes")
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()
                {
                    let exists = arr.iter().any(|existing| {
                        existing.as_object().is_some_and(|o| {
                            o.get("text").and_then(Value::as_str) == Some(note.text.as_str())
                                && o.get("done").and_then(Value::as_bool) == Some(note.done)
                                && o.get("at").and_then(Value::as_f64) == Some(at)
                        })
                    });
                    if !exists {
                        arr.push(item);
                    }
                }
            }
        }
        Ok(project)
    })
    .await??;
    Ok(Json(project).into_response())
}

pub async fn editor_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let style = state.db.run(move |c| db::get_brand_style(c, uid)).await?;
    let editor_path = state.config.require_editor()?;
    let (data_dir, u_clone) = (state.config.data_dir.clone(), user.clone());

    let (html, nonce) = blocking(move || -> Result<(String, String), LibraryError> {
        let mut template = fs::read_to_string(&editor_path)?;
        if let Some(s) = style {
            template = template.replacen("<body>", &format!("<body>{}", json_script(&s, "profileStyle")?), 1);
        }
        let mut extra = String::from("<script src=\"/assets/bridge.js\"></script>");
        let wname = writer_name(&data_dir, &u_clone);
        if !wname.is_empty() {
            extra.push_str(&json_script(&Value::String(wname), "writerName")?);
            extra.push_str("<script src=\"/assets/drafts.js\"></script><script src=\"/assets/rewrite.js\"></script><script src=\"/assets/writer.js\"></script>");
        }
        let voice_choices = match narrator_status(&data_dir, &u_clone) {
            NarratorStatus::Ready(cfg) => cfg.choices,
            NarratorStatus::KokoroIncomplete { choices, .. } => choices,
            NarratorStatus::Disabled => Vec::new(),
        };
        if !voice_choices.is_empty() {
            let names: Vec<Value> = voice_choices.into_iter().map(|(n, _)| Value::String(n)).collect();
            extra.push_str(&json_script(&Value::Array(names), "voiceNames")?);
            extra.push_str("<script src=\"/assets/narration.js\"></script>");
        }
        let nonce = random_urlsafe(24);
        let html = template
            .replacen("connect-src 'none'", "connect-src 'self'", 1)
            .replacen("script-src 'unsafe-inline'", "script-src 'unsafe-inline' 'self'", 1)
            .replacen("<button id=\"new\">", "<button id=\"libraryHome\">Library</button><button id=\"new\">", 1)
            .replacen("<button id=\"save\">Save project</button>", "<button id=\"save\">Download</button><button id=\"keep\" data-token=\"\">Save revision</button>", 1)
            .replacen("<!-- LIBRARY -->", &extra, 1)
            .replace("<script>\n", &format!("<script nonce=\"{nonce}\">\n"));
        Ok((html, nonce))
    })
    .await??;

    let csp = format!(
        "default-src 'none'; script-src 'self' 'nonce-{nonce}'; style-src 'unsafe-inline'; \
         img-src data: blob:; media-src data: blob:; connect-src 'self'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'"
    );
    let mut resp = (
        StatusCode::OK,
        [(CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&csp) {
        resp.headers_mut().insert(CONTENT_SECURITY_POLICY, v);
    }
    Ok(resp)
}

pub async fn brand_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    let uid = user.id;
    let style = state
        .db
        .run(move |c| db::get_brand_style(c, uid))
        .await?
        .and_then(|v| {
            let o = v.as_object()?;
            Some(BrandPreview {
                name: o.get("name")?.as_str()?.into(),
                accent_upper: o.get("accent")?.as_str()?.to_ascii_uppercase(),
                logo: o.get("logo").and_then(Value::as_str).unwrap_or("").into(),
                background: o
                    .get("background")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
            })
        });
    render_html(
        &BrandTemplate {
            base: BaseCtx::for_user(user, false, false, flashes),
            style,
        },
        StatusCode::OK,
    )
}

enum BrandUpload {
    Remove,
    Style(Vec<u8>),
    Invalid,
}

async fn read_brand_upload(headers: &HeaderMap, body: Body) -> BrandUpload {
    let is_multipart = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"));
    if !is_multipart {
        return match read_form_map(body).await {
            Ok(form) if form.get("remove").is_some_and(|v| v == "1") => BrandUpload::Remove,
            _ => BrandUpload::Invalid,
        };
    }
    let Ok(req) = axum::http::Request::builder()
        .header(
            CONTENT_TYPE,
            headers
                .get(CONTENT_TYPE)
                .cloned()
                .unwrap_or_else(|| HeaderValue::from_static("multipart/form-data")),
        )
        .body(body)
    else {
        return BrandUpload::Invalid;
    };
    let Ok(mut mp) = <Multipart as axum::extract::FromRequest<()>>::from_request(req, &()).await
    else {
        return BrandUpload::Invalid;
    };
    let (mut remove, mut style_bytes) = (false, None);
    loop {
        match mp.next_field().await {
            Ok(Some(mut field)) => match field.name().unwrap_or("") {
                "remove" => match read_field_text(field).await {
                    Ok(t) => remove |= t == "1",
                    Err(_) => return BrandUpload::Invalid,
                },
                "style" => {
                    let mut buf = Vec::new();
                    loop {
                        match field.chunk().await {
                            Ok(Some(chunk)) => {
                                if buf.len().saturating_add(chunk.len()) > MAX_BRAND_BYTES {
                                    return BrandUpload::Invalid;
                                }
                                buf.extend_from_slice(&chunk);
                            }
                            Ok(None) => break,
                            Err(_) => return BrandUpload::Invalid,
                        }
                    }
                    style_bytes = Some(buf);
                }
                _ => {
                    if drain_field(field).await.is_err() {
                        return BrandUpload::Invalid;
                    }
                }
            },
            Ok(None) => break,
            Err(_) => return BrandUpload::Invalid,
        }
    }
    if remove {
        BrandUpload::Remove
    } else if let Some(bytes) = style_bytes {
        BrandUpload::Style(bytes)
    } else {
        BrandUpload::Invalid
    }
}

pub async fn brand_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let uid = user.id;
    match read_brand_upload(&headers, body).await {
        BrandUpload::Remove => {
            state
                .db
                .run(move |c| db::delete_brand_style(c, uid))
                .await?;
            add_flash(
                &state,
                session_hash,
                "Default removed. Saved projects keep their existing style.",
            )
            .await;
        }
        BrandUpload::Style(bytes) => {
            if let Ok(style) = blocking(move || read_style(&bytes)).await? {
                state
                    .db
                    .run(move |c| db::set_brand_style(c, uid, &style))
                    .await?;
                add_flash(
                    &state,
                    session_hash,
                    "Brand saved for new briefs in your account.",
                )
                .await;
            } else {
                add_flash(
                    &state,
                    session_hash,
                    "Choose a valid Brief Studio style with a name, accent and embedded images.",
                )
                .await;
            }
        }
        BrandUpload::Invalid => {
            add_flash(
                &state,
                session_hash,
                "Choose a valid Brief Studio style with a name, accent and embedded images.",
            )
            .await;
        }
    }
    Ok(redirect_response("/brand/"))
}

pub async fn revisions_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Response, LibraryError> {
    let (user, session_hash) = require_user(&auth)?;
    let flashes = take_flashes(&state, session_hash).await;
    let uid = user.id;
    let items = state
        .db
        .run(move |c| db::list_revisions_for_user(c, uid))
        .await?;
    render_html(
        &RevisionsTemplate {
            base: BaseCtx::for_user(user, false, true, flashes),
            items: items
                .into_iter()
                .map(|r| RevisionRow {
                    id: r.id.hyphenated().to_string(),
                    title: r.title,
                    scenes: r.scenes,
                    created: r.created.format("%b %-d, %Y · %H:%M:%S").to_string(),
                })
                .collect(),
        },
        StatusCode::OK,
    )
}

pub async fn revisions_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let project = read_json_body(&headers, body, MAX_REVISION_BYTES)
        .await
        .ok_or(LibraryError::InvalidInput("Invalid JSON."))?;
    let obj = project
        .as_object()
        .ok_or(LibraryError::InvalidInput("Expected JSON object."))?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(LibraryError::InvalidInput("Unsupported version."));
    }
    let scenes_len = obj
        .get("scenes")
        .and_then(Value::as_array)
        .map(Vec::len)
        .filter(|n| (1..=60).contains(n))
        .ok_or(LibraryError::InvalidInput("Invalid scene count."))?;
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| (1..=250).contains(&s.trim().chars().count()))
        .ok_or(LibraryError::InvalidInput("Invalid title."))?
        .to_owned();
    let project_json =
        serde_json::to_string(&project).map_err(|_| LibraryError::InvalidInput("Invalid JSON."))?;

    let parent_id = match headers
        .get("x-parent-production")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(Uuid::parse_str(raw).map_err(|_| LibraryError::NotFound)?),
        None => None,
    };
    let uid = user.id;
    let rev_id = state
        .db
        .run(move |c| {
            let valid_parent = match parent_id {
                Some(pid) => Some(
                    db::get_owned_production(c, pid, uid)?
                        .ok_or(LibraryError::NotFound)?
                        .0
                        .id,
                ),
                None => None,
            };
            db::create_revision(c, uid, &title, valid_parent, &project_json, scenes_len)
        })
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "url": format!("/revision/{}/", rev_id.hyphenated()) })),
    )
        .into_response())
}

pub async fn revision_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let saved = state
        .db
        .run(move |c| db::get_owned_revision(c, pk, uid))
        .await?
        .ok_or(LibraryError::NotFound)?;
    let mut resp = (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        saved.project,
    )
        .into_response();
    if let Some(pid) = saved.production_id
        && let Ok(v) = HeaderValue::from_str(&pid.hyphenated().to_string())
    {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-parent-production"), v);
    }
    Ok(resp)
}

pub async fn source_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
    method: Method,
) -> Result<Response, LibraryError> {
    let (user, _) = require_user(&auth)?;
    let uid = user.id;
    let item = state
        .db
        .run(move |c| db::get_owned_attachment(c, pk, uid))
        .await?
        .filter(|a| a.path.ends_with(".brief.json"))
        .ok_or(LibraryError::NotFound)?;
    let (file, size) = open_verified_async(item.path, item.fingerprint).await?;
    Ok(stream_download_response(
        file,
        size,
        "project.brief.json",
        "application/json",
        false,
        method == Method::HEAD,
    ))
}

pub async fn script_get(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (cut, film, notes) = load_owned_cut_with_notes(&state, &auth, pk).await?;
    Ok(Json(script_project(&film, &cut, &notes)?).into_response())
}

pub async fn scenes_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(pk): AxumPath<Uuid>,
) -> Result<Response, LibraryError> {
    let (cut, film, notes) = load_owned_cut_with_notes(&state, &auth, pk).await?;
    if cut.chapters.is_empty() || cut.chapters.len() > 60 {
        return Ok(json_err(
            StatusCode::BAD_REQUEST,
            "This cut needs a timed script.",
        ));
    }
    let (timeout, runner) = (state.config.media_timeout, Arc::clone(&state.runner));
    match blocking(move || rebuild_scenes(&film, &cut, &notes, timeout, runner.as_ref())).await? {
        Ok(draft) => Ok(Json(draft).into_response()),
        Err(LibraryError::NotFound) => Err(LibraryError::NotFound),
        Err(_) => Ok(json_err(
            StatusCode::BAD_REQUEST,
            "Could not extract a complete recording and image for each chapter. Try drafting from the text.",
        )),
    }
}

pub async fn writer_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(stage): AxumPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, _) = require_staff(&auth).map_err(|_| LibraryError::NotFound)?;
    if !valid_stage(&stage) {
        return Err(LibraryError::NotFound);
    }
    let (data_dir, u_clone) = (state.config.data_dir.clone(), user.clone());
    if !blocking(move || !writer_name(&data_dir, &u_clone).is_empty()).await? {
        return Err(LibraryError::NotFound);
    }
    let bad_msg = if stage == "scene" {
        "Check your slide source and rewrite request."
    } else {
        "Check the audience, decision and up to 80 lines of evidence."
    };
    let Some(payload) = read_json_body(&headers, body, MAX_WRITER_BODY_BYTES).await else {
        return Ok(json_err(StatusCode::BAD_REQUEST, bad_msg));
    };
    let Ok(packet) = request_for(&stage, &payload) else {
        return Ok(json_err(StatusCode::BAD_REQUEST, bad_msg));
    };
    let Ok(permit) = state.writer_busy.clone().try_acquire_owned() else {
        return Err(LibraryError::Conflict(
            "A writing pass is already running. Try again when it finishes.",
        ));
    };
    let (data_dir, timeout, runner) = (
        state.config.data_dir.clone(),
        state.config.writer_timeout,
        Arc::clone(&state.runner),
    );
    match blocking(move || {
        let _permit = permit;
        run_writer(&data_dir, &packet, timeout, runner.as_ref())
    })
    .await?
    {
        Ok(val) => Ok(Json(val).into_response()),
        Err(_) => Err(LibraryError::BadGateway(
            "The writer did not return a usable result. Check the local tool and try again.",
        )),
    }
}

pub async fn narrate_post(
    State(state): State<Arc<AppState>>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, LibraryError> {
    let (user, _) = require_staff(&auth).map_err(|_| LibraryError::NotFound)?;
    let (data_dir, u_clone) = (state.config.data_dir.clone(), user.clone());
    let cfg = match blocking(move || narrator_status(&data_dir, &u_clone)).await? {
        NarratorStatus::Ready(cfg) => cfg,
        NarratorStatus::KokoroIncomplete { message, .. } => {
            return Err(LibraryError::Conflict(message));
        }
        NarratorStatus::Disabled => return Err(LibraryError::NotFound),
    };
    let bad_msg = "Choose a voice and supply up to 12,000 characters, at most 2,000 per scene.";
    let Some(data) = read_json_body(&headers, body, MAX_NARRATE_BODY_BYTES).await else {
        return Ok(json_err(StatusCode::BAD_REQUEST, bad_msg));
    };
    let validated = (|| -> Option<(Vec<String>, usize)> {
        let obj = data.as_object()?;
        let raw_lines = obj.get("lines")?.as_array()?;
        if !(1..=60).contains(&raw_lines.len()) {
            return None;
        }
        let mut lines = Vec::with_capacity(raw_lines.len());
        let mut total = 0usize;
        for item in raw_lines {
            plain(Some(item), 2000, false).ok()?;
            let s = item.as_str()?;
            total += s.chars().count();
            lines.push(s.to_owned());
        }
        if total > 12_000 {
            return None;
        }
        let speaker = match obj.get("speaker") {
            None => 0usize,
            Some(v) => usize::try_from(v.as_i64()?).ok()?,
        };
        (speaker < cfg.choices.len()).then_some((lines, speaker))
    })();
    let Some((lines, speaker)) = validated else {
        return Ok(json_err(StatusCode::BAD_REQUEST, bad_msg));
    };
    let Ok(permit) = state.narrator_busy.clone().try_acquire_owned() else {
        return Err(LibraryError::Conflict(
            "Another narration is running. Try again once it finishes.",
        ));
    };
    let (data_dir, timeout, runner) = (
        state.config.data_dir.clone(),
        state.config.narrator_timeout,
        Arc::clone(&state.runner),
    );
    match blocking(move || {
        let _permit = permit;
        run_narration(&data_dir, &cfg, speaker, &lines, timeout, runner.as_ref())
    })
    .await?
    {
        Ok(audio) => Ok(Json(json!({ "audio": audio })).into_response()),
        Err(_) => Err(LibraryError::BadGateway(
            "Voice generation failed. Check your local voice settings or try a shorter script.",
        )),
    }
}
