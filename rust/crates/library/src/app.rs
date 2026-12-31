use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use kit::{KitArgs, run_kit};
use kokoro::Platform;
use serde_json::Value;
use studio::error::StudioError;
use studio::finish::{FinishArgs, V2Cli, rebuild_in, run_finish};
use studio::produce::{ProduceArgs, run_produce};
use studio::runner::{RunSpec, Runner, SystemRunner, stop_requested};
use studio::voice::{
    ADAPTER_VOICE, VoiceArgs, VoiceEngine, narrate_with_engine, path_exists, run_voice, sha256_file,
};
use thiserror::Error;

use crate::cli::{LibraryArgs, run_library};
use crate::config::{Config, TempDirGuard};
use crate::stop::{STOPPED_EXIT_CODE, watch_for_stop};
use crate::writing::{NarratorStatus, NarratorVoice, narrator_status_for_dir_in, read_beat_wav};

const ADAPTER_TIMEOUT: Duration = Duration::from_secs(180);

/// Environment variables set by interactive Windows terminals and shells, absent when
/// Explorer launches a console executable for a dropped file.
const SHELL_ENV_VARS: &[&str] = &[
    "PROMPT",
    "WT_SESSION",
    "TERM",
    "TERM_PROGRAM",
    "ConEmuPID",
    "MSYSTEM",
    "SHLVL",
    "CI",
];

#[derive(Debug, Parser)]
#[command(
    name = "brief-studio",
    about = "Narrate, check, master, version and host Brief Studio projects locally.",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// Narrate an existing .json project or finish a .zip production beside it.
    #[arg(value_name = "FILE")]
    pub file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make a local H.264/AAC master from a Brief Studio production ZIP, optionally save to v2.
    Finish(FinishArgs),
    /// Remaster saved media in the current Studio v2 folder.
    Rebuild,
    /// Add local narration to a saved project.
    Voice(VoiceArgs),
    /// Headless end-to-end production using the bundled editor and Playwright for Node.js.
    Produce(ProduceArgs),
    /// Run and manage the local private Brief Studio library.
    Library(LibraryArgs),
    /// Build and package the offline browser editor kit.
    Kit(KitArgs),
}

#[derive(Debug, Error)]
pub enum DropError {
    #[error("{} is neither a command nor a file here. See brief-studio --help.", .0.display())]
    UnknownWord(PathBuf),
    #[error("Supply a .json project or a .zip production, or see brief-studio --help.")]
    UnsupportedInput,
    #[error("Keep your earlier version. Rename the input file before continuing.")]
    OutputExists,
    #[error(
        "No local voice is configured. Set up tools/narrator.json, run brief-studio voice with your local model, or import recordings in the editor."
    )]
    NoVoiceConfigured,
    #[error("{0}")]
    IncompleteVoice(&'static str),
    #[error(transparent)]
    Studio(#[from] StudioError),
    #[error("File operation failed: {0}")]
    Io(#[from] io::Error),
}

pub fn run_main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // Two files dropped at once, or a double-click on the program: keep the
            // window open long enough to read why nothing happened.
            let args: Vec<OsString> = env::args_os().skip(1).collect();
            let only_files = args.iter().all(|arg| Path::new(arg).is_file());
            if only_files && args.len() > 1 {
                eprintln!("Give one project or production at a time.");
            } else {
                let _ = err.print();
            }
            if only_files && started_by_drop() {
                wait_for_keypress();
            }
            return u8::try_from(err.exit_code()).map_or(ExitCode::FAILURE, ExitCode::from);
        }
    };
    let runner = SystemRunner;
    let makes_files = !matches!(cli.command, Some(Command::Library(_) | Command::Kit(_)));
    if makes_files && let Err(err) = watch_for_stop() {
        return finish_exit(Err(err.to_string()), false);
    }

    if let Some(command) = cli.command {
        let res: Result<(), String> = match command {
            Command::Finish(args) => run_finish(&args, &runner).map_err(|e| e.to_string()),
            Command::Rebuild => env::current_dir()
                .map_err(|e| e.to_string())
                .and_then(|dir| rebuild_in(&dir, &runner).map_err(|e| e.to_string())),
            Command::Voice(args) => run_voice(&args, &runner)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Command::Produce(args) => run_produce(&args, &runner).map_err(|e| e.to_string()),
            Command::Library(args) => run_library(&args).map_err(|e| e.to_string()),
            Command::Kit(args) => run_kit(&args).map_err(|e| e.to_string()),
        };
        return finish_exit(res, false);
    }

    let Some(file) = cli.file else {
        return ExitCode::FAILURE;
    };
    let mut stdout = io::stdout();
    let res = run_file_shortcut(&file, None, &runner, &mut stdout)
        .map(|_| ())
        .map_err(|e| e.to_string());
    finish_exit(res, started_by_drop())
}

