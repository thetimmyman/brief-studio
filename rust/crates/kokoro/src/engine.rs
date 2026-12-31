use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ort::environment::Environment;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor, TensorElementType, ValueType};

use crate::KokoroError;
use crate::espeak::Espeak;
use crate::tokens::{
    CLAUSE_MARKS, MAX_PHONEME_LENGTH, SENTENCE_MARKS, Vocab, collapse_whitespace, normalize_text,
    pause_after, split_phonemes,
};
use crate::voices::{STYLE_DIM, VoiceStyle, load_voice};

pub const SAMPLE_RATE: u32 = 24_000;
const DEFAULT_SENTENCE_PAUSE: f32 = 0.25;
const DEFAULT_CLAUSE_PAUSE: f32 = 0.1;
const EMBEDDED_CONFIG_KEY: &str = "kokoro_config";

// ONNX Runtime allows only one Environment per process.
static ORT_ENV: Mutex<Option<(PathBuf, Environment)>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct KokoroConfig {
    pub model_path: PathBuf,
    pub voices_path: PathBuf,
    pub runtime_path: PathBuf,
    pub espeak_lib_path: PathBuf,
    pub espeak_data_path: Option<PathBuf>,
    pub threads: Option<usize>,
}

pub struct Kokoro {
    session: Session,
    espeak: Espeak,
    vocab: Vocab,
    voices_path: PathBuf,
    voices: HashMap<String, VoiceStyle>,
    tokens_input: String,
    tokens_dtype: TensorElementType,
    style_dtype: TensorElementType,
    speed_dtype: TensorElementType,
    audio_output: String,
    has_timings: bool,
}

