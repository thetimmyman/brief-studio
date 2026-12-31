use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::Args;
use kokoro::{Kokoro, KokoroConfig, KokoroError, Platform, discover_espeak_in};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, tempdir};

use crate::error::StudioError;
use crate::runner::{RunSpec, Runner, find_program_on_path, stop_requested};
use crate::speech::speech_line;

pub const RATE: u32 = 24_000;

/// How the provider of a generated recording starts. The library offers to replace only
/// recordings whose family it knows, so `library/assets/narration.js` lists these too.
/// `python-v1` stays the name for voice programs because saved projects contain it.
pub const KOKORO_VOICE: &str = "kokoro-v1";
pub const ADAPTER_VOICE: &str = "python-v1";
pub const WINDOWS_VOICE: &str = "windows-v1";
const MAX_SCENE_SECONDS: f64 = 180.0;
const MAX_VOICE_SAMPLES: u32 = RATE * 180;
const LEAD_SILENCE_BYTES: usize = 5280 * 2; // round(0.22 * 24000) * 2
const BEAT_GAP_BYTES: usize = 9120 * 2; // round(0.38 * 24000) * 2
const ADAPTER_TIMEOUT: Duration = Duration::from_secs(180);
const WINDOWS_TIMEOUT: Duration = Duration::from_secs(120);
const KOKORO_ACTIVE_THRESHOLD: f32 = 0.006;
const KOKORO_LEAD_PAD: usize = 1200;
const KOKORO_TAIL_PAD: usize = 1920;

pub const WINDOWS_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    if ($env:BRIEF_VOICE -ne 'default') { $synth.SelectVoice($env:BRIEF_VOICE) }
    $format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(
        24000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
        [System.Speech.AudioFormat.AudioChannel]::Mono)
    $synth.SetOutputToWaveFile($env:BRIEF_OUTPUT, $format)
    $synth.Speak($env:BRIEF_LINE)
} finally {
    $synth.Dispose()
}
"#;

/// Local speech synthesis backend (Kokoro, external program adapters, Windows System.Speech).
pub trait VoiceEngine {
    fn synthesize(&mut self, text: &str) -> Result<Vec<u8>, StudioError>;
}

#[derive(Debug, Clone, Args)]
pub struct VoiceArgs {
    pub input: PathBuf,
    pub output: PathBuf,
    #[arg(long, value_name = "PROGRAM")]
    pub adapter: Option<PathBuf>,
    #[arg(long)]
    pub windows: bool,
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
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long, default_value = "en-us")]
    pub language: String,
    #[arg(long, default_value_t = 1.045)]
    pub speed: f64,
    #[arg(long, value_name = "DIR")]
    pub cache: Option<PathBuf>,
    #[arg(long, value_name = "IDS")]
    pub only: Option<String>,
    #[arg(long)]
    pub replace: bool,
}

#[derive(Debug, Clone)]
pub struct KokoroPaths {
    pub weights: PathBuf,
    pub voices: PathBuf,
    pub runtime: PathBuf,
    pub espeak: PathBuf,
    pub espeak_data: Option<PathBuf>,
}

pub fn resolve_kokoro_paths(
    weights: Option<&PathBuf>,
    voices: Option<&PathBuf>,
    runtime: Option<&PathBuf>,
    espeak: Option<&PathBuf>,
    espeak_data: Option<&PathBuf>,
) -> Result<KokoroPaths, StudioError> {
    resolve_kokoro_paths_in(
        weights,
        voices,
        runtime,
        espeak,
        espeak_data,
        Platform::current(),
        None,
    )
}

