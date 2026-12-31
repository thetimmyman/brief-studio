use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, EXPIRES, HOST, LOCATION, ORIGIN,
    REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::Utc;
use uuid::Uuid;

use crate::AppState;
use crate::auth::{encode_next_param, password_auth_hash};
use crate::config::sha256_hex;
use crate::db::{self, User};

pub const DEFAULT_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; media-src 'self' data: blob:; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
pub const ORIGIN_REJECT_MESSAGE: &str =
    "This request was blocked because it did not come from this Brief Studio address.";

/// Single source of truth for who may call every route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Public,
    AnonymousOnly,
    SignedIn,
    OwnerOnly,
    OwnerTool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    Literal(&'static str),
    Uuid,
    Int,
    Str,
}

#[derive(Debug, Clone, Copy)]
pub struct RoutePolicy {
    pub name: &'static str,
    pub segments: &'static [Segment],
    pub trailing_slash: bool,
    pub access: Access,
    pub methods: &'static [Method],
}

const fn p(
    name: &'static str,
    segments: &'static [Segment],
    trailing_slash: bool,
    access: Access,
    methods: &'static [Method],
) -> RoutePolicy {
    RoutePolicy {
        name,
        segments,
        trailing_slash,
        access,
        methods,
    }
}

const SAFE: &[Method] = &[Method::GET, Method::HEAD];
const FORM: &[Method] = &[Method::GET, Method::HEAD, Method::POST];
const POST: &[Method] = &[Method::POST];

use Access::{AnonymousOnly, OwnerOnly, OwnerTool, Public, SignedIn};
use Segment::{Int, Literal as Lit, Str, Uuid as Uid};

/// Exhaustive access matrix for every URL in the application.
pub const ROUTE_POLICIES: &[RoutePolicy] = &[
    p("favicon", &[Lit("favicon.ico")], false, Public, SAFE),
    p("asset", &[Lit("assets"), Str], false, Public, SAFE),
    p("login", &[Lit("login")], true, Public, FORM),
    p("logout", &[Lit("logout")], true, Public, POST),
    p(
        "activate",
        &[Lit("activate"), Int],
        true,
        AnonymousOnly,
        FORM,
    ),
    p("home", &[], true, SignedIn, SAFE),
    p("watch", &[Lit("watch"), Uid], true, SignedIn, FORM),
    p("movie", &[Lit("movie"), Uid], true, SignedIn, SAFE),
    p("poster", &[Lit("poster"), Uid], true, SignedIn, SAFE),
    p("file", &[Lit("file"), Uid], true, SignedIn, SAFE),
    p("summary", &[Lit("notes"), Uid], true, SignedIn, SAFE),
    p("add", &[Lit("add")], true, SignedIn, FORM),
    p("add-cut", &[Lit("add"), Uid], true, SignedIn, FORM),
    p("editor", &[Lit("studio")], true, SignedIn, SAFE),
    p("brand", &[Lit("brand")], true, SignedIn, FORM),
    p("revisions", &[Lit("revisions")], true, SignedIn, FORM),
    p("revision", &[Lit("revision"), Uid], true, SignedIn, SAFE),
    p("script", &[Lit("script"), Uid], true, SignedIn, SAFE),
    p("source", &[Lit("source"), Uid], true, SignedIn, SAFE),
    p("scenes", &[Lit("scenes"), Uid], true, SignedIn, POST),
    p("produce", &[Lit("produce")], true, SignedIn, POST),
    p("assemble", &[Lit("assemble"), Uid], true, SignedIn, SAFE),
    p("deliver", &[Lit("deliver"), Uid, Str], true, SignedIn, SAFE),
    p("password", &[Lit("password")], true, SignedIn, FORM),
    p("accounts", &[Lit("accounts")], true, OwnerOnly, FORM),
    p(
        "member",
        &[Lit("accounts"), Int, Str],
        true,
        OwnerOnly,
        POST,
    ),
    p("writer", &[Lit("writer"), Str], true, OwnerTool, POST),
    p("narrate", &[Lit("narrate")], true, OwnerTool, POST),
];

pub fn match_policy(path: &str) -> Option<&'static RoutePolicy> {
    if path == "/" {
        return ROUTE_POLICIES.iter().find(|r| r.segments.is_empty());
    }
    let trailing = path.ends_with('/');
    let trimmed = path.strip_prefix('/')?;
    let trimmed = if trailing {
        trimmed.strip_suffix('/').unwrap_or(trimmed)
    } else {
        trimmed
    };
    let parts: Vec<&str> = trimmed.split('/').collect();
    ROUTE_POLICIES.iter().find(|r| {
        !r.segments.is_empty()
            && r.trailing_slash == trailing
            && r.segments.len() == parts.len()
            && r.segments.iter().zip(&parts).all(|(seg, &part)| match seg {
                Lit(lit) => part == *lit,
                Uid => Uuid::parse_str(part).is_ok(),
                Int => {
                    !part.is_empty()
                        && part.bytes().all(|b| b.is_ascii_digit())
                        && part.parse::<i64>().is_ok()
                }
                Str => !part.is_empty(),
            })
    })
}

