//! Compares with earlier recordings. Needs local `models/` and `reference/` folders,
//! which are not part of this repository.
#![cfg(feature = "models")]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use kokoro::{
    Espeak, Kokoro, KokoroConfig, KokoroError, MAX_PHONEME_LENGTH, SAMPLE_RATE, Vocab, tokens,
};
use serde_json::Value;

// Expected IPA phonemes, as kokoro-onnx produced them for
// reference/project.json (with the currency amounts in scene b written out).
const EXPECTED_PHONEMES: &[(&str, &str)] = &[
    ("a.1", "ðə kˈaʊnsəl vˈoʊɾᵻd sˈɛvən tə tˈuː ˌɔn tˈuːzdeɪ."),
    (
        "a.2",
        "wˈɜːk ɔnðə bɹˈɪdʒ stˈɑːɹts ɪn mˈɑːɹtʃ, nˌɑːt ɪn mˈeɪ.",
    ),
    (
        "b.1",
        "kˈɔsts ɹˈoʊz baɪ twˈɛlv pɔɪnt fˈaɪv pɚsˈɛnt tə fˈɔːɹ pɔɪnt tˈuː mˈɪliən dˈɑːlɚz ɪn tˈuː θˈaʊzənd twˈɛnti sˈɪks.",
    ),
    ("b.2", "ðæt ɪz ɐbˌaʊt θɹˈiː pɔɪnt nˈaɪn mˈɪliən jˈʊɹɹoʊz."),
    ("c.1", "hˌuː pˈeɪz fɔːɹ ɪt?"),
    ("c.2", r#"dˈɑːktɚ. lˈeɪn sˈɛd: "wiː dˈoʊnt nˈoʊ jˈɛt.""#),
    (
        "d.1",
        "nˈæsɐ ænd ðɪ ˌiːjˈuː sˈaɪnd ðə dˈiːl æt tˈɛn:θˈɜːɾi ˈeɪ.ˈɛm.",
    ),
    ("d.2", "ɹˈiːd ɪɾ æɾ ɛɡzˈæmpəl.ˈɔːɹɡ."),
    (
        "e.1",
        "ðɪs ɪz wˈʌn vˈɛɹi lˈɔŋ sˈɛntəns ðæt ɡoʊz ˌɔn ɐbˌaʊt ðə hˈɑːɹbɚ, ðɪ ˈoʊld fˈɛɹi, ðə nˈuː fˈɛɹi, ðə pˈiːpəl hˌuː jˈuːzd tə wˈeɪt ɪnðə ɹˈeɪn fɚðɪ ˈoʊld fˈɛɹi, ðə kæfˈeɪ ðæt sˈoʊld ðˌɛm kˈɔfi, ðə tˈaɪmteɪbəl nˈoʊbɑːdi kʊd ɹˈiːd, ðə tˈaɪmteɪbəl ðæt ˈɛvɹɪbˌɑːdi kʊd ɹˈiːd, ðə stˈɔːɹm ðæt tˈʊk ðə pˈɪɹ ɪnðɪ ˈɔːɾʌm ʌv ðæt jˈɪɹ, ðɪ ˌɛndʒɪnˈɪɹz hˌuː dɹˈuː ɐ bˈɛɾɚ wˌʌn, ðə mˈeɪɚ hˌuː ˈoʊpənd ɪt twˈaɪs bɪkˈʌz ðə fˈɜːst ɹˈɪbən wʌzðə ɹˈɔŋ kˈʌlɚ, ænd ðə ɡˈʌlz, hˌuː nˈɛvɚ kˈɛɹd ɐbˌaʊt ˌɛni ʌv ɪt ænd ɑːɹ stˈɪl ðɛɹ tədˈeɪ.",
    ),
    ("f.1", "jˈɛs."),
];

fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "could not locate workspace root".to_owned())
}