pub fn resolve_kokoro_paths_in(
    weights: Option<&PathBuf>,
    voices: Option<&PathBuf>,
    runtime: Option<&PathBuf>,
    espeak: Option<&PathBuf>,
    espeak_data: Option<&PathBuf>,
    platform: Platform,
    espeak_root: Option<&Path>,
) -> Result<KokoroPaths, StudioError> {
    let weights = require_file(weights, "--weights", "KOKORO_MODEL", "model file")?;
    let voices = require_file(voices, "--voices", "KOKORO_VOICES", "voices file")?;
    let runtime = require_file(
        runtime,
        "--runtime",
        "KOKORO_RUNTIME",
        "ONNX Runtime library",
    )?;
    let explicit_espeak = espeak
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::as_path);
    let explicit_data = espeak_data
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::as_path);
    let found = discover_espeak_in(platform, espeak_root, explicit_espeak, explicit_data).map_err(
        |err| match err {
            KokoroError::EspeakExplicitLibNotFound => StudioError::KokoroPathNotFound {
                flag: "--espeak",
                kind: "espeak-ng library",
            },
            KokoroError::EspeakExplicitDataNotFound => StudioError::KokoroPathNotFound {
                flag: "--espeak-data",
                kind: "espeak-ng data folder",
            },
            other => StudioError::Kokoro(other),
        },
    )?;
    Ok(KokoroPaths {
        weights,
        voices,
        runtime,
        espeak: found.lib,
        espeak_data: found.data,
    })
}

fn require_file(
    path: Option<&PathBuf>,
    flag: &'static str,
    env: &'static str,
    kind: &'static str,
) -> Result<PathBuf, StudioError> {
    let Some(p) = path.filter(|p| !p.as_os_str().is_empty()) else {
        return Err(StudioError::MissingKokoroPath { flag, env, kind });
    };
    if !p.is_file() {
        return Err(StudioError::KokoroPathNotFound { flag, kind });
    }
    Ok(p.clone())
}

pub fn run_voice(opts: &VoiceArgs, runner: &dyn Runner) -> Result<(usize, usize), StudioError> {
    if path_exists(&opts.output) {
        return Err(StudioError::VoiceOutputExists);
    }
    if !(1.0..=1.5).contains(&opts.speed) {
        return Err(StudioError::InvalidSpeed);
    }
    if opts.adapter.is_some() && opts.windows {
        return Err(StudioError::ConflictingVoiceMode);
    }

    if let Some(adapter_path) = &opts.adapter {
        let resolved = resolve_adapter(adapter_path)?;
        let model = opts.model.clone().unwrap_or_else(|| "af_heart".to_owned());
        let is_python = resolved
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("py"));
        let key = vec![
            Value::String(ADAPTER_VOICE.to_owned()),
            Value::String(sha256_file(&resolved)?),
            Value::String(model.clone()),
        ];
        let mut engine = ExternalVoice::Adapter {
            program: resolved,
            is_python,
            model: model.clone(),
            runner,
        };
        return narrate_with_engine(opts, &key, &model, false, &mut engine);
    }

    if opts.windows {
        if !runner.is_windows() {
            return Err(StudioError::WindowsOnly);
        }
        let model = opts.model.clone().unwrap_or_else(|| "default".to_owned());
        let key = vec![
            Value::String(WINDOWS_VOICE.to_owned()),
            Value::String(sha256_bytes(WINDOWS_SCRIPT.as_bytes())),
            Value::String(model.clone()),
        ];
        let mut engine = ExternalVoice::Windows {
            model: model.clone(),
            runner,
        };
        let keep = legacy_windows_providers(&model)?;
        return narrate_keeping(opts, &key, &model, false, &keep, &mut engine);
    }

    let any_kokoro = opts.weights.is_some()
        || opts.voices.is_some()
        || opts.runtime.is_some()
        || opts.espeak.is_some()
        || opts.espeak_data.is_some();
    if any_kokoro {
        let paths = resolve_kokoro_paths(
            opts.weights.as_ref(),
            opts.voices.as_ref(),
            opts.runtime.as_ref(),
            opts.espeak.as_ref(),
            opts.espeak_data.as_ref(),
        )?;
        let model = opts.model.clone().unwrap_or_else(|| "af_heart".to_owned());
        let key = vec![
            Value::String(KOKORO_VOICE.to_owned()),
            Value::String(sha256_file(&paths.weights)?),
            Value::String(sha256_file(&paths.voices)?),
            Value::String(model.clone()),
            f64_value(opts.speed)?,
            Value::String(opts.language.clone()),
        ];
        let mut engine = KokoroVoice {
            config: KokoroConfig {
                model_path: paths.weights,
                voices_path: paths.voices,
                runtime_path: paths.runtime,
                espeak_lib_path: paths.espeak,
                espeak_data_path: paths.espeak_data,
                threads: None,
            },
            model: model.clone(),
            speed: opts.speed as f32,
            language: opts.language.clone(),
            engine: None,
        };
        return narrate_with_engine(opts, &key, &model, true, &mut engine);
    }

    Err(StudioError::MissingVoiceSource)
}