impl Kokoro {
    pub fn new(config: KokoroConfig) -> Result<Self, KokoroError> {
        if let Some(0) = config.threads {
            return Err(KokoroError::InvalidThreadCount);
        }
        if !config.model_path.is_file() {
            return Err(KokoroError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Kokoro model file not found",
            )));
        }
        if !config.voices_path.is_file() {
            return Err(KokoroError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Kokoro voices file not found",
            )));
        }

        let env = init_ort_env(&config.runtime_path)?;
        let mut builder =
            Session::builder(&env).map_err(|_| KokoroError::Onnx("create session builder"))?;
        if let Some(threads) = config.threads {
            builder = builder
                .with_intra_threads(threads)
                .map_err(|_| KokoroError::Onnx("configure session threads"))?;
        }
        let session = builder
            .commit_from_file(&config.model_path)
            .map_err(|_| KokoroError::Onnx("load ONNX model"))?;

        let vocab = embedded_vocab(&session).unwrap_or_default();

        let (tokens_input, tokens_dtype) = find_tokens_input(&session)?;
        let style_dtype = find_input_dtype(&session, "style")?;
        let speed_dtype = find_input_dtype(&session, "speed")?;
        let audio_output = session
            .outputs()
            .first()
            .map(|o| o.name().to_owned())
            .ok_or(KokoroError::ModelSchema("audio"))?;
        let has_timings = session.outputs().iter().any(|o| o.name() == "duration");

        let espeak = Espeak::new(&config.espeak_lib_path, config.espeak_data_path.as_deref())?;

        Ok(Self {
            session,
            espeak,
            vocab,
            voices_path: config.voices_path,
            voices: HashMap::new(),
            tokens_input,
            tokens_dtype,
            style_dtype,
            speed_dtype,
            audio_output,
            has_timings,
        })
    }

    pub fn vocab(&self) -> &Vocab {
        &self.vocab
    }

    /// Phonemize `text` for `lang` and filter to the active model vocabulary.
    pub fn phonemize(&self, text: &str, lang: &str) -> Result<String, KokoroError> {
        let normalized = normalize_text(text);
        if normalized.is_empty() {
            return Ok(String::new());
        }
        let raw = self.espeak.phonemize(normalized, lang)?;
        Ok(self.vocab.filter_phonemes(&raw))
    }

    /// Synthesize speech samples at 24 kHz using Kokoro `create()` defaults
    /// (`trim=true`, `sentence_pause=0.25`, `clause_pause=0.1`, `continuous=false`).
    pub fn create(
        &mut self,
        text: &str,
        voice_name: &str,
        speed: f32,
        lang: &str,
    ) -> Result<Vec<f32>, KokoroError> {
        if !speed.is_finite() || !(0.5..=2.0).contains(&speed) {
            return Err(KokoroError::InvalidSpeed);
        }

        if !self.voices.contains_key(voice_name) {
            let loaded = load_voice(&self.voices_path, voice_name)?;
            self.voices.insert(voice_name.to_owned(), loaded);
        }

        let phonemes = self.phonemize(text, lang)?;
        let collapsed = collapse_whitespace(&phonemes);
        let batched = split_phonemes(&collapsed, MAX_PHONEME_LENGTH);
        if batched.is_empty() {
            return Err(KokoroError::EmptyPhonemes);
        }

        let mut parts: Vec<f32> = Vec::new();
        let mut spoken: Vec<Timing> = Vec::new();
        let last_idx = batched.len() - 1;

        for (idx, batch) in batched.iter().enumerate() {
            let pause = if idx < last_idx {
                pause_after(batch, DEFAULT_SENTENCE_PAUSE, DEFAULT_CLAUSE_PAUSE)
            } else {
                0.0
            };
            let tokens = self.vocab.tokenize(batch, Some(MAX_PHONEME_LENGTH))?;
            if tokens.is_empty() {
                return Err(KokoroError::EmptyPhonemes);
            }

            let style = self
                .voices
                .get(voice_name)
                .and_then(|v| v.row_for_tokens(tokens.len()))
                .ok_or(KokoroError::VoiceNotFound)?
                .to_vec();

            let (raw_audio, duration) = self.infer(&tokens, &style, speed)?;
            let mut edges = duration
                .as_deref()
                .map(|dur| token_edges(dur, raw_audio.len()))
                .map(|all| all.into_iter().skip(1).collect::<Vec<_>>());

            let (trimmed, head, _end) = trim_audio(&raw_audio);
            let trimmed_len = trimmed.len();
            if let Some(ref mut e) = edges {
                for edge in e.iter_mut() {
                    let shifted = edge.saturating_sub(head as i64);
                    *edge = shifted.clamp(0, trimmed_len as i64);
                }
            }

            let offset = parts.len();
            parts.extend_from_slice(trimmed);
            if pause > 0.0 {
                let pad_samples = (f64::from(pause) * f64::from(SAMPLE_RATE)) as usize;
                parts.resize(parts.len() + pad_samples, 0.0);
            }

            if let Some(e) = edges {
                let known = self.vocab.known(batch);
                append_timings(&known, &e, offset, SAMPLE_RATE, &mut spoken);
            }
        }

        if !spoken.is_empty() {
            parts = insert_pauses(
                &parts,
                &spoken,
                SAMPLE_RATE,
                DEFAULT_SENTENCE_PAUSE,
                DEFAULT_CLAUSE_PAUSE,
            );
        }

        Ok(parts)
    }

    fn infer(
        &mut self,
        tokens: &[i64],
        style: &[f32],
        speed: f32,
    ) -> Result<(Vec<f32>, Option<Vec<i64>>), KokoroError> {
        let mut padded = Vec::with_capacity(tokens.len() + 2);
        padded.push(0i64);
        padded.extend_from_slice(tokens);
        padded.push(0i64);

        let tokens_tensor = build_tokens_tensor(&padded, self.tokens_dtype)?;
        let style_tensor = build_style_tensor(style, self.style_dtype)?;
        let speed_tensor = build_speed_tensor(speed, self.speed_dtype)?;

        let inputs: Vec<(&str, SessionInputValue<'_>)> = vec![
            (self.tokens_input.as_str(), tokens_tensor.into()),
            ("style", style_tensor.into()),
            ("speed", speed_tensor.into()),
        ];

        let outputs = self
            .session
            .run(inputs)
            .map_err(|_| KokoroError::Onnx("run inference"))?;

        let audio_val = outputs
            .get(&self.audio_output)
            .ok_or(KokoroError::ModelSchema("audio"))?;
        let (_, audio_slice) = audio_val
            .try_extract_tensor::<f32>()
            .map_err(|_| KokoroError::Onnx("extract audio tensor"))?;
        let audio = audio_slice.to_vec();

        let duration = if self.has_timings {
            let dur_val = outputs
                .get("duration")
                .ok_or(KokoroError::ModelSchema("duration"))?;
            let (_, dur_slice) = dur_val
                .try_extract_tensor::<i64>()
                .map_err(|_| KokoroError::Onnx("extract duration tensor"))?;
            Some(dur_slice.to_vec())
        } else {
            None
        };

        Ok((audio, duration))
    }
}

