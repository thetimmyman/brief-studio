use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::LibraryError;

pub const DEFAULT_PORT: u16 = 8741;
pub const DJANGO_PBKDF2_ROUNDS: u32 = 1_000_000;
pub const SESSION_AGE_SECONDS: i64 = 12 * 3600;
pub const ACTIVATION_TIMEOUT_SECONDS: i64 = 3600;
pub const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 540 * 1024 * 1024;
pub const MAX_REVISION_BYTES: usize = 96 * 1024 * 1024;
pub const MAX_BRAND_BYTES: usize = 11_000_000;
pub const MAX_WRITER_BODY_BYTES: usize = 256_000;
pub const MAX_WRITER_OUT_BYTES: usize = 128_000;
pub const MAX_NARRATE_BODY_BYTES: usize = 96_000;
pub const MAX_FORM_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    /// The Brief Studio folder with the built editor, when one is known.
    pub root_dir: Option<PathBuf>,
    pub signing_key: String,
    pub instance_id: String,
    pub port: u16,
    pub site_origin: String,
    pub password_rounds: u32,
    pub writer_timeout: Duration,
    pub narrator_timeout: Duration,
    pub media_timeout: Duration,
}

impl Config {
    pub fn load(
        data_dir: PathBuf,
        root_dir: Option<PathBuf>,
        port: u16,
    ) -> Result<Self, LibraryError> {
        if port < 1024 {
            return Err(LibraryError::InvalidPort);
        }
        if let Some(root) = &root_dir
            && resolve_without_creating(&data_dir)?.starts_with(resolve_without_creating(root)?)
        {
            return Err(LibraryError::DataInsideSourceTree);
        }
        create_private_dir(&data_dir)?;
        let canon_data = fs::canonicalize(&data_dir)?;
        if let Some(root) = &root_dir
            && let Ok(canon_root) = fs::canonicalize(root)
            && canon_data.starts_with(&canon_root)
        {
            return Err(LibraryError::DataInsideSourceTree);
        }
        check_private_dir(&canon_data)?;

        let signing_key = load_or_create_secret(&canon_data, "signing.key")?;
        let instance_id = load_or_create_secret(&canon_data, "instance.txt")?;
        let site_origin = format!("http://127.0.0.1:{port}");
        Ok(Self {
            data_dir: canon_data,
            root_dir,
            signing_key,
            instance_id,
            port,
            site_origin,
            password_rounds: DJANGO_PBKDF2_ROUNDS,
            writer_timeout: Duration::from_secs(270),
            narrator_timeout: Duration::from_secs(240),
            media_timeout: Duration::from_secs(35),
        })
    }

    pub fn default_data_dir() -> Result<PathBuf, LibraryError> {
        if let Some(custom) = env::var_os("BRIEF_STUDIO_HOME")
            && !custom.is_empty()
        {
            return Ok(expand_tilde(PathBuf::from(custom)));
        }
        let home = env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .filter(|h| !h.is_empty())
            .ok_or(LibraryError::MissingAppSettings)?;
        Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("brief-studio"))
    }

    /// The folder named by `BRIEF_STUDIO_ROOT`, else the current folder or one above the
    /// program if it holds Brief Studio. Most library commands work without one.
    pub fn default_root_dir() -> Option<PathBuf> {
        if let Some(custom) = env::var_os("BRIEF_STUDIO_ROOT")
            && !custom.is_empty()
        {
            return Some(PathBuf::from(custom));
        }
        if let Ok(cwd) = env::current_dir()
            && has_studio_files(&cwd)
        {
            return Some(cwd);
        }
        let exe = env::current_exe().ok()?;
        exe.parent()?
            .ancestors()
            .take(4)
            .find(|dir| has_studio_files(dir))
            .map(Path::to_path_buf)
    }

    pub fn session_cookie_name(&self) -> String {
        let prefix: String = self.instance_id.chars().take(12).collect();
        format!("brief_{prefix}")
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("library.sqlite3")
    }

    pub fn require_editor(&self) -> Result<PathBuf, LibraryError> {
        let root = self.root_dir.as_ref().ok_or(LibraryError::RootUnknown)?;
        self.editor_html_path()
            .ok_or_else(|| LibraryError::EditorNotBuilt(root.clone()))
    }

    pub fn editor_html_path(&self) -> Option<PathBuf> {
        let root = self.root_dir.as_ref()?;
        ["dist/Brief Studio.html", "Brief Studio.html"]
            .into_iter()
            .map(|name| root.join(name))
            .find(|path| path.is_file())
    }

    pub fn asset_path(&self, name: &str) -> Option<PathBuf> {
        let root = self.root_dir.as_ref()?;
        let path = if name == "dock.jpg" {
            root.join(name)
        } else {
            root.join("library").join("assets").join(name)
        };
        path.is_file().then_some(path)
    }
}