/// The provider recorded on a scene: the engine family, its model and a short hash
/// of everything that changes how it sounds.
fn provider_name(cache_key: &[Value], model: &str) -> Result<String, StudioError> {
    let key_json = python_json_dumps(&Value::Array(cache_key.to_vec()))?;
    let short_hash: String = sha256_bytes(key_json.as_bytes()).chars().take(12).collect();
    let prefix = cache_key.first().and_then(Value::as_str).unwrap_or("voice");
    Ok(format!("{prefix}/{model}/{short_hash}"))
}

/// Providers the earlier tools stored for their built-in Windows voice. Those
/// recordings stay, so cues adjusted by hand are not lost. The key held the hash of
/// their voice script, which differs between Unix and Windows line endings.
fn legacy_windows_providers(model: &str) -> Result<Vec<String>, StudioError> {
    [
        "1ea4fe13659532b47466656d20eee7b45a8d7426b140354b1421e02b69e49c39",
        "232119af4a6e64b82dee01acb414de4f6902592d9e1e09d874f0307479c50abe",
    ]
    .into_iter()
    .map(|script| {
        let key = [ADAPTER_VOICE, script, model].map(|part| Value::String(part.to_owned()));
        provider_name(&key, model)
    })
    .collect()
}

pub fn narrate_with_engine(
    opts: &VoiceArgs,
    cache_key: &[Value],
    model: &str,
    expand_english_currency: bool,
    engine: &mut dyn VoiceEngine,
) -> Result<(usize, usize), StudioError> {
    narrate_keeping(opts, cache_key, model, expand_english_currency, &[], engine)
}