fn started_by_drop() -> bool {
    should_pause_after_drop(
        cfg!(windows),
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
        |key| env::var_os(key).is_some_and(|v| !v.is_empty()),
    )
}

fn finish_exit(res: Result<(), String>, pause_on_exit: bool) -> ExitCode {
    let code = match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            if stop_requested() {
                return ExitCode::from(STOPPED_EXIT_CODE);
            }
            ExitCode::FAILURE
        }
    };
    if pause_on_exit {
        wait_for_keypress();
    }
    code
}

pub fn should_pause_after_drop<F>(
    is_windows: bool,
    stdin_is_tty: bool,
    stdout_is_tty: bool,
    mut env_present: F,
) -> bool
where
    F: FnMut(&str) -> bool,
{
    is_windows
        && stdin_is_tty
        && stdout_is_tty
        && !SHELL_ENV_VARS.iter().any(|key| env_present(key))
}

fn wait_for_keypress() {
    #[cfg(windows)]
    {
        if std::process::Command::new("cmd")
            .args(["/C", "pause"])
            .status()
            .is_ok()
        {
            return;
        }
    }
    let _ = write!(io::stdout(), "Press Enter to close.");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropKind {
    Json,
    Zip,
}

pub fn run_file_shortcut(
    src: &Path,
    data_dir: Option<&Path>,
    runner: &dyn Runner,
    out: &mut dyn Write,
) -> Result<PathBuf, DropError> {
    run_file_shortcut_in(src, data_dir, Platform::current(), None, runner, out)
}

pub fn run_file_shortcut_in(
    src: &Path,
    data_dir: Option<&Path>,
    platform: Platform,
    espeak_root: Option<&Path>,
    runner: &dyn Runner,
    out: &mut dyn Write,
) -> Result<PathBuf, DropError> {
    let kind = match src.extension().and_then(OsStr::to_str) {
        Some(ext) if ext.eq_ignore_ascii_case("zip") => DropKind::Zip,
        Some(ext) if ext.eq_ignore_ascii_case("json") => DropKind::Json,
        _ if src.exists() => return Err(DropError::UnsupportedInput),
        _ => return Err(DropError::UnknownWord(src.to_path_buf())),
    };
    if src.is_dir() {
        return Err(DropError::UnsupportedInput);
    }
    File::open(src).map_err(StudioError::file(src))?;
    let stem = src.file_stem().ok_or(DropError::UnsupportedInput)?;
    let mut dest_name = stem.to_os_string();
    match kind {
        DropKind::Zip => dest_name.push(" finished"),
        DropKind::Json => dest_name.push(" voiced.json"),
    }
    let dest = src.with_file_name(dest_name);
    if path_exists(&dest) {
        return Err(DropError::OutputExists);
    }

    match kind {
        DropKind::Zip => {
            writeln!(out, "Creating {} ...", dest.display())?;
            let _ = out.flush();
            run_finish(
                &FinishArgs {
                    packet: src.to_path_buf(),
                    output: dest.clone(),
                    v2: V2Cli::default(),
                },
                runner,
            )?;
            writeln!(
                out,
                "Created {}. Use final.mp4 for playback.",
                dest.display()
            )?;
            Ok(dest)
        }
        DropKind::Json => {
            if runner.is_windows() {
                writeln!(out, "Creating {} ...", dest.display())?;
                let _ = out.flush();
                let args = VoiceArgs {
                    input: src.to_path_buf(),
                    output: dest.clone(),
                    adapter: None,
                    windows: true,
                    weights: None,
                    voices: None,
                    runtime: None,
                    espeak: None,
                    espeak_data: None,
                    model: Some("default".into()),
                    language: "en-us".into(),
                    speed: 1.045,
                    cache: None,
                    only: None,
                    replace: false,
                };
                run_voice(&args, runner)?;
            } else {
                let resolved_dir = match data_dir {
                    Some(dir) => dir.to_path_buf(),
                    None => Config::default_data_dir().map_err(|_| DropError::NoVoiceConfigured)?,
                };
                let cfg = match narrator_status_for_dir_in(&resolved_dir, platform, espeak_root) {
                    NarratorStatus::Ready(cfg) => cfg,
                    NarratorStatus::KokoroIncomplete { message, .. } => {
                        return Err(DropError::IncompleteVoice(message));
                    }
                    NarratorStatus::Disabled => return Err(DropError::NoVoiceConfigured),
                };
                let (_, model) = cfg.choices.first().ok_or(DropError::NoVoiceConfigured)?;
                writeln!(out, "Creating {} ...", dest.display())?;
                let _ = out.flush();
                let cache_dir = resolved_dir.join("speech");
                match &cfg.voice {
                    NarratorVoice::Kokoro(paths) => {
                        let args = VoiceArgs {
                            input: src.to_path_buf(),
                            output: dest.clone(),
                            adapter: None,
                            windows: false,
                            weights: Some(paths.weights.clone()),
                            voices: Some(paths.voices.clone()),
                            runtime: Some(paths.runtime.clone()),
                            espeak: Some(paths.espeak.clone()),
                            espeak_data: paths.espeak_data.clone(),
                            model: Some(model.clone()),
                            language: "en-us".into(),
                            speed: cfg.speed,
                            cache: Some(cache_dir),
                            only: None,
                            replace: false,
                        };
                        run_voice(&args, runner)?;
                    }
                    NarratorVoice::Adapter {
                        program,
                        base_args,
                        adapter,
                    } => {
                        let cache_key = [
                            Value::String(ADAPTER_VOICE.into()),
                            Value::String(sha256_file(adapter)?),
                            Value::String(model.clone()),
                        ];
                        let args = VoiceArgs {
                            input: src.to_path_buf(),
                            output: dest.clone(),
                            adapter: None,
                            windows: false,
                            weights: None,
                            voices: None,
                            runtime: None,
                            espeak: None,
                            espeak_data: None,
                            model: Some(model.clone()),
                            language: "en-us".into(),
                            speed: cfg.speed,
                            cache: Some(cache_dir),
                            only: None,
                            replace: false,
                        };
                        let mut engine = DropAdapterEngine {
                            program: program.clone(),
                            base_args: base_args.clone(),
                            model: model.clone(),
                            work_root: resolved_dir,
                            runner,
                        };
                        narrate_with_engine(&args, &cache_key, model, false, &mut engine)?;
                    }
                }
            }
            writeln!(
                out,
                "Created {}. Open the voiced project in Brief Studio.",
                dest.display()
            )?;
            Ok(dest)
        }
    }
}

struct DropAdapterEngine<'a> {
    program: OsString,
    base_args: Vec<OsString>,
    model: String,
    work_root: PathBuf,
    runner: &'a dyn Runner,
}

impl VoiceEngine for DropAdapterEngine<'_> {
    fn synthesize(&mut self, text: &str) -> Result<Vec<u8>, StudioError> {
        let beat_dir = TempDirGuard::create_in(&self.work_root, "drop-beat")
            .map_err(|_| StudioError::InvalidVoiceWav)?;
        let dest = beat_dir.path().join("beat.wav");
        let mut args = self.base_args.clone();
        args.push(dest.as_os_str().to_os_string());
        args.push(OsString::from(&self.model));
        let mut spec = RunSpec::new(self.program.clone(), args);
        spec.stdin = Some(text.as_bytes().to_vec());
        spec.timeout = Some(ADAPTER_TIMEOUT);
        self.runner.run(&spec).map_err(|e| match e {
            StudioError::CommandTimeout => StudioError::AdapterTimeout,
            other => other,
        })?;
        read_beat_wav(&dest)
    }
}