fn init_ort_env(runtime_path: &Path) -> Result<Environment, KokoroError> {
    let canonical = fs::canonicalize(runtime_path).map_err(|_| KokoroError::RuntimeLoad)?;
    let mut guard = ORT_ENV
        .lock()
        .map_err(|_| KokoroError::Onnx("runtime lock poisoned"))?;
    if let Some((loaded, env)) = guard.as_ref() {
        if *loaded == canonical {
            return Ok(env.clone());
        }
        return Err(KokoroError::RuntimeAlreadyLoaded);
    }
    let env = ort::init_from(&canonical)
        .map_err(|_| KokoroError::RuntimeLoad)?
        .with_name("kokoro")
        .with_telemetry(false)
        .build()
        .map_err(|_| KokoroError::Onnx("initialize ONNX Runtime environment"))?;
    *guard = Some((canonical, env.clone()));
    Ok(env)
}

fn embedded_vocab(session: &Session) -> Option<Vocab> {
    let meta = session.metadata().ok()?;
    let raw = meta.custom(EMBEDDED_CONFIG_KEY)?;
    Vocab::from_config_json(&raw).ok()
}

fn find_tokens_input(session: &Session) -> Result<(String, TensorElementType), KokoroError> {
    for name in ["input_ids", "tokens"] {
        if let Ok(dtype) = find_input_dtype(session, name) {
            return Ok((name.to_owned(), dtype));
        }
    }
    Err(KokoroError::ModelSchema("input_ids/tokens"))
}

fn find_input_dtype(
    session: &Session,
    name: &'static str,
) -> Result<TensorElementType, KokoroError> {
    let outlet = session
        .inputs()
        .iter()
        .find(|i| i.name() == name)
        .ok_or(KokoroError::ModelSchema(name))?;
    match outlet.dtype() {
        ValueType::Tensor { ty, .. } => Ok(*ty),
        _ => Err(KokoroError::ModelSchema(name)),
    }
}

fn build_tokens_tensor(padded: &[i64], dtype: TensorElementType) -> Result<DynValue, KokoroError> {
    let shape = [1usize, padded.len()];
    match dtype {
        TensorElementType::Int64 => Tensor::from_array((shape, padded.to_vec()))
            .map(Tensor::into_dyn)
            .map_err(|_| KokoroError::Onnx("build tokens tensor")),
        TensorElementType::Int32 => {
            let narrowed: Vec<i32> = padded
                .iter()
                .map(|&v| i32::try_from(v).map_err(|_| KokoroError::Onnx("token id overflow")))
                .collect::<Result<_, _>>()?;
            Tensor::from_array((shape, narrowed))
                .map(Tensor::into_dyn)
                .map_err(|_| KokoroError::Onnx("build tokens tensor"))
        }
        _ => Err(KokoroError::ModelSchema("tokens dtype")),
    }
}

fn build_style_tensor(style: &[f32], dtype: TensorElementType) -> Result<DynValue, KokoroError> {
    if style.len() != STYLE_DIM {
        return Err(KokoroError::InvalidNpy("unexpected style vector length"));
    }
    let shape = [1usize, STYLE_DIM];
    match dtype {
        TensorElementType::Float32 => Tensor::from_array((shape, style.to_vec()))
            .map(Tensor::into_dyn)
            .map_err(|_| KokoroError::Onnx("build style tensor")),
        TensorElementType::Float64 => {
            let widened: Vec<f64> = style.iter().map(|&v| f64::from(v)).collect();
            Tensor::from_array((shape, widened))
                .map(Tensor::into_dyn)
                .map_err(|_| KokoroError::Onnx("build style tensor"))
        }
        _ => Err(KokoroError::ModelSchema("style dtype")),
    }
}

fn build_speed_tensor(speed: f32, dtype: TensorElementType) -> Result<DynValue, KokoroError> {
    match dtype {
        TensorElementType::Float32 => Tensor::from_array(([1usize], vec![speed]))
            .map(Tensor::into_dyn)
            .map_err(|_| KokoroError::Onnx("build speed tensor")),
        TensorElementType::Float64 => Tensor::from_array(([1usize], vec![f64::from(speed)]))
            .map(Tensor::into_dyn)
            .map_err(|_| KokoroError::Onnx("build speed tensor")),
        TensorElementType::Int32 => {
            let rounded = (speed.round_ties_even() as i32).max(1);
            Tensor::from_array(([1usize], vec![rounded]))
                .map(Tensor::into_dyn)
                .map_err(|_| KokoroError::Onnx("build speed tensor"))
        }
        TensorElementType::Int64 => {
            let rounded = (speed.round_ties_even() as i64).max(1);
            Tensor::from_array(([1usize], vec![rounded]))
                .map(Tensor::into_dyn)
                .map_err(|_| KokoroError::Onnx("build speed tensor"))
        }
        _ => Err(KokoroError::ModelSchema("speed dtype")),
    }
}

