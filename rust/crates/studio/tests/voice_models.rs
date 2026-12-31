//! Compares with earlier recordings. Needs local `models/` and `reference/` folders,
//! which are not part of this repository.
#![cfg(feature = "models")]

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::Parser;
use serde_json::Value;
use studio::runner::SystemRunner;
use studio::voice::{VoiceArgs, decode_wav, run_voice};
use studio::{Cli, dispatch};
use tempfile::tempdir;

fn repo_root() -> Result<PathBuf, &'static str> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or("could not locate workspace root")
}

#[test]
#[ignore = "needs the local models/ and reference/ folders"]
fn studio_voice_matches_reference_voiced_json_and_reuses_old_cache() {
    let root = repo_root().unwrap();
    let models = root.join("models");
    let weights = models.join("model.onnx");
    let voices = models.join("voices.bin");
    let runtime = models.join("libonnxruntime.so");
    let espeak = models.join("libespeak-ng.so");
    let espeak_data = models.join("espeak-ng-data");
    assert!(weights.is_file(), "missing models/model.onnx");
    assert!(voices.is_file(), "missing models/voices.bin");
    assert!(runtime.is_file(), "missing models/libonnxruntime.so");
    assert!(espeak.is_file(), "missing models/libespeak-ng.so");
    assert!(espeak_data.is_dir(), "missing models/espeak-ng-data");

    let input = root.join("reference/project.json");
    let ref_voiced_text = fs::read_to_string(root.join("reference/voiced.json")).unwrap();
    let ref_voiced: Value = serde_json::from_str(&ref_voiced_text).unwrap();

    // 1. Fresh run with empty cache through the full CLI parser + dispatch.
    let dir = tempdir().unwrap();
    let fresh_out = dir.path().join("voiced.json");
    let fresh_cache = dir.path().join("cache");

    let cli = Cli::try_parse_from([
        "brief-studio",
        "voice",
        input.to_str().unwrap(),
        fresh_out.to_str().unwrap(),
        "--weights",
        weights.to_str().unwrap(),
        "--voices",
        voices.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
        "--espeak",
        espeak.to_str().unwrap(),
        "--espeak-data",
        espeak_data.to_str().unwrap(),
        "--cache",
        fresh_cache.to_str().unwrap(),
    ])
    .unwrap();
    dispatch(cli).unwrap();

    let got_text = fs::read_to_string(&fresh_out).unwrap();
    let got_voiced: Value = serde_json::from_str(&got_text).unwrap();

    // Every non-audio field and every audio metadata field must match exactly.
    assert_eq!(got_voiced["version"], ref_voiced["version"]);
    let got_scenes = got_voiced["scenes"].as_array().unwrap();
    let ref_scenes = ref_voiced["scenes"].as_array().unwrap();
    assert_eq!(got_scenes.len(), ref_scenes.len());

    let mut worst_diff = 0i32;
    for (g, r) in got_scenes.iter().zip(ref_scenes.iter()) {
        assert_eq!(g["id"], r["id"]);
        assert_eq!(g["say"], r["say"]);
        assert_eq!(g["audio"]["provider"], r["audio"]["provider"]);
        assert_eq!(g["audio"]["text"], r["audio"]["text"]);
        assert_eq!(g["audio"]["seconds"], r["audio"]["seconds"]);
        assert_eq!(g["audio"]["cues"], r["audio"]["cues"]);

        let g_b64 = g["audio"]["data"]
            .as_str()
            .unwrap()
            .strip_prefix("data:audio/wav;base64,")
            .unwrap();
        let r_b64 = r["audio"]["data"]
            .as_str()
            .unwrap()
            .strip_prefix("data:audio/wav;base64,")
            .unwrap();
        let g_pcm = decode_wav(&STANDARD.decode(g_b64).unwrap()).unwrap();
        let r_pcm = decode_wav(&STANDARD.decode(r_b64).unwrap()).unwrap();
        assert_eq!(g_pcm.len(), r_pcm.len());
        for (&a, &b) in g_pcm
            .as_chunks::<2>()
            .0
            .iter()
            .zip(r_pcm.as_chunks::<2>().0.iter())
        {
            let sa = i16::from_le_bytes(a);
            let sb = i16::from_le_bytes(b);
            worst_diff = worst_diff.max((i32::from(sa) - i32::from(sb)).abs());
        }
    }
    assert_eq!(worst_diff, 0);
    // Exact JSON equality when samples are identical!
    assert_eq!(got_text, ref_voiced_text);

    // 2. Re-run using reference/cache directly: must reuse all 10 beats without generating any.
    let cached_out = dir.path().join("reused.json");
    let (generated, reused) = run_voice(
        &VoiceArgs {
            input,
            output: cached_out.clone(),
            adapter: None,
            windows: false,
            weights: Some(weights),
            voices: Some(voices),
            runtime: Some(runtime),
            espeak: Some(espeak),
            espeak_data: Some(espeak_data),
            model: None,
            language: "en-us".into(),
            speed: 1.045,
            cache: Some(root.join("reference/cache")),
            only: None,
            replace: false,
        },
        &SystemRunner,
    )
    .unwrap();
    assert_eq!((generated, reused), (0, 10));
    assert_eq!(fs::read_to_string(&cached_out).unwrap(), ref_voiced_text);
}