fn require_model_paths(root: &Path) -> KokoroConfig {
    let models = root.join("models");
    assert!(models.is_dir(), "models/ directory is missing");
    let config = KokoroConfig {
        model_path: models.join("model.onnx"),
        voices_path: models.join("voices.bin"),
        runtime_path: models.join("libonnxruntime.so"),
        espeak_lib_path: models.join("libespeak-ng.so"),
        espeak_data_path: Some(models.join("espeak-ng-data")),
        threads: None,
    };
    assert!(config.model_path.is_file(), "missing models/model.onnx");
    assert!(config.voices_path.is_file(), "missing models/voices.bin");
    assert!(
        config.runtime_path.is_file(),
        "missing models/libonnxruntime.so"
    );
    assert!(
        config.espeak_lib_path.is_file(),
        "missing models/libespeak-ng.so"
    );
    assert!(
        config.espeak_data_path.as_ref().is_some_and(|p| p.is_dir()),
        "missing models/espeak-ng-data"
    );
    config
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

fn py_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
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
    out
}

fn read_pcm16_wav(path: &Path) -> Result<Vec<i16>, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.get(0..4) != Some(b"RIFF".as_slice()) || bytes.get(8..12) != Some(b"WAVE".as_slice()) {
        return Err("invalid WAV header".to_owned());
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = bytes.get(pos..pos + 4).ok_or("truncated chunk id")?;
        let size_bytes: [u8; 4] = bytes
            .get(pos + 4..pos + 8)
            .ok_or("truncated chunk size")?
            .try_into()
            .map_err(|_| "chunk size length")?;
        let size = u32::from_le_bytes(size_bytes) as usize;
        pos += 8;
        if id == b"data" {
            let data = bytes.get(pos..pos + size).ok_or("truncated WAV data")?;
            return Ok(data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| i16::from_le_bytes(c))
                .collect());
        }
        pos += size + (size & 1);
    }
    Err(format!("missing data chunk in {}", path.display()))
}