/// Trim leading and trailing silence using librosa's default `trim()` parameters
/// (`top_db=60`, `ref=max`, `frame_length=2048`, `hop_length=512`, `center=true`).
pub(crate) fn trim_audio(y: &[f32]) -> (&[f32], usize, usize) {
    const FRAME_LEN: usize = 2048;
    const HALF_FRAME: usize = FRAME_LEN / 2;
    const HOP_LEN: usize = 512;
    const AMIN_SQ: f64 = 1e-10;
    const TOP_DB: f64 = 60.0;

    let n = y.len();
    let n_frames = n / HOP_LEN + 1;
    let mut rms = Vec::with_capacity(n_frames);
    let mut max_rms = 0.0_f32;

    for j in 0..n_frames {
        let orig_start = (j * HOP_LEN).saturating_sub(HALF_FRAME);
        let orig_end = (j * HOP_LEN + HALF_FRAME).min(n);
        let sum_sq: f32 = y
            .get(orig_start..orig_end)
            .unwrap_or(&[])
            .iter()
            .map(|&s| s * s)
            .sum();
        let val = (sum_sq / FRAME_LEN as f32).sqrt();
        if val > max_rms {
            max_rms = val;
        }
        rms.push(val);
    }

    let ref_sq = f64::from(max_rms) * f64::from(max_rms);
    let ref_db = 10.0 * ref_sq.max(AMIN_SQ).log10();

    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for (j, &r) in rms.iter().enumerate() {
        let power = f64::from(r) * f64::from(r);
        let db = 10.0 * power.max(AMIN_SQ).log10() - ref_db;
        if db > -TOP_DB {
            if first.is_none() {
                first = Some(j);
            }
            last = Some(j);
        }
    }

    match (first, last) {
        (Some(f), Some(l)) => {
            let start = f * HOP_LEN;
            let end = ((l + 1) * HOP_LEN).min(n);
            (y.get(start..end).unwrap_or(&[]), start, end)
        }
        _ => (&[], 0, 0),
    }
}

// --- Timing & pause insertion (only active when the ONNX model exposes a `duration` output) ---

struct Timing {
    phoneme: char,
    end: f64,
}

fn token_edges(duration: &[i64], samples: usize) -> Vec<i64> {
    let mut frames = Vec::with_capacity(duration.len() + 1);
    frames.push(0i64);
    let mut acc = 0i64;
    for &d in duration {
        acc = acc.saturating_add(d);
        frames.push(acc);
    }
    let total = frames.last().copied().unwrap_or(0);
    if total == 0 {
        return vec![0; frames.len()];
    }
    let scale = samples as f64 / total as f64;
    frames
        .into_iter()
        .map(|f| (f as f64 * scale).round_ties_even() as i64)
        .collect()
}

fn append_timings(
    known_phonemes: &str,
    edges: &[i64],
    offset: usize,
    sample_rate: u32,
    out: &mut Vec<Timing>,
) {
    let sr = f64::from(sample_rate);
    for (i, phoneme) in known_phonemes.chars().enumerate() {
        if let Some(&edge_end) = edges.get(i + 1) {
            out.push(Timing {
                phoneme,
                end: (edge_end + offset as i64) as f64 / sr,
            });
        }
    }
}

