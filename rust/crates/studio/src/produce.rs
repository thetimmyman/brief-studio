use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use tempfile::{Builder, tempdir_in};

use crate::error::StudioError;
use crate::finish::{V2Cli, finish_with_v2_base};
use crate::runner::{RunSpec, Runner};
use crate::voice::{
    KokoroPaths, VoiceArgs, parent_dir, path_exists, resolve_kokoro_paths, run_voice,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum VoiceMode {
    Kokoro,
    Windows,
    Adapter,
}

#[derive(Debug, Clone, Args)]
pub struct ProduceArgs {
    pub project: PathBuf,
    pub output: PathBuf,
    #[arg(long, value_name = "HTML")]
    pub editor: Option<PathBuf>,
    #[arg(long)]
    pub review: bool,
    #[arg(long, value_enum)]
    pub voice: Option<VoiceMode>,
    #[arg(long, value_name = "PROGRAM")]
    pub adapter: Option<PathBuf>,
    #[arg(long)]
    pub speaker: Option<String>,
    #[arg(long, env = "KOKORO_MODEL")]
    pub weights: Option<PathBuf>,
    #[arg(long, env = "KOKORO_VOICES")]
    pub voices: Option<PathBuf>,
    #[arg(long, env = "KOKORO_RUNTIME")]
    pub runtime: Option<PathBuf>,
    #[arg(long, env = "KOKORO_ESPEAK")]
    pub espeak: Option<PathBuf>,
    #[arg(long, env = "KOKORO_ESPEAK_DATA")]
    pub espeak_data: Option<PathBuf>,
    #[arg(long, default_value_t = 1.0)]
    pub speed: f64,
    #[arg(long, value_name = "IDS")]
    pub only: Option<String>,
    #[arg(long, value_name = "DIR")]
    pub cache: Option<PathBuf>,
    #[command(flatten)]
    pub v2: V2Cli,
}

/// The folder holding `render.cjs`: the program's own, or one up to three levels
/// above it (a built checkout runs from `rust/target/release`). Only the program's
/// location is searched, never the current folder.
pub fn root_for_exe(exe: &Path) -> Option<PathBuf> {
    let beside = exe.parent()?;
    let found = beside
        .ancestors()
        .take(4)
        .find(|dir| dir.join("render.cjs").is_file());
    Some(found.unwrap_or(beside).to_path_buf())
}

pub fn run_produce(opts: &ProduceArgs, runner: &dyn Runner) -> Result<(), StudioError> {
    let exe = env::current_exe()?;
    let root = root_for_exe(&exe).ok_or(StudioError::MissingRenderScript)?;
    produce_with_root(opts, &root, None, runner)
}

pub fn produce_with_root(
    opts: &ProduceArgs,
    root: &Path,
    v2_base: Option<&Path>,
    runner: &dyn Runner,
) -> Result<(), StudioError> {
    let render_script = root.join("render.cjs");
    if !render_script.is_file() {
        return Err(StudioError::MissingRenderScript);
    }
    let editor = match &opts.editor {
        Some(path) => path.clone(),
        None => root
            .parent()
            .map(|p| p.join("Brief Studio.html"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| root.join("dist").join("Brief Studio.html")),
    };
    if !editor.is_file() {
        return Err(StudioError::MissingEditor(editor));
    }
    File::open(&opts.project).map_err(StudioError::file(&opts.project))?;
    if path_exists(&opts.output) {
        return Err(StudioError::ProduceOutputExists);
    }
    if opts.review
        && (opts.voice.is_some()
            || opts.v2.v2.is_some()
            || !opts
                .output
                .extension()
                .and_then(OsStr::to_str)
                .is_some_and(|e| e.eq_ignore_ascii_case("zip")))
    {
        return Err(StudioError::InvalidReviewOptions);
    }
    if !opts.review && (!runner.has_program("ffmpeg") || !runner.has_program("ffprobe")) {
        return Err(StudioError::MissingFfmpegForMaster);
    }
    let v2 = opts
        .v2
        .validate(runner, StudioError::MissingProduceV2Requirements)?;
    if !runner.has_program("node") {
        return Err(StudioError::MissingNode);
    }

    enum VoicePlan {
        Kokoro { paths: KokoroPaths, model: String },
        Windows { model: String },
        Adapter { adapter: PathBuf, model: String },
    }

    let voice_plan = match opts.voice {
        None => None,
        Some(VoiceMode::Kokoro) => {
            let paths = resolve_kokoro_paths(
                opts.weights.as_ref(),
                opts.voices.as_ref(),
                opts.runtime.as_ref(),
                opts.espeak.as_ref(),
                opts.espeak_data.as_ref(),
            )?;
            Some(VoicePlan::Kokoro {
                paths,
                model: opts
                    .speaker
                    .clone()
                    .unwrap_or_else(|| "am_michael".to_owned()),
            })
        }
        Some(VoiceMode::Windows) => Some(VoicePlan::Windows {
            model: opts.speaker.clone().unwrap_or_else(|| "default".to_owned()),
        }),
        Some(VoiceMode::Adapter) => {
            let (Some(adapter), Some(speaker)) = (&opts.adapter, &opts.speaker) else {
                return Err(StudioError::MissingAdapterOrSpeaker);
            };
            Some(VoicePlan::Adapter {
                adapter: adapter.clone(),
                model: speaker.clone(),
            })
        }
    };

    let out_parent = parent_dir(&opts.output);
    fs::create_dir_all(out_parent)?;
    let tmp = tempdir_in(out_parent)?;

    let source = if let Some(plan) = voice_plan {
        let voiced = tmp.path().join("voiced.json");
        let voice_args = match plan {
            VoicePlan::Kokoro { paths, model } => VoiceArgs {
                input: opts.project.clone(),
                output: voiced.clone(),
                adapter: None,
                windows: false,
                weights: Some(paths.weights),
                voices: Some(paths.voices),
                runtime: Some(paths.runtime),
                espeak: Some(paths.espeak),
                espeak_data: paths.espeak_data,
                model: Some(model),
                language: "en-us".to_owned(),
                speed: opts.speed,
                cache: opts.cache.clone(),
                only: opts.only.clone(),
                replace: false,
            },
            VoicePlan::Windows { model } => VoiceArgs {
                input: opts.project.clone(),
                output: voiced.clone(),
                adapter: None,
                windows: true,
                weights: None,
                voices: None,
                runtime: None,
                espeak: None,
                espeak_data: None,
                model: Some(model),
                language: "en-us".to_owned(),
                speed: opts.speed,
                cache: opts.cache.clone(),
                only: opts.only.clone(),
                replace: false,
            },
            VoicePlan::Adapter { adapter, model } => VoiceArgs {
                input: opts.project.clone(),
                output: voiced.clone(),
                adapter: Some(adapter),
                windows: false,
                weights: None,
                voices: None,
                runtime: None,
                espeak: None,
                espeak_data: None,
                model: Some(model),
                language: "en-us".to_owned(),
                speed: opts.speed,
                cache: opts.cache.clone(),
                only: opts.only.clone(),
                replace: false,
            },
        };
        run_voice(&voice_args, runner)?;
        voiced
    } else {
        opts.project.clone()
    };

    let packet_path = tmp.path().join(if opts.review {
        "review.zip"
    } else {
        "production.zip"
    });
    let mut render_args = crate::args![&render_script, &editor, &source, &packet_path];
    if opts.review {
        render_args.push(OsString::from("--review"));
    }
    runner.run(&RunSpec::new("node", render_args))?;

    if opts.review {
        move_file_noclobber(&packet_path, &opts.output)?;
        println!("Saved {}", opts.output.display());
        return Ok(());
    }

    if let Err(err) = finish_with_v2_base(&packet_path, &opts.output, v2.as_ref(), v2_base, runner)
    {
        if packet_path.is_file()
            && let Ok(recovery) = save_recovery_packet(&packet_path, out_parent)
        {
            eprintln!("Recovery packet: {}", recovery.display());
        }
        return Err(err);
    }
    Ok(())
}

fn move_file_noclobber(src: &Path, dest: &Path) -> Result<(), StudioError> {
    if path_exists(dest) {
        return Err(StudioError::ProduceOutputExists);
    }
    match fs::hard_link(src, dest) {
        Ok(()) => Ok(fs::remove_file(src)?),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(StudioError::ProduceOutputExists)
        }
        Err(_) => {
            if path_exists(dest) {
                return Err(StudioError::ProduceOutputExists);
            }
            Ok(fs::rename(src, dest)?)
        }
    }
}

fn save_recovery_packet(packet_path: &Path, dir: &Path) -> Result<PathBuf, StudioError> {
    let mut out = Builder::new()
        .prefix("recovery-")
        .suffix(".zip")
        .tempfile_in(dir)?;
    std::io::copy(&mut File::open(packet_path)?, out.as_file_mut())?;
    Ok(out.keep().map_err(|e| e.error)?.1)
}