/// Like [`narrate_with_engine`], also leaving unchanged lines from `keep` providers.
fn narrate_keeping(
    opts: &VoiceArgs,
    cache_key: &[Value],
    model: &str,
    expand_english_currency: bool,
    keep: &[String],
    engine: &mut dyn VoiceEngine,
) -> Result<(usize, usize), StudioError> {
    if path_exists(&opts.output) {
        return Err(StudioError::VoiceOutputExists);
    }
    if !(1.0..=1.5).contains(&opts.speed) {
        return Err(StudioError::InvalidSpeed);
    }

    let mut project: Value = serde_json::from_str(
        &fs::read_to_string(&opts.input).map_err(StudioError::file(&opts.input))?,
    )
    .map_err(|_| StudioError::InvalidProjectJson)?;
    if project.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(StudioError::UnsupportedProjectVersion);
    }

    let ids: Vec<String> = project
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or(StudioError::InvalidProjectJson)?
        .iter()
        .map(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(StudioError::InvalidProjectJson)
        })
        .collect::<Result<_, _>>()?;

    let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let only: HashSet<String> = match &opts.only {
        Some(raw) => raw.split(',').map(str::to_owned).collect(),
        None => ids.iter().cloned().collect(),
    };
    if id_set.len() != ids.len()
        || only.is_empty()
        || only.iter().any(|id| !id_set.contains(id.as_str()))
    {
        return Err(StudioError::InvalidSceneIds);
    }

    let cache_dir = opts
        .cache
        .clone()
        .unwrap_or_else(|| parent_dir(&opts.input).join(".cache").join("speech"));
    create_private_dir(&cache_dir)?;

    let key_array = Value::Array(cache_key.to_vec());
    let provider = provider_name(cache_key, model)?;
    let apply_currency =
        expand_english_currency && opts.language.to_ascii_lowercase().starts_with("en");

    let (mut generated, mut cached) = (0usize, 0usize);
    let scenes = project
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .ok_or(StudioError::InvalidProjectJson)?;

    for scene_val in scenes.iter_mut() {
        let scene = scene_val
            .as_object_mut()
            .ok_or(StudioError::InvalidProjectJson)?;
        let id = scene
            .get("id")
            .and_then(Value::as_str)
            .ok_or(StudioError::InvalidProjectJson)?
            .to_owned();
        if !only.contains(&id) {
            continue;
        }
        let text = match scene.get("say") {
            Some(Value::String(s)) => s.clone(),
            None | Some(Value::Null) => String::new(),
            Some(_) => return Err(StudioError::InvalidProjectJson),
        };

        if !opts.replace
            && let Some(old) = scene.get("audio").and_then(Value::as_object)
            && !old.is_empty()
        {
            let old_provider = old.get("provider").and_then(Value::as_str);
            let old_text = old.get("text").and_then(Value::as_str);
            if matches!(old_provider, Some("Imported" | "Microphone")) {
                if old_text == Some(text.as_str()) {
                    continue;
                }
                return Err(StudioError::ManualRecordingChanged);
            }
            let current = old_provider
                .is_some_and(|name| name == provider || keep.iter().any(|kept| kept == name));
            if old_text == Some(text.as_str()) && current {
                continue;
            }
        }
        if text.trim().is_empty() {
            return Err(StudioError::MissingNarration(id));
        }

        let mut samples = vec![0u8; LEAD_SILENCE_BYTES];
        let mut cues = Vec::new();
        for raw_line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if stop_requested() {
                return Err(StudioError::Stopped);
            }
            if !cues.is_empty() {
                samples.resize(samples.len() + BEAT_GAP_BYTES, 0);
            }
            cues.push(samples.len() as f64 / f64::from(2 * RATE));

            let spoken = if apply_currency {
                speech_line(raw_line)
            } else {
                raw_line.to_owned()
            };
            let entry_val = Value::Array(vec![key_array.clone(), Value::String(spoken.clone())]);
            let entry_json = python_json_dumps(&entry_val)?;
            let cache_file = cache_dir.join(format!("{}.wav", sha256_bytes(entry_json.as_bytes())));

            let pcm = if cache_file.is_file() {
                cached += 1;
                decode_wav(&fs::read(&cache_file)?)?
            } else {
                let wav = engine.synthesize(&spoken)?;
                let pcm = decode_wav(&wav)?;
                let mut tmp = NamedTempFile::new_in(&cache_dir)?;
                tmp.write_all(&wav)?;
                tmp.persist(&cache_file).map_err(|e| e.error)?;
                generated += 1;
                pcm
            };
            samples.extend_from_slice(&pcm);
        }

        let seconds = samples.len() as f64 / f64::from(2 * RATE);
        if seconds > MAX_SCENE_SECONDS {
            return Err(StudioError::SceneTooLong(id));
        }

        let mut audio = Map::new();
        audio.insert("provider".into(), Value::String(provider.clone()));
        audio.insert("text".into(), Value::String(text));
        audio.insert("seconds".into(), f64_value(seconds)?);
        audio.insert(
            "cues".into(),
            Value::Array(cues.into_iter().map(f64_value).collect::<Result<_, _>>()?),
        );
        audio.insert(
            "data".into(),
            Value::String(format!(
                "data:audio/wav;base64,{}",
                STANDARD.encode(encode_wav(&samples)?)
            )),
        );
        scene.insert("audio".into(), Value::Object(audio));
        println!(
            "{id} {} seconds",
            (seconds * 100.0).round_ties_even() / 100.0
        );
    }

    let rendered =
        serde_json::to_string_pretty(&project).map_err(|_| StudioError::InvalidProjectJson)?;
    write_new_atomic(
        &opts.output,
        rendered.as_bytes(),
        StudioError::VoiceOutputExists,
    )?;
    println!("{generated} generated beats, {cached} reused from cache");
    Ok((generated, cached))
}

