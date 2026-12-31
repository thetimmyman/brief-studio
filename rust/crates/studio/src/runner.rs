use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

use crate::error::StudioError;

const STDERR_TAIL_CHARS: usize = 1000;
const FALLBACK_STDERR: &str = "Command failed. Check the output above.";
/// How often a wait looks for a request to stop.
pub const STOP_POLL: Duration = Duration::from_millis(100);
/// Ctrl+C in a terminal also reaches the external program. Let it close its own files.
const CHILD_STOP_GRACE: Duration = Duration::from_secs(2);

static STOP: AtomicBool = AtomicBool::new(false);

/// End the running external program and let the work in progress remove its temporary files.
pub fn request_stop() {
    STOP.store(true, Ordering::SeqCst);
}

pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Default)]
pub struct RunSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub echo_stdout: bool,
}

impl RunSpec {
    pub fn new(program: impl Into<OsString>, args: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            args,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunOutput {
    pub stdout: String,
    pub stderr: String,
}

pub trait Runner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, StudioError>;
    fn has_program(&self, name: &str) -> bool;
    fn is_windows(&self) -> bool {
        cfg!(windows)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, StudioError> {
        if stop_requested() {
            return Err(StudioError::Stopped);
        }
        let label = Path::new(&spec.program)
            .file_name()
            .unwrap_or(&spec.program)
            .to_string_lossy()
            .into_owned();
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(dir) = &spec.cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|_| StudioError::SpawnFailed(label.clone()))?;

        // Drain pipes concurrently so large output cannot fill OS pipe buffers and deadlock.
        let stdin_writer = spec.stdin.as_ref().and_then(|bytes| {
            child.stdin.take().map(|mut pipe| {
                let data = bytes.clone();
                thread::spawn(move || {
                    let _ = pipe.write_all(&data);
                })
            })
        });
        let read_pipe = |mut pipe: Box<dyn Read + Send>| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        };
        let out_handle = child.stdout.take().map(|p| read_pipe(Box::new(p)));
        let err_handle = child.stderr.take().map(|p| read_pipe(Box::new(p)));

        let deadline = spec.timeout.map(|limit| Instant::now() + limit);
        let status = loop {
            let left = deadline.map(|end| end.saturating_duration_since(Instant::now()));
            match child.wait_timeout(left.map_or(STOP_POLL, |left| left.min(STOP_POLL))) {
                Ok(Some(status)) => break status,
                Ok(None) if stop_requested() => {
                    if !matches!(child.wait_timeout(CHILD_STOP_GRACE), Ok(Some(_))) {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    return Err(StudioError::Stopped);
                }
                Ok(None) if left.is_some_and(|left| left.is_zero()) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(StudioError::CommandTimeout);
                }
                Ok(None) => {}
                Err(_) => return Err(StudioError::SpawnFailed(label)),
            }
        };

        if let Some(h) = stdin_writer {
            let _ = h.join();
        }
        let stdout =
            String::from_utf8_lossy(&out_handle.and_then(|h| h.join().ok()).unwrap_or_default())
                .into_owned();
        let stderr =
            String::from_utf8_lossy(&err_handle.and_then(|h| h.join().ok()).unwrap_or_default())
                .into_owned();

        if stop_requested() {
            return Err(StudioError::Stopped);
        }
        if !status.success() {
            return Err(StudioError::CommandFailed {
                tail: failure_tail(&stderr),
            });
        }
        if spec.echo_stdout && !stdout.is_empty() {
            print!("{stdout}");
        }
        Ok(RunOutput { stdout, stderr })
    }

    fn has_program(&self, name: &str) -> bool {
        find_program_on_path(name).is_some()
    }
}

#[macro_export]
macro_rules! args {
    ($($x:expr),* $(,)?) => {
        vec![$(std::ffi::OsString::from($x)),*]
    };
}

pub fn failure_tail(stderr: &str) -> String {
    if stderr.is_empty() {
        FALLBACK_STDERR.to_owned()
    } else {
        tail_chars(stderr, STDERR_TAIL_CHARS)
    }
}

pub fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_owned()
    } else {
        text.chars().skip(count - max_chars).collect()
    }
}

pub fn find_program_on_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exts =
                env::var_os("PATHEXT").unwrap_or_else(|| OsString::from(".COM;.EXE;.BAT;.CMD"));
            for ext in exts.to_string_lossy().split(';').filter(|e| !e.is_empty()) {
                let mut file_name = OsString::from(name);
                file_name.push(ext);
                let with_ext = dir.join(file_name);
                if is_executable(&with_ext) {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The Python interpreter's usual name: python.org's Windows installer has no `python3`.
pub fn python_program() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}