#[derive(Debug, Clone, Default)]
pub struct AuthContext {
    pub user: Option<User>,
    pub session_hash: Option<String>,
}

pub async fn security_and_access_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    apply_security_headers(
        run_pipeline(&state, req, next).await,
        &state.config.instance_id,
    )
}

fn valid_host(host: &str) -> bool {
    match host.split_once(':') {
        Some((h, port)) => {
            h == "127.0.0.1"
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok()
        }
        None => host == "127.0.0.1",
    }
}

async fn run_pipeline(state: &Arc<AppState>, mut req: Request, next: Next) -> Response {
    let mut hosts = req.headers().get_all(HOST).iter();
    if let Some(first_host) = hosts.next()
        && (hosts.next().is_some() || first_host.to_str().ok().is_none_or(|h| !valid_host(h)))
    {
        return (StatusCode::BAD_REQUEST, "Invalid Host header.").into_response();
    }

    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        let mut origins = req.headers().get_all(ORIGIN).iter();
        let origin_ok = match (origins.next(), origins.next()) {
            (Some(v), None) => v
                .to_str()
                .ok()
                .is_some_and(|o| o != "null" && o == state.config.site_origin),
            _ => false,
        };
        if !origin_ok {
            return (
                StatusCode::FORBIDDEN,
                [(CONTENT_TYPE, "text/plain; charset=utf-8")],
                ORIGIN_REJECT_MESSAGE,
            )
                .into_response();
        }
    }

    let path = req.uri().path().to_owned();
    let Some(policy) = match_policy(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let auth = load_auth_context(state, req.headers()).await;
    let path_and_query = req
        .uri()
        .path_and_query()
        .map_or_else(|| path.clone(), |pq| pq.as_str().to_owned());

    match policy.access {
        Public => {}
        AnonymousOnly if auth.user.is_some() => return redirect_response("/"),
        AnonymousOnly => {}
        SignedIn | OwnerOnly | OwnerTool if auth.user.is_none() => {
            return redirect_response(&format!(
                "/login/?next={}",
                encode_next_param(&path_and_query)
            ));
        }
        SignedIn | OwnerOnly | OwnerTool => {}
    }

    if !policy.methods.contains(&method) {
        let allow = policy
            .methods
            .iter()
            .map(Method::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let mut resp = StatusCode::METHOD_NOT_ALLOWED.into_response();
        if let Ok(val) = HeaderValue::from_str(&allow) {
            resp.headers_mut().insert(ALLOW, val);
        }
        return resp;
    }

    if let Some(ref user) = auth.user
        && !user.is_staff
    {
        if policy.access == OwnerOnly {
            return StatusCode::FORBIDDEN.into_response();
        }
        if policy.access == OwnerTool {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    req.extensions_mut().insert(auth);
    next.run(req).await
}

async fn load_auth_context(state: &Arc<AppState>, headers: &axum::http::HeaderMap) -> AuthContext {
    let jar = CookieJar::from_headers(headers);
    let Some(raw) = jar
        .get(&state.config.session_cookie_name())
        .map(|c| c.value().to_owned())
        .filter(|v| !v.is_empty() && v.len() <= 256)
    else {
        return AuthContext::default();
    };
    let hash = sha256_hex(raw.as_bytes());
    let hash_db = hash.clone();
    let now = Utc::now();
    let Ok(Some(user)) = state
        .db
        .run(move |conn| {
            let Some(payload) = db::load_session(conn, &hash_db, now)? else {
                return Ok(None);
            };
            let Some(user) = db::get_user_by_id(conn, payload.uid)? else {
                return Ok(None);
            };
            if !user.is_active || password_auth_hash(&user.password) != payload.auth_hash {
                return Ok(None);
            }
            Ok(Some(user))
        })
        .await
    else {
        return AuthContext::default();
    };
    AuthContext {
        user: Some(user),
        session_hash: Some(hash),
    }
}

pub fn redirect_response(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(LOCATION, val);
    }
    resp
}

fn apply_security_headers(mut resp: Response, instance_id: &str) -> Response {
    let h = resp.headers_mut();
    h.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("max-age=0, no-cache, no-store, must-revalidate, private"),
    );
    h.insert(
        EXPIRES,
        HeaderValue::from_static("Thu, 01 Jan 1970 00:00:00 GMT"),
    );
    if let Ok(v) = HeaderValue::from_str(instance_id) {
        h.insert(HeaderName::from_static("x-brief-studio"), v);
    }
    h.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if !h.contains_key(CONTENT_SECURITY_POLICY) {
        h.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(DEFAULT_CSP),
        );
    }
    resp
}