struct KokoroVoice {
    config: KokoroConfig,
    model: String,
    speed: f32,
    language: String,
    engine: Option<Kokoro>,
}

impl VoiceEngine for KokoroVoice {
    fn synthesize(&mut self, text: &str) -> Result<Vec<u8>, StudioError> {
        if self.engine.is_none() {
            self.engine = Some(Kokoro::new(self.config.clone())?);
        }
        let engine = self
            .engine
            .as_mut()
            .ok_or(StudioError::NoUsableKokoroSpeech)?;
        let samples = engine.create(text, &self.model, self.speed, &self.language)?;
        kokoro_samples_to_wav(&samples)
    }
}

/// Cut outer silence and quantize Kokoro float32 samples to 24 kHz PCM16 WAV, as versions
/// up to 1.3 did.
pub fn kokoro_samples_to_wav(samples: &[f32]) -> Result<Vec<u8>, StudioError> {
    let first = samples
        .iter()
        .position(|&v| v.abs() > KOKORO_ACTIVE_THRESHOLD);
    let last = samples
        .iter()
        .rposition(|&v| v.abs() > KOKORO_ACTIVE_THRESHOLD);
    let (Some(first), Some(last)) = (first, last) else {
        return Err(StudioError::NoUsableKokoroSpeech);
    };
    let start = first.saturating_sub(KOKORO_LEAD_PAD);
    let end = (last + KOKORO_TAIL_PAD).min(samples.len());
    let active = samples
        .get(start..end)
        .ok_or(StudioError::NoUsableKokoroSpeech)?;
    let mut pcm = Vec::with_capacity(active.len() * 2);
    for &v in active {
        let sample = if v.is_nan() {
            0i16
        } else {
            (v.clamp(-1.0, 1.0) * 32767.0) as i16
        };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    encode_wav(&pcm)
}

/// Match Python's default `json.dumps()` (`separators=(', ', ': ')`, `ensure_ascii=True`)
/// so Kokoro cache keys and provider hashes reuse recordings made with versions up to 1.3.
pub fn python_json_dumps(value: &Value) -> Result<String, StudioError> {
    let mut out = String::new();
    write_python_json(value, &mut out)?;
    Ok(out)
}

fn write_python_json(value: &Value, out: &mut String) -> Result<(), StudioError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let s = serde_json::to_string(n).map_err(|_| StudioError::InvalidProjectJson)?;
            out.push_str(&s);
        }
        Value::String(s) => write_python_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                write_python_json(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                write_python_json_string(k, out);
                out.push_str(": ");
                write_python_json(v, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_python_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) <= 0x7e => out.push(c),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

enum ExternalVoice<'a> {
    Adapter {
        program: PathBuf,
        is_python: bool,
        model: String,
        runner: &'a dyn Runner,
    },
    Windows {
        model: String,
        runner: &'a dyn Runner,
    },
}