fn insert_pauses(
    audio: &[f32],
    timings: &[Timing],
    sample_rate: u32,
    sentence: f32,
    clause: f32,
) -> Vec<f32> {
    const QUIET_DB: f64 = -40.0;
    const FRAME_SEC: f64 = 0.01;
    const REACH_SEC: f64 = 0.15;

    if timings.is_empty() || (sentence == 0.0 && clause == 0.0) {
        return audio.to_vec();
    }

    let frame = ((FRAME_SEC * f64::from(sample_rate)) as usize).max(1);
    let n_frames = audio.len() / frame;
    if n_frames == 0 {
        return audio.to_vec();
    }

    let mut loudness = Vec::with_capacity(n_frames);
    let mut max_loud = 0.0_f64;
    for chunk in audio.chunks_exact(frame) {
        let mean_sq = chunk
            .iter()
            .map(|&s| {
                let v = f64::from(s);
                v * v
            })
            .sum::<f64>()
            / frame as f64;
        let rms = mean_sq.sqrt();
        if rms > max_loud {
            max_loud = rms;
        }
        loudness.push(rms);
    }
    let threshold = max_loud * 10.0_f64.powf(QUIET_DB / 20.0);
    let quiet: Vec<bool> = loudness.into_iter().map(|l| l <= threshold).collect();
    let reach = (REACH_SEC / FRAME_SEC) as isize;

    let mut out = Vec::with_capacity(audio.len());
    let mut cut = 0usize;
    let mut modified = false;

    for t in timings {
        let target = if SENTENCE_MARKS.contains(t.phoneme) {
            f64::from(sentence)
        } else if CLAUSE_MARKS.contains(t.phoneme) {
            f64::from(clause)
        } else {
            0.0
        };
        if target == 0.0 {
            continue;
        }
        let at = ((t.end * f64::from(sample_rate)) as isize) / frame as isize;
        let (start, length) = quiet_run_around(&quiet, at, reach);
        let missing = target - (length as f64) * FRAME_SEC;
        if length == 0 || missing <= 0.0 {
            continue;
        }
        let middle = (start + length / 2) * frame;
        if let Some(seg) = audio.get(cut..middle) {
            out.extend_from_slice(seg);
        }
        let pad = (missing * f64::from(sample_rate)) as usize;
        out.resize(out.len() + pad, 0.0);
        cut = middle;
        modified = true;
    }

    if !modified {
        return audio.to_vec();
    }
    if let Some(tail) = audio.get(cut..) {
        out.extend_from_slice(tail);
    }
    out
}

fn quiet_run_around(quiet: &[bool], at: isize, reach: isize) -> (usize, usize) {
    let mut found: Option<usize> = None;
    let len = quiet.len() as isize;
    for dist in 0..=reach {
        for cand in [at - dist, at + dist] {
            if cand >= 0 && cand < len && quiet.get(cand as usize) == Some(&true) {
                found = Some(cand as usize);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some(inside) = found else {
        return (at.max(0) as usize, 0);
    };
    let mut start = inside;
    while start > 0 && quiet.get(start - 1) == Some(&true) {
        start -= 1;
    }
    let mut end = inside;
    while end + 1 < quiet.len() && quiet.get(end + 1) == Some(&true) {
        end += 1;
    }
    (start, end - start + 1)
}

#[cfg(test)]
mod tests {
    use super::{Timing, insert_pauses, token_edges, trim_audio};

    #[test]
    fn trim_audio_handles_empty_and_all_silent_signals() {
        let (empty, s, e) = trim_audio(&[]);
        assert!(empty.is_empty());
        assert_eq!((s, e), (0, 0));

        // Librosa trim with ref=max leaves an all-zero signal untrimmed.
        let zeros = vec![0.0_f32; 4096];
        let (kept, s, e) = trim_audio(&zeros);
        assert_eq!((s, e), (0, 4096));
        assert_eq!(kept.len(), 4096);
    }

    #[test]
    fn trim_audio_strips_leading_and_trailing_silence() {
        let mut signal = vec![0.0_f32; 4096];
        for sample in &mut signal[2048..2560] {
            *sample = 0.5;
        }
        let (trimmed, start, end) = trim_audio(&signal);
        assert!(start > 0);
        assert!(end < signal.len());
        assert_eq!(trimmed, &signal[start..end]);
        assert!(trimmed.iter().any(|&v| v > 0.4));
    }

    #[test]
    fn token_edges_and_insert_pauses_lengthen_short_punctuation_gaps() {
        assert_eq!(token_edges(&[1, 2, 1], 400), vec![0, 100, 300, 400]);

        // 0.4s audio at 24 kHz: speech, 0.05s silence around 0.20s, speech.
        let mut audio = vec![0.5_f32; 9600];
        for sample in &mut audio[4800..6000] {
            *sample = 0.0;
        }
        let timings = vec![Timing {
            phoneme: '.',
            end: 0.22,
        }];
        let out = insert_pauses(&audio, &timings, 24_000, 0.25, 0.1);
        // Existing gap is 5 frames (0.05s); topping up to 0.25s adds 0.20s = 4800 samples.
        assert_eq!(out.len(), audio.len() + 4800);
    }
}