fn cut_and_quantize(samples: &[f32]) -> Result<Vec<i16>, String> {
    let first = samples
        .iter()
        .position(|&v| v.abs() > 0.006)
        .ok_or("no active samples")?;
    let last = samples
        .iter()
        .rposition(|&v| v.abs() > 0.006)
        .ok_or("no active samples")?;
    let start = first.saturating_sub(1200);
    let end = (last + 1920).min(samples.len());
    Ok(samples
        .get(start..end)
        .ok_or("invalid active slice")?
        .iter()
        .map(|&v| (v.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect())
}

fn spoken_for_reference(line: &str) -> String {
    // The two currency lines, written out, in reference/project.json.
    line.replace("$4.2 million", "4.2 million dollars")
        .replace("€3.9 million", "3.9 million euros")
}

#[test]
#[ignore = "needs the local models/ and reference/ folders"]
fn reference_sentences_match_old_kokoro_and_espeak_lifecycle() {
    let root = repo_root().unwrap();
    let cfg = require_model_paths(&root);

    // 1. Verify espeak single-owner guard, unknown language error, and clean drop/re-init.
    {
        let espeak = Espeak::new(&cfg.espeak_lib_path, cfg.espeak_data_path.as_deref()).unwrap();
        assert!(matches!(
            Espeak::new(&cfg.espeak_lib_path, cfg.espeak_data_path.as_deref()),
            Err(KokoroError::EspeakAlreadyActive)
        ));
        assert!(matches!(
            espeak.phonemize("Hello.", "xx-unknown"),
            Err(KokoroError::UnsupportedLanguage)
        ));
        assert_eq!(espeak.phonemize("   ", "en-us").unwrap(), "");
    }

    // 2. The compiled-in vocabulary gives the expected token ids.
    let vocab = Vocab::default();

    // 3. Initialize Kokoro engine and check schema and empty-text rejection.
    let mut engine = Kokoro::new(cfg.clone()).unwrap();
    assert!(matches!(
        engine.create("   ", "af_heart", 1.045, "en-us"),
        Err(KokoroError::EmptyPhonemes)
    ));

    // 4. Verify cache key matches reference/voiced.json provider hash.
    let weights_sha = sha256_hex(&fs::read(&cfg.model_path).unwrap());
    let voices_sha = sha256_hex(&fs::read(&cfg.voices_path).unwrap());
    let key_json = format!(
        "[{}, {}, {}, {}, 1.045, {}]",
        py_json_string("kokoro-v1"),
        py_json_string(&weights_sha),
        py_json_string(&voices_sha),
        py_json_string("af_heart"),
        py_json_string("en-us"),
    );
    let provider = format!(
        "kokoro-v1/af_heart/{}",
        &sha256_hex(key_json.as_bytes())[..12]
    );
    let voiced: Value =
        serde_json::from_str(&fs::read_to_string(root.join("reference/voiced.json")).unwrap())
            .unwrap();
    assert_eq!(
        provider,
        voiced["scenes"][0]["audio"]["provider"].as_str().unwrap()
    );

    let project: Value =
        serde_json::from_str(&fs::read_to_string(root.join("reference/project.json")).unwrap())
            .unwrap();
    let cache_dir = root.join("reference/cache");

    println!(
        "\n{:<6} {:>7} {:>8} {:>7} {:>9} {:>8} {:>10}",
        "Beat", "Audio_s", "Synth_s", "Tokens", "Samples", "MaxDiff", "MeanDiff"
    );
    println!("{}", "-".repeat(62));

    let mut beat_idx = 0usize;
    for scene in project["scenes"].as_array().unwrap() {
        let scene_id = scene["id"].as_str().unwrap();
        let say = scene["say"].as_str().unwrap();
        for (line_no, raw_line) in say
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .enumerate()
        {
            let beat_label = format!("{scene_id}.{}", line_no + 1);
            let (exp_label, exp_ph) = EXPECTED_PHONEMES[beat_idx];
            assert_eq!(beat_label, exp_label);
            beat_idx += 1;

            let spoken = spoken_for_reference(raw_line);
            let entry_json = format!("[{key_json}, {}]", py_json_string(&spoken));
            let wav_path = cache_dir.join(format!("{}.wav", sha256_hex(entry_json.as_bytes())));
            assert!(
                wav_path.is_file(),
                "expected reference cache file {} for {beat_label}",
                wav_path.display()
            );
            let ref_samples = read_pcm16_wav(&wav_path).unwrap();

            let phonemes = engine.phonemize(&spoken, "en-us").unwrap();
            let collapsed = tokens::collapse_whitespace(&phonemes);
            assert_eq!(collapsed, exp_ph, "phoneme mismatch on {beat_label}");

            let expected_tokens = vocab.tokenize(exp_ph, Some(MAX_PHONEME_LENGTH)).unwrap();
            let actual_tokens = engine
                .vocab()
                .tokenize(&collapsed, Some(MAX_PHONEME_LENGTH))
                .unwrap();
            assert_eq!(
                actual_tokens, expected_tokens,
                "token mismatch on {beat_label}"
            );

            let t0 = Instant::now();
            let raw_audio = engine.create(&spoken, "af_heart", 1.045, "en-us").unwrap();
            let synth_secs = t0.elapsed().as_secs_f64();
            let our_samples = cut_and_quantize(&raw_audio).unwrap();
            let audio_secs = our_samples.len() as f64 / f64::from(SAMPLE_RATE);

            assert_eq!(
                our_samples.len(),
                ref_samples.len(),
                "sample length mismatch on {beat_label}: ours={} ref={}",
                our_samples.len(),
                ref_samples.len()
            );

            let mut max_diff = 0i32;
            let mut sum_diff = 0u64;
            for (&a, &b) in our_samples.iter().zip(ref_samples.iter()) {
                let d = (i32::from(a) - i32::from(b)).abs();
                if d > max_diff {
                    max_diff = d;
                }
                sum_diff += d as u64;
            }
            let mean_diff = sum_diff as f64 / our_samples.len() as f64;
            println!(
                "{:<6} {:>7.3} {:>8.3} {:>7} {:>9} {:>8} {:>10.6}",
                beat_label,
                audio_secs,
                synth_secs,
                actual_tokens.len(),
                our_samples.len(),
                max_diff,
                mean_diff / 32767.0
            );
            assert!(
                max_diff <= 1,
                "max sample diff too large on {beat_label}: {max_diff}"
            );
        }
    }
    assert_eq!(beat_idx, EXPECTED_PHONEMES.len());

    // 5. Verify thread-count option and recreating Kokoro in the same process.
    drop(engine);
    let mut single_thread = Kokoro::new(KokoroConfig {
        threads: Some(1),
        ..cfg
    })
    .unwrap();
    let short = single_thread
        .create("Yes.", "af_heart", 1.045, "en-us")
        .unwrap();
    assert!(!short.is_empty());
}