impl VoiceEngine for ExternalVoice<'_> {
    fn synthesize(&mut self, text: &str) -> Result<Vec<u8>, StudioError> {
        let folder = tempdir()?;
        let dest = folder.path().join("beat.wav");
        let (runner, spec) = match &*self {
            ExternalVoice::Adapter {
                program,
                is_python,
                model,
                runner,
            } => {
                let mut spec = if *is_python {
                    RunSpec::new(
                        crate::runner::python_program(),
                        crate::args![program, &dest, model],
                    )
                } else {
                    RunSpec::new(program, crate::args![&dest, model])
                };
                spec.stdin = Some(text.as_bytes().to_vec());
                spec.timeout = Some(ADAPTER_TIMEOUT);
                (*runner, spec)
            }
            ExternalVoice::Windows { model, runner } => {
                let mut spec = RunSpec::new(
                    "powershell.exe",
                    crate::args!["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT],
                );
                spec.env = vec![
                    (
                        OsString::from("BRIEF_OUTPUT"),
                        dest.as_os_str().to_os_string(),
                    ),
                    (
                        OsString::from("BRIEF_VOICE"),
                        OsString::from(model.as_str()),
                    ),
                    (OsString::from("BRIEF_LINE"), OsString::from(text)),
                ];
                spec.timeout = Some(WINDOWS_TIMEOUT);
                (*runner, spec)
            }
        };
        runner.run(&spec).map_err(|e| match e {
            StudioError::CommandTimeout => StudioError::AdapterTimeout,
            other => other,
        })?;
        Ok(fs::read(&dest)?)
    }
}

pub fn decode_wav(bytes: &[u8]) -> Result<Vec<u8>, StudioError> {
    let wav =
        hound::WavReader::new(Cursor::new(bytes)).map_err(|_| StudioError::InvalidVoiceWav)?;
    let spec = wav.spec();
    let nframes = wav.len();
    if spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || spec.sample_rate != RATE
        || nframes == 0
        || nframes > MAX_VOICE_SAMPLES
    {
        return Err(StudioError::InvalidVoiceWav);
    }
    let expected = (nframes as usize)
        .checked_mul(2)
        .ok_or(StudioError::InvalidVoiceWav)?;
    let mut raw = Vec::with_capacity(expected);
    for sample in wav.into_samples::<i16>() {
        raw.extend_from_slice(
            &sample
                .map_err(|_| StudioError::EmptyOrTruncatedVoice)?
                .to_le_bytes(),
        );
    }
    if raw.len() != expected || !raw.iter().any(|&b| b != 0) {
        return Err(StudioError::EmptyOrTruncatedVoice);
    }
    Ok(raw)
}

pub fn encode_wav(pcm: &[u8]) -> Result<Vec<u8>, StudioError> {
    let data_len = u32::try_from(pcm.len()).map_err(|_| StudioError::InvalidVoiceWav)?;
    let riff_len = data_len
        .checked_add(36)
        .ok_or(StudioError::InvalidVoiceWav)?;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

fn resolve_adapter(adapter: &Path) -> Result<PathBuf, StudioError> {
    if adapter.is_file() {
        return Ok(fs::canonicalize(adapter)?);
    }
    if adapter.components().count() == 1
        && let Some(found) = adapter.to_str().and_then(find_program_on_path)
    {
        return Ok(fs::canonicalize(found)?);
    }
    Err(StudioError::AdapterNotFound)
}

fn create_private_dir(path: &Path) -> Result<(), StudioError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)?;
    Ok(())
}

pub fn write_new_atomic(
    dest: &Path,
    bytes: &[u8],
    exists_err: StudioError,
) -> Result<(), StudioError> {
    if path_exists(dest) {
        return Err(exists_err);
    }
    let parent = parent_dir(dest);
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist_noclobber(dest).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            exists_err
        } else {
            StudioError::Io(e.error)
        }
    })?;
    Ok(())
}

pub fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub fn sha256_bytes(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn sha256_file(path: &Path) -> Result<String, StudioError> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

fn f64_value(v: f64) -> Result<Value, StudioError> {
    Number::from_f64(v)
        .map(Value::Number)
        .ok_or(StudioError::InvalidProjectJson)
}
