use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::config::open_private_new;
use crate::error::LibraryError;
use crate::media::same_fingerprint;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS "auth_user" (
    "id" integer NOT NULL PRIMARY KEY AUTOINCREMENT,
    "password" varchar(128) NOT NULL,
    "last_login" datetime NULL,
    "is_superuser" bool NOT NULL,
    "username" varchar(150) NOT NULL UNIQUE,
    "last_name" varchar(150) NOT NULL,
    "email" varchar(254) NOT NULL,
    "is_staff" bool NOT NULL,
    "is_active" bool NOT NULL,
    "date_joined" datetime NOT NULL,
    "first_name" varchar(150) NOT NULL
);
CREATE TABLE IF NOT EXISTS "django_session" (
    "session_key" varchar(40) NOT NULL PRIMARY KEY,
    "session_data" text NOT NULL,
    "expire_date" datetime NOT NULL
);
CREATE INDEX IF NOT EXISTS "django_session_expire_date_a5c62663" ON "django_session" ("expire_date");
CREATE TABLE IF NOT EXISTS "library_film" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "key" varchar(80) NOT NULL,
    "title" varchar(180) NOT NULL,
    "collection" varchar(90) NOT NULL,
    "date" date NOT NULL,
    "owner_id" bigint NOT NULL REFERENCES "auth_user" ("id") DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT "owner_import_key" UNIQUE ("owner_id", "key")
);
CREATE INDEX IF NOT EXISTS "library_film_owner_id_idx" ON "library_film" ("owner_id");
CREATE TABLE IF NOT EXISTS "library_cut" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "label" varchar(100) NOT NULL,
    "path" text NOT NULL,
    "fingerprint" varchar(160) NOT NULL,
    "digest" varchar(64) NOT NULL,
    "rank" smallint unsigned NOT NULL CHECK ("rank" >= 0),
    "seconds" real NOT NULL,
    "width" integer unsigned NOT NULL CHECK ("width" >= 0),
    "height" integer unsigned NOT NULL CHECK ("height" >= 0),
    "chapters" text NOT NULL CHECK ((JSON_VALID("chapters") OR "chapters" IS NULL)),
    "version" varchar(50) NOT NULL,
    "poster" blob NOT NULL,
    "film_id" char(32) NOT NULL REFERENCES "library_film" ("id") DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT "one_copy_per_film" UNIQUE ("film_id", "digest")
);
CREATE INDEX IF NOT EXISTS "library_cut_film_id_idx" ON "library_cut" ("film_id");
CREATE TABLE IF NOT EXISTS "library_attachment" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "label" varchar(100) NOT NULL,
    "path" text NOT NULL,
    "fingerprint" varchar(160) NOT NULL,
    "digest" varchar(64) NOT NULL,
    "rank" smallint unsigned NOT NULL CHECK ("rank" >= 0),
    "film_id" char(32) NOT NULL REFERENCES "library_film" ("id") DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT "one_document_per_film" UNIQUE ("film_id", "digest")
);
CREATE INDEX IF NOT EXISTS "library_attachment_film_id_idx" ON "library_attachment" ("film_id");
CREATE TABLE IF NOT EXISTS "library_note" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "at" real NOT NULL,
    "text" varchar(1500) NOT NULL,
    "done" bool NOT NULL,
    "created" datetime NOT NULL,
    "cut_id" char(32) NOT NULL REFERENCES "library_cut" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX IF NOT EXISTS "library_note_cut_id_idx" ON "library_note" ("cut_id");