fn has_studio_files(dir: &Path) -> bool {
    ["dist/Brief Studio.html", "library/assets/style.css"]
        .into_iter()
        .any(|name| dir.join(name).is_file())
}

pub fn expand_tilde(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if text == "~"
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    path
}

fn resolve_without_creating(path: &Path) -> Result<PathBuf, std::io::Error> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut cur = normalized.as_path();
    loop {
        if cur.exists() {
            let mut base = fs::canonicalize(cur)?;
            for seg in tail.into_iter().rev() {
                base.push(seg);
            }
            return Ok(base);
        }
        let Some(name) = cur.file_name() else {
            return Ok(normalized);
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return Ok(normalized);
        };
        cur = parent;
    }
}

pub fn create_private_dir(path: &Path) -> Result<(), LibraryError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)?;
    }
    Ok(())
}

fn check_private_dir(dir: &Path) -> Result<(), LibraryError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(dir)?;
        if meta.mode() & 0o077 != 0 {
            return Err(LibraryError::DataDirNotPrivate);
        }
        if let Ok(self_meta) = fs::metadata("/proc/self")
            && meta.uid() != self_meta.uid()
        {
            return Err(LibraryError::DataDirNotPrivate);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

pub fn open_private_new(path: &Path) -> Result<File, std::io::Error> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn load_or_create_secret(dir: &Path, name: &str) -> Result<String, LibraryError> {
    let path = dir.join(name);
    if !path.exists() {
        let (guard, mut file) = TempFileGuard::create_in(dir, "secret", ".tmp")?;
        let value = random_urlsafe(48);
        file.write_all(value.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Some(tmp) = guard.path() {
            match fs::hard_link(tmp, &path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                    match open_private_new(&path) {
                        Ok(mut f) => {
                            f.write_all(value.as_bytes())?;
                            f.sync_all()?;
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(err) => return Err(LibraryError::Io(err)),
                    }
                }
                Err(e) => return Err(LibraryError::Io(e)),
            }
        }
    }
    let value = fs::read_to_string(&path)?;
    if value.len() < 48 || !value.is_ascii() {
        return Err(LibraryError::MissingAppSettings);
    }
    Ok(value)
}

pub fn write_private_atomic(dir: &Path, dest: &Path, bytes: &[u8]) -> Result<(), LibraryError> {
    create_private_dir(dir)?;
    let (mut guard, mut file) = TempFileGuard::create_in(dir, "write", ".tmp")?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    guard.persist_to(dest)?;
    Ok(())
}

pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, LibraryError> {
        let lock_path = data_dir.join("library.lock");
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&lock_path)?;
        #[cfg(unix)]
        {
            use rustix::fs::{FlockOperation, flock};
            match flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(err) if err == rustix::io::Errno::WOULDBLOCK => {
                    return Err(LibraryError::AlreadyRunning);
                }
                Err(err) => return Err(LibraryError::Io(std::io::Error::from(err))),
            }
        }
        Ok(Self { _file: file })
    }
}

pub struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    pub fn create_in(dir: &Path, prefix: &str, suffix: &str) -> Result<(Self, File), LibraryError> {
        create_private_dir(dir)?;
        let name = format!(".tmp-{prefix}-{}{suffix}", Uuid::new_v4().simple());
        let path = dir.join(name);
        let file = open_private_new(&path)?;
        Ok((Self { path: Some(path) }, file))
    }

    pub fn from_path(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn persist_to(&mut self, dest: &Path) -> Result<(), LibraryError> {
        let Some(src) = self.path.take() else {
            return Err(LibraryError::Io(std::io::Error::other("missing temp file")));
        };
        if let Err(err) = fs::rename(&src, dest) {
            let _ = fs::remove_file(&src);
            return Err(LibraryError::Io(err));
        }
        Ok(())
    }

    pub fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

pub struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    pub fn create_in(dir: &Path, prefix: &str) -> Result<Self, LibraryError> {
        let path = dir.join(format!(".tmp-{prefix}-{}", Uuid::new_v4().simple()));
        create_private_dir(&path)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn random_urlsafe(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn random_alnum(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = String::with_capacity(len);
    let mut rng = rand::rng();
    let mut buf = [0u8; 64];
    while out.len() < len {
        rng.fill_bytes(&mut buf);
        for &b in &buf {
            if out.len() >= len {
                break;
            }
            // Rejection sampling avoids modulo bias across the 62-char alphabet.
            if b < 248
                && let Some(&ch) = CHARS.get((b % 62) as usize)
            {
                out.push(ch as char);
            }
        }
    }
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

pub fn percent_encode(input: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&hex_encode(&[b]).to_ascii_uppercase());
        }
    }
    out
}
