use std::fs;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use clap::{Args, Subcommand};
use studio::runner::{STOP_POLL, stop_requested};

use crate::AppState;
use crate::auth::{activation_page, make_unusable_password, setup_file_path};
use crate::brand::set_brand_cli;
use crate::config::{Config, DEFAULT_PORT, InstanceLock, percent_encode, write_private_atomic};
use crate::db::{self, Database, User};
use crate::error::LibraryError;
use crate::media::{ManifestFilm, PgProcessRunner, ProcessRunner, index_film};
use crate::moved::find_moved_cli;
use crate::stop::watch_for_stop;
use crate::writing::{NarratorStatus, narrator_status_for_dir};

/// How long open requests may take to end after a request to stop.
const OPEN_REQUEST_LIMIT: Duration = Duration::from_secs(5);
/// How long background work may then take to remove its temporary files.
const CLEANUP_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Args)]
pub struct LibraryArgs {
    #[command(subcommand)]
    pub command: LibraryCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum LibraryCommand {
    /// Start the private library website on 127.0.0.1.
    #[command(alias = "start")]
    Serve {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        #[arg(long)]
        no_browser: bool,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Open the running local library or refresh the first-time owner setup file.
    Open {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        #[arg(long)]
        no_browser: bool,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Initialize the library database and create the default owner account if empty.
    Init {
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Index a private JSON list of films without copying the original videos.
    #[command(visible_aliases = ["import-library", "import_library"])]
    Import {
        manifest: PathBuf,
        #[arg(long)]
        user: String,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Find films and files that you moved to another folder after adding them.
    ///
    /// Only a file with the same content counts. This also works while the library is open.
    FindMoved {
        /// Where to look, with all folders inside except hidden ones.
        #[arg(required = true, value_name = "FOLDER")]
        folders: Vec<PathBuf>,
        /// Show what would be found and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Preload a local style for one account without changing saved projects.
    #[command(visible_alias = "set_brand")]
    SetBrand {
        file: PathBuf,
        #[arg(long)]
        user: String,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
    /// Reset an account password by writing a private one-time setup file.
    Password {
        #[arg(long)]
        user: String,
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        #[arg(long)]
        no_browser: bool,
        #[arg(long)]
        yes: bool,
        /// Your Brief Studio folder, if you run this somewhere else.
        #[arg(long, value_name = "FOLDER")]
        root: Option<PathBuf>,
    },
}

pub fn run_library(args: &LibraryArgs) -> Result<(), LibraryError> {
    match &args.command {
        LibraryCommand::Init { root } => {
            let config = load_config(root.clone(), DEFAULT_PORT)?;
            let db = Database::open(&config.db_path())?;
            ensure_initial_owner(&db)?;
            println!("Saved {}", config.db_path().display());
            Ok(())
        }
        LibraryCommand::Import {
            manifest,
            user,
            root,
        } => {
            let config = load_config(root.clone(), DEFAULT_PORT)?;
            let db = Database::open(&config.db_path())?;
            import_manifest_cli(&db, manifest, user, config.media_timeout, &PgProcessRunner)
        }
        LibraryCommand::FindMoved {
            folders,
            dry_run,
            root,
        } => {
            let config = load_config(root.clone(), DEFAULT_PORT)?;
            let db = Database::open(&config.db_path())?;
            find_moved_cli(&db, folders, *dry_run, &mut io::stdout())
        }
        LibraryCommand::SetBrand { file, user, root } => {
            let config = load_config(root.clone(), DEFAULT_PORT)?;
            let db = Database::open(&config.db_path())?;
            set_brand_cli(&db, file, user)
        }
        LibraryCommand::Password {
            user,
            port,
            no_browser,
            yes,
            root,
        } => {
            let config = load_config(root.clone(), *port)?;
            let db = Database::open(&config.db_path())?;
            let mut stdin = io::stdin().lock();
            let mut stdout = io::stdout();
            let entry = reset_password_cli(
                &config,
                &db,
                user,
                *yes,
                io::stdin().is_terminal(),
                &mut stdin,
                &mut stdout,
            )?;
            println!(
                "Choose a new password for {user} by opening {}.",
                entry.display()
            );
            let launch = file_url(&entry.to_string_lossy(), cfg!(windows));
            if !no_browser && !open_browser(&launch) {
                println!("Open the setup file shown above in your browser.");
            }
            Ok(())
        }
        LibraryCommand::Open {
            port,
            no_browser,
            root,
        } => {
            let config = load_config(root.clone(), *port)?;
            let db = Database::open(&config.db_path())?;
            let owner = db
                .run_sync(|conn| db::get_owner(conn))?
                .ok_or(LibraryError::UserNotFound)?;
            verify_running_instance(*port, &config.instance_id)?;
            let url = prepare_launch_url(&config, &db, &owner)?;
            if !no_browser && !open_browser(&url) {
                println!("Open the local address or the setup file shown above in your browser.");
            }
            Ok(())
        }
        LibraryCommand::Serve {
            port,
            no_browser,
            root,
        } => {
            let config = load_config(root.clone(), *port)?;
            config.require_editor()?;
            let _lock = InstanceLock::acquire(&config.data_dir)?;
            let db = Database::open(&config.db_path())?;
            let owner = ensure_initial_owner(&db)?;
            if let NarratorStatus::KokoroIncomplete { message, .. } =
                narrator_status_for_dir(&config.data_dir)
            {
                eprintln!("{message}");
            }
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            watch_for_stop()?;
            let served = rt.block_on(serve_async(config, db, owner, *no_browser));
            rt.shutdown_timeout(CLEANUP_LIMIT);
            served
        }
    }
}

fn load_config(root: Option<PathBuf>, port: u16) -> Result<Config, LibraryError> {
    let data_dir = Config::default_data_dir()?;
    Config::load(data_dir, root.or_else(Config::default_root_dir), port)
}

pub fn ensure_initial_owner(db: &Database) -> Result<User, LibraryError> {
    db.run_sync(|conn| {
        if db::user_count(conn)? == 0 {
            let pw = make_unusable_password();
            return db::create_user(conn, "owner", &pw, true);
        }
        db::get_owner(conn)?.ok_or(LibraryError::UserNotFound)
    })
}

pub fn import_manifest_cli(
    db: &Database,
    manifest: &Path,
    username: &str,
    timeout: Duration,
    runner: &dyn ProcessRunner,
) -> Result<(), LibraryError> {
    let owner = db
        .run_sync(|conn| db::get_user_by_username(conn, username))?
        .filter(|u| u.is_active)
        .ok_or(LibraryError::UserNotFound)?;
    let raw = fs::read_to_string(manifest).map_err(LibraryError::file(manifest))?;
    let records: Vec<ManifestFilm> = serde_json::from_str(&raw).map_err(|e| {
        LibraryError::InvalidManifest(format!("Check {}: {e}.", manifest.display()))
    })?;
    let total = records.len();
    for (i, record) in records.iter().enumerate() {
        index_film(db, owner.id, record, timeout, runner)
            .map_err(|e| LibraryError::InvalidManifest(format!("Check film {}. {e}", i + 1)))?;
        println!("Indexed {} of {total}", i + 1);
    }
    Ok(())
}

async fn serve_async(
    config: Config,
    db: Database,
    owner: User,
    no_browser: bool,
) -> Result<(), LibraryError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let url = format!("http://127.0.0.1:{}/", config.port);
    println!("Brief Studio is running at {url}");

    let launch_url = prepare_launch_url(&config, &db, &owner)?;
    if !no_browser && !open_browser(&launch_url) {
        println!("Open the local address or the setup file shown above in your browser.");
    }

    let state = Arc::new(AppState::new(config, db));
    let app = crate::build_router(state);
    let server = axum::serve(listener, app).with_graceful_shutdown(stop_request());
    tokio::select! {
        served = server => served?,
        // A browser can hold a film download open for as long as it likes.
        () = async { stop_request().await; tokio::time::sleep(OPEN_REQUEST_LIMIT).await } => {}
    }
    Ok(())
}

pub fn reset_password_cli<R: BufRead, W: Write>(
    config: &Config,
    db: &Database,
    username: &str,
    yes: bool,
    is_tty: bool,
    input: &mut R,
    prompt_out: &mut W,
) -> Result<PathBuf, LibraryError> {
    let users = db.run_sync(|conn| db::list_users(conn))?;
    let names = format_account_list(&users);
    let Some(target) = users.into_iter().find(|u| u.username == username) else {
        return Err(LibraryError::AccountUnavailable(format!(
            "Account '{username}' was not found. Existing accounts: {names}."
        )));
    };
    if !target.is_active {
        return Err(LibraryError::AccountUnavailable(format!(
            "Account '{username}' is disabled. Existing accounts: {names}."
        )));
    }

    if !yes {
        if !is_tty {
            return Err(LibraryError::ConfirmationRequired);
        }
        write!(
            prompt_out,
            "Reset password for {} and end all active sessions? [y/N] ",
            target.username
        )?;
        prompt_out.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err(LibraryError::Cancelled);
        }
    }

    let fresh_pw = make_unusable_password();
    let updated =
        db.run_sync(|conn| db::reset_user_password_and_sessions(conn, target.id, &fresh_pw))?;
    if !updated {
        return Err(LibraryError::AccountUnavailable(format!(
            "Account '{username}' is disabled. Existing accounts: {names}."
        )));
    }

    let mut refreshed = target;
    refreshed.password = fresh_pw;
    let base_url = format!("http://127.0.0.1:{}/", config.port);
    let entry = setup_file_path(&config.data_dir, &refreshed);
    let page = activation_page(&config.signing_key, &refreshed, &base_url, Utc::now());
    write_private_atomic(&config.data_dir, &entry, &page)?;
    Ok(entry)
}

fn format_account_list(users: &[User]) -> String {
    if users.is_empty() {
        return "(none)".into();
    }
    users
        .iter()
        .map(|u| {
            if u.is_active {
                u.username.clone()
            } else {
                format!("{} (disabled)", u.username)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn prepare_launch_url(
    config: &Config,
    db: &Database,
    owner: &User,
) -> Result<String, LibraryError> {
    let base_url = format!("http://127.0.0.1:{}/", config.port);
    if owner.has_usable_password() {
        return Ok(base_url);
    }
    let fresh = make_unusable_password();
    let rotated = db
        .run_sync(|conn| db::activate_user_password_cas(conn, owner.id, &owner.password, &fresh))?;
    let active_owner = if rotated {
        let mut updated = owner.clone();
        updated.password = fresh;
        updated
    } else {
        let latest = db
            .run_sync(|conn| db::get_user_by_id(conn, owner.id))?
            .ok_or(LibraryError::UserNotFound)?;
        if latest.has_usable_password() {
            return Ok(base_url);
        }
        latest
    };
    let entry = setup_file_path(&config.data_dir, &active_owner);
    let page = activation_page(&config.signing_key, &active_owner, &base_url, Utc::now());
    write_private_atomic(&config.data_dir, &entry, &page)?;
    println!("Choose your owner password by opening {}.", entry.display());
    Ok(file_url(&entry.to_string_lossy(), cfg!(windows)))
}

/// `file:` URL a browser accepts for an absolute path. Windows paths arrive in the
/// long `\\?\C:\...` or `\\?\UNC\server\...` form and need forward slashes.
fn file_url(path: &str, windows: bool) -> String {
    if !windows {
        return format!("file://{}", percent_encode(path, true));
    }
    let share = path
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| path.strip_prefix(r"\\").filter(|p| !p.starts_with('?')));
    if let Some(share) = share {
        return format!("file://{}", percent_encode(&share.replace('\\', "/"), true));
    }
    let local = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/");
    match local.split_once(':') {
        Some((drive, rest)) => format!("file:///{drive}:{}", percent_encode(rest, true)),
        None => format!("file:///{}", percent_encode(&local, true)),
    }
}

pub fn verify_running_instance(port: u16, expected_instance_id: &str) -> Result<(), LibraryError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|_| LibraryError::NoMatchingInstance)?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let req =
        format!("GET /login/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|_| LibraryError::NoMatchingInstance)?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    while buf.len() < 32 * 1024 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LibraryError::NoMatchingInstance);
        }
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(slice) = tmp.get(..n) {
                    buf.extend_from_slice(slice);
                }
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return Err(LibraryError::NoMatchingInstance),
        }
    }
    let header_text = String::from_utf8_lossy(&buf);
    let Some((head, _)) = header_text.split_once("\r\n\r\n") else {
        return Err(LibraryError::NoMatchingInstance);
    };
    let mut lines = head.lines();
    let status_ok = lines
        .next()
        .is_some_and(|s| s.starts_with("HTTP/1.1 200") || s.starts_with("HTTP/1.0 200"));
    let matched = status_ok
        && lines.any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("x-brief-studio") && v.trim() == expected_instance_id
            })
        });
    if !matched {
        return Err(LibraryError::NoMatchingInstance);
    }
    Ok(())
}

fn open_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    let cmd = ("open", vec![url]);
    #[cfg(target_os = "windows")]
    let cmd = ("cmd", vec!["/C", "start", "", url]);
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = ("xdg-open", vec![url]);

    Command::new(cmd.0)
        .args(cmd.1)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

async fn stop_request() {
    while !stop_requested() {
        tokio::time::sleep(STOP_POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::file_url;

    #[test]
    fn setup_link_is_a_usable_file_url() {
        assert_eq!(
            file_url("/home/a b/Set up.html", false),
            "file:///home/a%20b/Set%20up.html"
        );
        assert_eq!(
            file_url(r"\\?\C:\Users\Zoë\data\Set up.html", true),
            "file:///C:/Users/Zo%C3%AB/data/Set%20up.html"
        );
        assert_eq!(
            file_url(r"C:\data\Set up.html", true),
            "file:///C:/data/Set%20up.html"
        );
        for share in [r"\\?\UNC\host\share\a.html", r"\\host\share\a.html"] {
            assert_eq!(file_url(share, true), "file://host/share/a.html");
        }
    }
}