CREATE TABLE IF NOT EXISTS "library_production" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "path" text NOT NULL,
    "fingerprint" varchar(160) NOT NULL,
    "project_hash" varchar(64) NOT NULL,
    "created" datetime NOT NULL,
    "cut_id" char(32) NOT NULL REFERENCES "library_cut" ("id") DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT "unique_production_source" UNIQUE ("cut_id", "project_hash")
);
CREATE INDEX IF NOT EXISTS "library_production_cut_id_idx" ON "library_production" ("cut_id");
CREATE TABLE IF NOT EXISTS "library_revision" (
    "id" char(32) NOT NULL PRIMARY KEY,
    "title" varchar(250) NOT NULL,
    "project" text NOT NULL CHECK ((JSON_VALID("project") OR "project" IS NULL)),
    "scenes" smallint unsigned NOT NULL CHECK ("scenes" >= 0),
    "created" datetime NOT NULL,
    "owner_id" bigint NOT NULL REFERENCES "auth_user" ("id") DEFERRABLE INITIALLY DEFERRED,
    "production_id" char(32) NULL REFERENCES "library_production" ("id") DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX IF NOT EXISTS "library_revision_owner_id_idx" ON "library_revision" ("owner_id");
CREATE INDEX IF NOT EXISTS "library_revision_production_id_idx" ON "library_revision" ("production_id");
CREATE TABLE IF NOT EXISTS "library_brandprofile" (
    "owner_id" bigint NOT NULL PRIMARY KEY REFERENCES "auth_user" ("id") DEFERRABLE INITIALLY DEFERRED,
    "style" text NOT NULL CHECK ((JSON_VALID("style") OR "style" IS NULL))
);
"#;

const USER_COLS: &str =
    "id, username, password, last_login, first_name, last_name, email, is_staff, is_active";
const CUT_COLS: &str =
    "id, label, path, fingerprint, seconds, width, height, chapters, version, poster";
const CUT_JOIN_COLS: &str = "c.id, c.label, c.path, c.fingerprint, c.seconds, c.width, c.height, c.chapters, c.version, c.poster";
const FILM_JOIN_COLS: &str = "f.id, f.key, f.title, f.collection, f.date";

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        if !path.exists() {
            let _ = open_private_new(path);
        }
        let mut conn = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(Duration::from_secs(15))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        add_production_column(&mut conn)?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub async fn run<F, T>(&self, f: F) -> Result<T, LibraryError>
    where
        F: FnOnce(&mut Connection) -> Result<T, LibraryError> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| LibraryError::TaskJoin)?;
            f(&mut guard)
        })
        .await
        .map_err(|_| LibraryError::TaskJoin)?
    }

    pub fn run_sync<F, T>(&self, f: F) -> Result<T, LibraryError>
    where
        F: FnOnce(&mut Connection) -> Result<T, LibraryError>,
    {
        let mut guard = self.conn.lock().map_err(|_| LibraryError::TaskJoin)?;
        f(&mut guard)
    }
}

/// Version 1.0 stored saved versions without the production they came from. The other
/// tables it lacks are whole, so the schema creates them.
fn add_production_column(conn: &mut Connection) -> Result<(), LibraryError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (exists, complete): (bool, bool) = tx.query_row(
        "SELECT COUNT(*) > 0, COALESCE(MAX(name = 'production_id'), 0)
         FROM pragma_table_info('library_revision')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if exists && !complete {
        tx.execute_batch(
            r#"ALTER TABLE "library_revision" ADD COLUMN "production_id" char(32) NULL
               REFERENCES "library_production" ("id") DEFERRABLE INITIALLY DEFERRED"#,
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn uuid_to_db(id: Uuid) -> String {
    id.simple().to_string()
}

pub fn uuid_from_db(raw: &str) -> Result<Uuid, LibraryError> {
    Uuid::parse_str(raw).map_err(|_| LibraryError::NotFound)
}

pub fn dt_to_db(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

pub fn dt_from_db(raw: &str) -> Result<DateTime<Utc>, LibraryError> {
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
        .map(|dt| dt.and_utc())
        .or_else(|_| {
            DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f%#z")
                .or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%#z"))
                .or_else(|_| DateTime::parse_from_rfc3339(raw))
                .map(|dt| dt.with_timezone(&Utc))
        })
        .map_err(|_| LibraryError::InvalidInput("Invalid timestamp."))
}

pub fn date_to_db(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn row_uuid(row: &Row<'_>, idx: usize) -> Result<Uuid, rusqlite::Error> {
    let raw: String = row.get(idx)?;
    Uuid::parse_str(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn row_dt(row: &Row<'_>, idx: usize) -> Result<DateTime<Utc>, rusqlite::Error> {
    let raw: String = row.get(idx)?;
    dt_from_db(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
    })
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub password: String,
    pub last_login: Option<DateTime<Utc>>,
    pub first_name: String,
    pub last_name: String,
    pub email: String,
    pub is_staff: bool,
    pub is_active: bool,
}

impl User {
    pub fn has_usable_password(&self) -> bool {
        !self.password.is_empty() && !self.password.starts_with('!')
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPayload {
    pub uid: i64,
    pub auth_hash: String,
    #[serde(default)]
    pub flash: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Film {
    pub id: Uuid,
    pub key: String,
    pub title: String,
    pub collection: String,
    pub date: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    #[serde(default)]
    pub text: String,
    pub time: String,
}

#[derive(Debug, Clone)]
pub struct Cut {
    pub id: Uuid,
    pub label: String,
    pub path: String,
    pub fingerprint: String,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub chapters: Vec<Chapter>,
    pub version: String,
    pub poster: Vec<u8>,
}

impl Cut {
    pub fn duration(&self) -> String {
        let total = self.seconds.round_ties_even().max(0.0) as i64;
        format!("{}:{:02}", total / 60, total % 60)
    }
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub id: Uuid,
    pub label: String,
    pub path: String,
    pub fingerprint: String,
}

impl Attachment {
    pub fn suffix(&self) -> String {
        Path::new(&self.path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_uppercase)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct Note {
    pub id: Uuid,
    pub at: f64,
    pub text: String,
    pub done: bool,
}

impl Note {
    pub fn stamp(&self) -> String {
        let secs = self.at.max(0.0) as i64;
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

#[derive(Debug, Clone)]
pub struct RevisionSummary {
    pub id: Uuid,
    pub title: String,
    pub scenes: u16,
    pub created: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Revision {
    pub production_id: Option<Uuid>,
    pub project: String,
}

#[derive(Debug, Clone)]
pub struct Production {
    pub id: Uuid,
    pub path: String,
    pub fingerprint: String,
    pub created: DateTime<Utc>,
}

fn map_user(r: &Row<'_>) -> Result<User, rusqlite::Error> {
    let last_login_raw: Option<String> = r.get(3)?;
    let last_login = match last_login_raw.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(dt_from_db(raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    Ok(User {
        id: r.get(0)?,
        username: r.get(1)?,
        password: r.get(2)?,
        last_login,
        first_name: r.get(4)?,
        last_name: r.get(5)?,
        email: r.get(6)?,
        is_staff: r.get::<_, i64>(7)? != 0,
        is_active: r.get::<_, i64>(8)? != 0,
    })
}

fn map_film_at(r: &Row<'_>, off: usize) -> Result<Film, rusqlite::Error> {
    let date_raw: String = r.get(off + 4)?;
    let date = NaiveDate::parse_from_str(&date_raw, "%Y-%m-%d").map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(off + 4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Film {
        id: row_uuid(r, off)?,
        key: r.get(off + 1)?,
        title: r.get(off + 2)?,
        collection: r.get(off + 3)?,
        date,
    })
}

fn map_cut_at(r: &Row<'_>, off: usize) -> Result<Cut, rusqlite::Error> {
    let chapters_raw: String = r.get(off + 7)?;
    let chapters: Vec<Chapter> = serde_json::from_str(&chapters_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(off + 7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Cut {
        id: row_uuid(r, off)?,
        label: r.get(off + 1)?,
        path: r.get(off + 2)?,
        fingerprint: r.get(off + 3)?,
        seconds: r.get(off + 4)?,
        width: r.get(off + 5)?,
        height: r.get(off + 6)?,
        chapters,
        version: r.get(off + 8)?,
        poster: r.get(off + 9)?,
    })
}

fn map_attachment(r: &Row<'_>) -> Result<Attachment, rusqlite::Error> {
    Ok(Attachment {
        id: row_uuid(r, 0)?,
        label: r.get(1)?,
        path: r.get(2)?,
        fingerprint: r.get(3)?,
    })
}

fn map_production_at(r: &Row<'_>, off: usize) -> Result<Production, rusqlite::Error> {
    Ok(Production {
        id: row_uuid(r, off)?,
        path: r.get(off + 1)?,
        fingerprint: r.get(off + 2)?,
        created: row_dt(r, off + 3)?,
    })
}

pub fn user_count(conn: &Connection) -> Result<i64, LibraryError> {
    Ok(conn.query_row("SELECT COUNT(*) FROM auth_user", [], |r| r.get(0))?)
}

pub fn create_user(
    conn: &Connection,
    username: &str,
    password: &str,
    is_staff: bool,
) -> Result<User, LibraryError> {
    conn.execute(
        "INSERT INTO auth_user (username, password, last_login, is_superuser, first_name, last_name, email, is_staff, is_active, date_joined)
         VALUES (?1, ?2, NULL, 0, '', '', '', ?3, 1, ?4)",
        params![username, password, i64::from(is_staff), dt_to_db(Utc::now())],
    )?;
    get_user_by_id(conn, conn.last_insert_rowid())?.ok_or(LibraryError::UserNotFound)
}

pub fn get_user_by_id(conn: &Connection, id: i64) -> Result<Option<User>, LibraryError> {
    let sql = format!("SELECT {USER_COLS} FROM auth_user WHERE id = ?1");
    Ok(conn.query_row(&sql, params![id], map_user).optional()?)
}

pub fn get_user_by_username(
    conn: &Connection,
    username: &str,
) -> Result<Option<User>, LibraryError> {
    let sql = format!("SELECT {USER_COLS} FROM auth_user WHERE username = ?1");
    Ok(conn
        .query_row(&sql, params![username], map_user)
        .optional()?)
}

pub fn username_exists_iexact(conn: &Connection, username: &str) -> Result<bool, LibraryError> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM auth_user WHERE LOWER(username) = LOWER(?1)",
        params![username],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub fn get_owner(conn: &Connection) -> Result<Option<User>, LibraryError> {
    let sql = format!("SELECT {USER_COLS} FROM auth_user WHERE is_staff = 1 LIMIT 1");
    Ok(conn.query_row(&sql, [], map_user).optional()?)
}

pub fn list_members(conn: &Connection) -> Result<Vec<User>, LibraryError> {
    let sql = format!("SELECT {USER_COLS} FROM auth_user WHERE is_staff = 0 ORDER BY username ASC");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt.query_map([], map_user)?.collect::<Result<_, _>>()?)
}

pub fn list_users(conn: &Connection) -> Result<Vec<User>, LibraryError> {
    let sql = format!("SELECT {USER_COLS} FROM auth_user ORDER BY username ASC");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt.query_map([], map_user)?.collect::<Result<_, _>>()?)
}

pub fn reset_user_password_and_sessions(
    conn: &mut Connection,
    uid: i64,
    new_unusable_pw: &str,
) -> Result<bool, LibraryError> {
    let tx = conn.transaction()?;
    let updated = tx.execute(
        "UPDATE auth_user SET password = ?1 WHERE id = ?2 AND is_active = 1",
        params![new_unusable_pw, uid],
    )? > 0;
    if updated {
        delete_sessions_for_user(&tx, uid)?;
        tx.commit()?;
    }
    Ok(updated)
}

pub fn update_user_last_login(
    conn: &Connection,
    uid: i64,
    when: DateTime<Utc>,
) -> Result<(), LibraryError> {
    conn.execute(
        "UPDATE auth_user SET last_login = ?1 WHERE id = ?2",
        params![dt_to_db(when), uid],
    )?;
    Ok(())
}

pub fn set_user_password(conn: &Connection, uid: i64, encoded: &str) -> Result<(), LibraryError> {
    conn.execute(
        "UPDATE auth_user SET password = ?1 WHERE id = ?2",
        params![encoded, uid],
    )?;
    Ok(())
}

pub fn activate_user_password_cas(
    conn: &Connection,
    uid: i64,
    prev: &str,
    next: &str,
) -> Result<bool, LibraryError> {
    Ok(conn.execute(
        "UPDATE auth_user SET password = ?1 WHERE id = ?2 AND password = ?3 AND is_active = 1",
        params![next, uid, prev],
    )? > 0)
}

pub fn update_member_active(
    conn: &Connection,
    uid: i64,
    is_active: bool,
    new_pw: Option<&str>,
) -> Result<(), LibraryError> {
    conn.execute(
        "UPDATE auth_user SET is_active = ?1, password = COALESCE(?2, password) WHERE id = ?3 AND is_staff = 0",
        params![i64::from(is_active), new_pw, uid],
    )?;
    Ok(())
}

pub fn insert_session(
    conn: &Connection,
    session_hash: &str,
    payload: &SessionPayload,
    expire_date: DateTime<Utc>,
) -> Result<(), LibraryError> {
    let data = serde_json::to_string(payload).map_err(|_| LibraryError::InvalidInput("session"))?;
    conn.execute(
        "INSERT OR REPLACE INTO django_session (session_key, session_data, expire_date) VALUES (?1, ?2, ?3)",
        params![session_hash, data, dt_to_db(expire_date)],
    )?;
    Ok(())
}

pub fn load_session(
    conn: &Connection,
    session_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<SessionPayload>, LibraryError> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT session_data, expire_date FROM django_session WHERE session_key = ?1",
            params![session_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((data, exp)) = row else {
        return Ok(None);
    };
    if !dt_from_db(&exp).is_ok_and(|dt| dt > now) {
        let _ = delete_session(conn, session_hash);
        return Ok(None);
    }
    Ok(serde_json::from_str(&data).ok())
}

pub fn delete_session(conn: &Connection, session_hash: &str) -> Result<(), LibraryError> {
    conn.execute(
        "DELETE FROM django_session WHERE session_key = ?1",
        params![session_hash],
    )?;
    Ok(())
}

pub fn delete_sessions_for_user(conn: &Connection, uid: i64) -> Result<(), LibraryError> {
    let mut stmt = conn.prepare("SELECT session_key, session_data FROM django_session")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (key, data) in rows {
        if serde_json::from_str::<SessionPayload>(&data).is_ok_and(|p| p.uid == uid) {
            delete_session(conn, &key)?;
        }
    }
    Ok(())
}

pub fn mutate_flash<F, T>(
    conn: &Connection,
    session_hash: &str,
    now: DateTime<Utc>,
    f: F,
) -> Result<Option<T>, LibraryError>
where
    F: FnOnce(&mut Vec<String>) -> T,
{
    let Some(mut payload) = load_session(conn, session_hash, now)? else {
        return Ok(None);
    };
    let out = f(&mut payload.flash);
    let data =
        serde_json::to_string(&payload).map_err(|_| LibraryError::InvalidInput("session"))?;
    conn.execute(
        "UPDATE django_session SET session_data = ?1 WHERE session_key = ?2",
        params![data, session_hash],
    )?;
    Ok(Some(out))
}

pub fn list_films_with_cuts(
    conn: &Connection,
    owner_id: i64,
) -> Result<Vec<(Film, Vec<Cut>)>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, key, title, collection, date FROM library_film
         WHERE owner_id = ?1 ORDER BY date DESC, title ASC",
    )?;
    let films: Vec<Film> = stmt
        .query_map(params![owner_id], |r| map_film_at(r, 0))?
        .collect::<Result<_, _>>()?;
    films
        .into_iter()
        .map(|f| Ok((f.clone(), list_cuts_for_film(conn, f.id)?)))
        .collect()
}

pub fn get_owned_film(
    conn: &Connection,
    film_id: Uuid,
    owner_id: i64,
) -> Result<Option<Film>, LibraryError> {
    Ok(conn
        .query_row(
            "SELECT id, key, title, collection, date FROM library_film WHERE id = ?1 AND owner_id = ?2",
            params![uuid_to_db(film_id), owner_id],
            |r| map_film_at(r, 0),
        )
        .optional()?)
}

pub fn list_cuts_for_film(conn: &Connection, film_id: Uuid) -> Result<Vec<Cut>, LibraryError> {
    let sql = format!(
        "SELECT {CUT_COLS} FROM library_cut WHERE film_id = ?1 ORDER BY rank ASC, label ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt
        .query_map(params![uuid_to_db(film_id)], |r| map_cut_at(r, 0))?
        .collect::<Result<_, _>>()?)
}

pub fn get_owned_cut(
    conn: &Connection,
    cut_id: Uuid,
    owner_id: i64,
) -> Result<Option<(Cut, Film)>, LibraryError> {
    let sql = format!(
        "SELECT {CUT_JOIN_COLS}, {FILM_JOIN_COLS} FROM library_cut c
         JOIN library_film f ON f.id = c.film_id
         WHERE c.id = ?1 AND f.owner_id = ?2"
    );
    Ok(conn
        .query_row(&sql, params![uuid_to_db(cut_id), owner_id], |r| {
            Ok((map_cut_at(r, 0)?, map_film_at(r, 10)?))
        })
        .optional()?)
}

pub fn find_existing_cut(
    conn: &Connection,
    owner_id: i64,
    film_id: Option<Uuid>,
    digest: &str,
) -> Result<Option<Cut>, LibraryError> {
    let sql = format!(
        "SELECT {CUT_JOIN_COLS} FROM library_cut c JOIN library_film f ON f.id = c.film_id
         WHERE f.owner_id = ?1 AND (?2 IS NULL OR c.film_id = ?2) AND c.digest = ?3 LIMIT 1"
    );
    Ok(conn
        .query_row(
            &sql,
            params![owner_id, film_id.map(uuid_to_db), digest],
            |r| map_cut_at(r, 0),
        )
        .optional()?)
}

pub fn find_previous_poster(
    conn: &Connection,
    owner_id: i64,
    key: &str,
    digest: &str,
    fingerprint: &str,
) -> Result<Option<Vec<u8>>, LibraryError> {
    // An account has a film key once, and a film has a digest once.
    let known: Option<(Vec<u8>, String)> = conn
        .query_row(
            "SELECT c.poster, c.fingerprint FROM library_cut c JOIN library_film f ON f.id = c.film_id
             WHERE f.owner_id = ?1 AND f.key = ?2 AND c.digest = ?3",
            params![owner_id, key, digest],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(known
        .filter(|(poster, stored)| !poster.is_empty() && same_fingerprint(stored, fingerprint))
        .map(|(poster, _)| poster))
}

pub fn list_attachments_for_film(
    conn: &Connection,
    film_id: Uuid,
) -> Result<Vec<Attachment>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, label, path, fingerprint FROM library_attachment
         WHERE film_id = ?1 ORDER BY rank ASC, label ASC",
    )?;
    Ok(stmt
        .query_map(params![uuid_to_db(film_id)], map_attachment)?
        .collect::<Result<_, _>>()?)
}

pub fn get_owned_attachment(
    conn: &Connection,
    attachment_id: Uuid,
    owner_id: i64,
) -> Result<Option<Attachment>, LibraryError> {
    Ok(conn
        .query_row(
            "SELECT a.id, a.label, a.path, a.fingerprint
             FROM library_attachment a JOIN library_film f ON f.id = a.film_id
             WHERE a.id = ?1 AND f.owner_id = ?2",
            params![uuid_to_db(attachment_id), owner_id],
            map_attachment,
        )
        .optional()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedKind {
    Cut,
    File,
    Production,
}

/// A file on disk that the library points to, with what it knows about the content.
#[derive(Debug, Clone)]
pub struct RecordedFile {
    pub film_id: String,
    pub film: String,
    pub kind: RecordedKind,
    pub id: String,
    /// The label, or for a production the day it was saved.
    pub label: String,
    pub path: String,
    pub fingerprint: String,
    /// The SHA-256 of a cut or file, or of the project in a production.
    pub digest: String,
    /// The SHA-256 of the movie in a production.
    pub movie_digest: String,
}

/// Every recorded file of all accounts, in the order of the library page.
pub fn list_recorded_files(conn: &Connection) -> Result<Vec<RecordedFile>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT f.id, f.title, r.kind, r.id, r.label, r.path, r.fingerprint, r.digest, r.movie
         FROM library_film f JOIN (
             SELECT film_id, 0 AS kind, rank, id, label, path, fingerprint, digest, '' AS movie
             FROM library_cut
             UNION ALL
             SELECT film_id, 1, rank, id, label, path, fingerprint, digest, ''
             FROM library_attachment
             UNION ALL
             SELECT c.film_id, 2, 0, p.id, substr(p.created, 1, 10), p.path, p.fingerprint,
                    p.project_hash, c.digest
             FROM library_production p JOIN library_cut c ON c.id = p.cut_id
         ) r ON r.film_id = f.id
         ORDER BY f.date DESC, f.title, f.id, r.kind, r.rank, r.label",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RecordedFile {
            film_id: r.get(0)?,
            film: r.get(1)?,
            kind: match r.get::<_, i64>(2)? {
                0 => RecordedKind::Cut,
                1 => RecordedKind::File,
                _ => RecordedKind::Production,
            },
            id: r.get(3)?,
            label: r.get(4)?,
            path: r.get(5)?,
            fingerprint: r.get(6)?,
            digest: r.get(7)?,
            movie_digest: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Saves a new path and fingerprint for each file, or none of them if one of the
/// records is no longer the one that was read.
pub fn save_new_places(
    conn: &mut Connection,
    found: &[(&RecordedFile, (String, String))],
) -> Result<(), LibraryError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (file, (path, fingerprint)) in found {
        let table = match file.kind {
            RecordedKind::Cut => "library_cut",
            RecordedKind::File => "library_attachment",
            RecordedKind::Production => "library_production",
        };
        let saved = tx.execute(
            &format!(
                "UPDATE {table} SET path = ?1, fingerprint = ?2
                 WHERE id = ?3 AND path = ?4 AND fingerprint = ?5"
            ),
            params![path, fingerprint, file.id, file.path, file.fingerprint],
        )?;
        if saved != 1 {
            return Err(LibraryError::Conflict(
                "The library changed during the search, so nothing was saved. Run this again.",
            ));
        }
    }
    Ok(tx.commit()?)
}

pub fn list_notes_for_cut(conn: &Connection, cut_id: Uuid) -> Result<Vec<Note>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, at, text, done FROM library_note
         WHERE cut_id = ?1 ORDER BY at ASC, created ASC",
    )?;
    let rows = stmt.query_map(params![uuid_to_db(cut_id)], |r| {
        Ok(Note {
            id: row_uuid(r, 0)?,
            at: r.get(1)?,
            text: r.get(2)?,
            done: r.get::<_, i64>(3)? != 0,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn create_note(
    conn: &Connection,
    cut_id: Uuid,
    at: f64,
    text: &str,
) -> Result<Uuid, LibraryError> {
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO library_note (id, cut_id, at, text, done, created) VALUES (?1, ?2, ?3, ?4, 0, ?5)",
        params![uuid_to_db(id), uuid_to_db(cut_id), at, text, dt_to_db(Utc::now())],
    )?;
    Ok(id)
}

pub fn set_note_done(
    conn: &Connection,
    cut_id: Uuid,
    note_id: Uuid,
    done: bool,
) -> Result<bool, LibraryError> {
    Ok(conn.execute(
        "UPDATE library_note SET done = ?1 WHERE id = ?2 AND cut_id = ?3",
        params![i64::from(done), uuid_to_db(note_id), uuid_to_db(cut_id)],
    )? > 0)
}

pub fn list_revisions_for_user(
    conn: &Connection,
    owner_id: i64,
) -> Result<Vec<RevisionSummary>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, title, scenes, created FROM library_revision WHERE owner_id = ?1 ORDER BY created DESC",
    )?;
    let rows = stmt.query_map(params![owner_id], |r| {
        Ok(RevisionSummary {
            id: row_uuid(r, 0)?,
            title: r.get(1)?,
            scenes: r.get::<_, i64>(2)?.clamp(0, i64::from(u16::MAX)) as u16,
            created: row_dt(r, 3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn create_revision(
    conn: &Connection,
    owner_id: i64,
    title: &str,
    production_id: Option<Uuid>,
    project_json: &str,
    scenes: usize,
) -> Result<Uuid, LibraryError> {
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO library_revision (id, owner_id, title, production_id, project, scenes, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            uuid_to_db(id),
            owner_id,
            title,
            production_id.map(uuid_to_db),
            project_json,
            scenes as i64,
            dt_to_db(Utc::now()),
        ],
    )?;
    Ok(id)
}

pub fn get_owned_revision(
    conn: &Connection,
    revision_id: Uuid,
    owner_id: i64,
) -> Result<Option<Revision>, LibraryError> {
    Ok(conn
        .query_row(
            "SELECT production_id, project FROM library_revision WHERE id = ?1 AND owner_id = ?2",
            params![uuid_to_db(revision_id), owner_id],
            |r| {
                let prod_raw: Option<String> = r.get(0)?;
                Ok(Revision {
                    production_id: prod_raw.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
                    project: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn list_productions_for_cut(
    conn: &Connection,
    cut_id: Uuid,
) -> Result<Vec<Production>, LibraryError> {
    let mut stmt = conn.prepare(
        "SELECT id, path, fingerprint, created FROM library_production
         WHERE cut_id = ?1 ORDER BY created DESC",
    )?;
    Ok(stmt
        .query_map(params![uuid_to_db(cut_id)], |r| map_production_at(r, 0))?
        .collect::<Result<_, _>>()?)
}

pub fn get_owned_production(
    conn: &Connection,
    production_id: Uuid,
    owner_id: i64,
) -> Result<Option<(Production, Cut, Film)>, LibraryError> {
    let sql = format!(
        "SELECT p.id, p.path, p.fingerprint, p.created,
                {CUT_JOIN_COLS}, {FILM_JOIN_COLS}
         FROM library_production p
         JOIN library_cut c ON c.id = p.cut_id
         JOIN library_film f ON f.id = c.film_id
         WHERE p.id = ?1 AND f.owner_id = ?2"
    );
    Ok(conn
        .query_row(&sql, params![uuid_to_db(production_id), owner_id], |r| {
            Ok((
                map_production_at(r, 0)?,
                map_cut_at(r, 4)?,
                map_film_at(r, 14)?,
            ))
        })
        .optional()?)
}

pub fn get_brand_style(conn: &Connection, owner_id: i64) -> Result<Option<Value>, LibraryError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT style FROM library_brandprofile WHERE owner_id = ?1",
            params![owner_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

pub fn set_brand_style(
    conn: &Connection,
    owner_id: i64,
    style: &Value,
) -> Result<(), LibraryError> {
    let json = serde_json::to_string(style).map_err(|_| LibraryError::InvalidStyle("Bad JSON"))?;
    conn.execute(
        "INSERT INTO library_brandprofile (owner_id, style) VALUES (?1, ?2)
         ON CONFLICT(owner_id) DO UPDATE SET style = excluded.style",
        params![owner_id, json],
    )?;
    Ok(())
}

pub fn delete_brand_style(conn: &Connection, owner_id: i64) -> Result<(), LibraryError> {
    conn.execute(
        "DELETE FROM library_brandprofile WHERE owner_id = ?1",
        params![owner_id],
    )?;
    Ok(())
}

pub struct NewCutRow<'a> {
    pub path: &'a str,
    pub fingerprint: &'a str,
    pub digest: &'a str,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub chapters_json: &'a str,
    pub poster: &'a [u8],
}

pub fn save_uploaded_cut(
    conn: &mut Connection,
    uid: i64,
    film_id: Option<Uuid>,
    title: &str,
    collection: &str,
    custom_label: &str,
    cut: &NewCutRow<'_>,
) -> Result<(Uuid, bool), LibraryError> {
    let tx = conn.transaction()?;
    if let Some(existing) = find_existing_cut(&tx, uid, film_id, cut.digest)? {
        return Ok((existing.id, false));
    }
    let today = date_to_db(Local::now().date_naive());
    let target_film = match film_id {
        Some(fid) => fid,
        None => {
            let fid = Uuid::new_v4();
            tx.execute(
                "INSERT INTO library_film (id, owner_id, key, title, collection, date) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![uuid_to_db(fid), uid, Uuid::new_v4().simple().to_string(), title, collection, &today],
            )?;
            fid
        }
    };
    let rank: i64 = tx.query_row(
        "SELECT COUNT(*) FROM library_cut WHERE film_id = ?1",
        params![uuid_to_db(target_film)],
        |r| r.get(0),
    )?;
    let label = if !custom_label.is_empty() {
        custom_label.to_owned()
    } else if rank > 0 {
        format!("Cut {}", rank + 1)
    } else {
        "Main".to_owned()
    };
    let cid = Uuid::new_v4();
    tx.execute(
        "INSERT INTO library_cut (id, film_id, label, path, fingerprint, digest, rank, seconds, width, height, chapters, version, poster)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, '', ?12)",
        params![
            uuid_to_db(cid),
            uuid_to_db(target_film),
            &label,
            cut.path,
            cut.fingerprint,
            cut.digest,
            rank,
            cut.seconds,
            cut.width,
            cut.height,
            cut.chapters_json,
            cut.poster,
        ],
    )?;
    tx.commit()?;
    Ok((cid, true))
}

#[allow(clippy::too_many_arguments)]
pub fn save_production_bundle(
    conn: &mut Connection,
    uid: i64,
    parent_film_id: Option<Uuid>,
    title: &str,
    source_hash: &str,
    archive_path: &str,
    archive_stamp: &str,
    cut: &NewCutRow<'_>,
) -> Result<(Uuid, Uuid, bool, bool), LibraryError> {
    let today = date_to_db(Local::now().date_naive());
    let tx = conn.transaction()?;
    let film_id = match parent_film_id {
        Some(fid) => {
            let ok: Option<String> = tx
                .query_row(
                    "SELECT id FROM library_film WHERE id = ?1 AND owner_id = ?2",
                    params![uuid_to_db(fid), uid],
                    |r| r.get(0),
                )
                .optional()?;
            ok.ok_or(LibraryError::NotFound)?;
            fid
        }
        None => {
            let key = format!("studio-{source_hash}");
            match tx
                .query_row(
                    "SELECT id FROM library_film WHERE owner_id = ?1 AND key = ?2",
                    params![uid, &key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                Some(raw) => uuid_from_db(&raw)?,
                None => {
                    let fid = Uuid::new_v4();
                    tx.execute(
                        "INSERT INTO library_film (id, owner_id, key, title, collection, date) VALUES (?1, ?2, ?3, ?4, 'Studio', ?5)",
                        params![uuid_to_db(fid), uid, &key, title, &today],
                    )?;
                    fid
                }
            }
        }
    };
    let film_db = uuid_to_db(film_id);
    let (cut_id, cut_created) = match tx
        .query_row(
            "SELECT id FROM library_cut WHERE film_id = ?1 AND digest = ?2",
            params![&film_db, cut.digest],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        Some(raw) => (uuid_from_db(&raw)?, false),
        None => {
            let rank: i64 = tx.query_row(
                "SELECT COUNT(*) FROM library_cut WHERE film_id = ?1",
                params![&film_db],
                |r| r.get(0),
            )?;
            let cid = Uuid::new_v4();
            tx.execute(
                "INSERT INTO library_cut (id, film_id, label, path, fingerprint, digest, rank, seconds, width, height, chapters, version, poster)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, '', ?12)",
                params![
                    uuid_to_db(cid),
                    &film_db,
                    format!("Cut {}", rank + 1),
                    cut.path,
                    cut.fingerprint,
                    cut.digest,
                    rank,
                    cut.seconds,
                    cut.width,
                    cut.height,
                    cut.chapters_json,
                    cut.poster,
                ],
            )?;
            tx.execute(
                "UPDATE library_film SET date = ?1 WHERE id = ?2",
                params![&today, &film_db],
            )?;
            (cid, true)
        }
    };
    let cut_db = uuid_to_db(cut_id);
    let (prod_id, prod_created) = match tx
        .query_row(
            "SELECT id FROM library_production WHERE cut_id = ?1 AND project_hash = ?2",
            params![&cut_db, source_hash],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        Some(raw) => (uuid_from_db(&raw)?, false),
        None => {
            let pid = Uuid::new_v4();
            tx.execute(
                "INSERT INTO library_production (id, cut_id, path, fingerprint, project_hash, created)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![uuid_to_db(pid), &cut_db, archive_path, archive_stamp, source_hash, dt_to_db(Utc::now())],
            )?;
            (pid, true)
        }
    };
    tx.commit()?;
    Ok((cut_id, prod_id, prod_created, cut_created))
}
