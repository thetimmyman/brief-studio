use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use clap::Parser;
use serde_json::{Value, json};
use sha2::Digest;
use tempfile::tempdir;

use crate::error::StudioError;
use crate::finish::{V2Cli, V2Options, changes, finish_with_v2_base, rebuild_in, stamp};
use crate::produce::{ProduceArgs, VoiceMode, produce_with_root, root_for_exe};
use crate::runner::{RunOutput, RunSpec, Runner, failure_tail, tail_chars};
use crate::voice::{
    ADAPTER_VOICE, KOKORO_VOICE, RATE, VoiceArgs, VoiceEngine, WINDOWS_SCRIPT, WINDOWS_VOICE,
    decode_wav, encode_wav, kokoro_samples_to_wav, narrate_with_engine, python_json_dumps,
    resolve_kokoro_paths_in, run_voice, sha256_file,
};
use crate::{Cli, Command};

type HandlerFn = Box<dyn Fn(&RunSpec) -> Result<RunOutput, StudioError> + Send + Sync>;

struct FakeRunner {
    tools: HashSet<String>,
    windows: bool,
    calls: Mutex<Vec<RunSpec>>,
    handler: HandlerFn,
}

impl FakeRunner {
    fn new(
        tools: &[&str],
        handler: impl Fn(&RunSpec) -> Result<RunOutput, StudioError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            tools: tools.iter().map(|s| (*s).to_owned()).collect(),
            windows: false,
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    fn with_windows(mut self, windows: bool) -> Self {
        self.windows = windows;
        self
    }

    fn recorded(&self) -> Vec<RunSpec> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runner for FakeRunner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, StudioError> {
        self.calls.lock().unwrap().push(spec.clone());
        (self.handler)(spec)
    }

    fn has_program(&self, name: &str) -> bool {
        self.tools.contains(name)
    }

    fn is_windows(&self) -> bool {
        self.windows
    }
}

fn non_silent_24k_wav(seconds: f64) -> Vec<u8> {
    let samples = (seconds * f64::from(RATE)).round() as usize;
    let mut pcm = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let v: i16 = if i % 2 == 0 { 1200 } else { -1200 };
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    encode_wav(&pcm).unwrap()
}

fn make_48k_wav(samples: usize) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
    for _ in 0..samples {
        w.write_sample(0i16).unwrap();
    }
    w.finalize().unwrap();
    cursor.into_inner()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_b = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn write_test_packet(dest: &Path, title: &str, say1: &str, say2: &str, extra_body: &str) -> u64 {
    let (s1_sec, s2_sec) = (2.0_f64, 1.5_f64);
    let f1 = ((s1_sec + 0.4) * 30.0).ceil() as u64;
    let f2 = ((s2_sec + 0.4) * 30.0).ceil() as u64;
    let total_frames = f1 + f2;
    let b1: Vec<&str> = say1
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let b2: Vec<&str> = say2
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let project = json!({
        "version": 1,
        "title": title,
        "brand": "Northwind",
        "theme": "Harbor",
        "scenes": [
            {
                "id": "open",
                "layout": "cover",
                "title": "Opening Summary",
                "body": extra_body,
                "say": say1,
                "source": "[1] Field log 2027-06-01.",
                "audio": { "text": say1, "seconds": s1_sec, "provider": "fixture/m/111111111111" }
            },
            {
                "id": "close",
                "layout": "decision",
                "title": "Closing Decision",
                "body": "Approve plan",
                "say": say2,
                "source": "",
                "audio": { "text": say2, "seconds": s2_sec, "provider": "fixture/m/111111111111" }
            }
        ]
    });
    let timeline = json!({
        "title": title,
        "fps": 30,
        "frames": total_frames,
        "total": total_frames as f64 / 30.0,
        "scenes": [
            {
                "id": "open",
                "frame": 0,
                "start": 0.0,
                "frames": f1,
                "dur": f1 as f64 / 30.0,
                "estimated": false,
                "beats": b1.iter().map(|t| json!({"text": t})).collect::<Vec<_>>()
            },
            {
                "id": "close",
                "frame": f1,
                "start": f1 as f64 / 30.0,
                "frames": f2,
                "dur": f2 as f64 / 30.0,
                "estimated": false,
                "beats": b2.iter().map(|t| json!({"text": t})).collect::<Vec<_>>()
            }
        ]
    });
    let script = json!({
        "title": title,
        "scenes": [
            { "id": "open", "beats": b1.iter().map(|t| json!({"say": t, "gap": 0.38})).collect::<Vec<_>>() },
            { "id": "close", "beats": b2.iter().map(|t| json!({"say": t, "gap": 0.38})).collect::<Vec<_>>() }
        ]
    });

    let slide1 = concat!(
        r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>"#,
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
        r#"<p:txBody><a:p><a:r><a:t>Opening Summary</a:t></a:r></a:p></p:txBody></p:sp>"#,
        r#"</p:spTree></p:cSld></p:sld>"#,
    );
    let slide2 = concat!(
        r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>"#,
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
        r#"<p:txBody><a:p><a:r><a:t>Closing Decision</a:t></a:r></a:p></p:txBody></p:sp>"#,
        r#"</p:spTree></p:cSld></p:sld>"#,
    );
    let make_notes = |lines: &[&str], src: &str| {
        let mut s = String::from(r#"<p:notes xmlns:p="urn:p" xmlns:a="urn:a">"#);
        for line in lines {
            s.push_str(&format!(
                r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>{line}</a:t></a:r></a:p>"#
            ));
        }
        if !src.is_empty() {
            s.push_str(&format!(
                r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>{src}</a:t></a:r></a:p>"#
            ));
        }
        s.push_str("</p:notes>");
        s
    };
    let notes1 = make_notes(&b1, "[1] Field log 2027-06-01.");
    let notes2 = make_notes(&b2, "");
    let pptx = zip_bytes(&[
        ("ppt/slides/slide1.xml", slide1.as_bytes()),
        ("ppt/slides/slide2.xml", slide2.as_bytes()),
        ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
        ("ppt/notesSlides/notesSlide2.xml", notes2.as_bytes()),
    ]);

    let wav = make_48k_wav((total_frames * 1600) as usize);
    let proj_b = serde_json::to_vec_pretty(&project).unwrap();
    let time_b = serde_json::to_vec_pretty(&timeline).unwrap();
    let script_b = serde_json::to_vec_pretty(&script).unwrap();

    let packet = zip_bytes(&[
        ("project.brief.json", &proj_b),
        ("slides.pptx", &pptx),
        ("brief.html", b"<html></html>"),
        ("brief.md", b"# Brief\n"),
        ("narration.txt", b"Narration\n"),
        ("review.md", b"# Review\n"),
        ("script.json", &script_b),
        ("build/timeline.json", &time_b),
        ("build/narration.wav", &wav),
        ("preview.mp4", b"fake-preview-mp4"),
    ]);
    fs::write(dest, packet).unwrap();
    total_frames
}

fn fake_media_runner(frames: u64, total_secs: f64, final_lufs: f64, final_peak: f64) -> FakeRunner {
    FakeRunner::new(&["ffmpeg", "ffprobe", "git", "v2", "node"], move |spec| {
        let prog = spec.program.to_string_lossy();
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        if prog == "ffprobe" {
            let target = args.last().map(String::as_str).unwrap_or("");
            if target.ends_with("preview.mp4") {
                return Ok(RunOutput {
                    stdout: json!({
                        "streams": [{
                            "codec_type": "video",
                            "codec_name": "h264",
                            "width": 1920,
                            "height": 1080,
                            "nb_frames": frames.to_string()
                        }]
                    })
                    .to_string(),
                    stderr: String::new(),
                });
            }
            return Ok(RunOutput {
                stdout: json!({
                    "streams": [
                        {
                            "codec_type": "video",
                            "codec_name": "h264",
                            "width": 1920,
                            "height": 1080,
                            "pix_fmt": "yuv420p",
                            "avg_frame_rate": "30/1",
                            "nb_frames": frames.to_string(),
                            "duration": format!("{total_secs:.6}")
                        },
                        {
                            "codec_type": "audio",
                            "codec_name": "aac",
                            "sample_rate": "48000",
                            "duration": format!("{total_secs:.6}")
                        }
                    ]
                })
                .to_string(),
                stderr: String::new(),
            });
        }

        if prog == "ffmpeg" {
            if args.iter().any(|a| a.contains("print_format=json")) {
                return Ok(RunOutput {
                    stdout: String::new(),
                    stderr: "[Parsed_loudnorm_0]\n{\n  \"input_i\": \"-18.40\",\n  \"input_tp\": \"-3.10\",\n  \"input_lra\": \"6.20\",\n  \"input_thresh\": \"-29.00\",\n  \"target_offset\": \"0.45\"\n}\ntrailing".into(),
                });
            }
            if args.iter().any(|a| a.contains("ebur128=peak=true")) {
                let (lufs, peak) = if args.iter().any(|a| a == "-vn") {
                    (final_lufs, final_peak)
                } else {
                    (-17.2, -2.1)
                };
                return Ok(RunOutput {
                    stdout: String::new(),
                    stderr: format!(
                        "Summary:\n  I:         {lufs:.1} LUFS\n  Peak:      {peak:.1} dBFS\n"
                    ),
                });
            }
            if args.iter().any(|a| a == "libx264") {
                fs::write(args.last().unwrap(), b"fake-master-mp4").unwrap();
                return Ok(RunOutput::default());
            }
            if args.iter().any(|a| a == "-frames:v") {
                fs::write(args.last().unwrap(), b"PNG-FRAME").unwrap();
                return Ok(RunOutput::default());
            }
        }

        if prog == "v2" {
            let cwd = spec.cwd.as_ref().unwrap();
            if args.first().map(String::as_str) == Some("init") {
                fs::create_dir_all(cwd.join(".v2")).unwrap();
                fs::write(
                    cwd.join(".v2/config.json"),
                    serde_json::to_string_pretty(&json!({ "keep_setting": 7 })).unwrap(),
                )
                .unwrap();
            }
            return Ok(RunOutput {
                stdout: "v2 ok\n".into(),
                stderr: String::new(),
            });
        }

        if prog == "git" {
            return Ok(RunOutput::default());
        }

        Err(StudioError::CommandFailed {
            tail: format!("unexpected command: {prog} {args:?}"),
        })
    })
}

fn default_produce(project: PathBuf, output: PathBuf) -> ProduceArgs {
    ProduceArgs {
        project,
        output,
        editor: None,
        review: false,
        voice: None,
        adapter: None,
        speaker: None,
        weights: None,
        voices: None,
        runtime: None,
        espeak: None,
        espeak_data: None,
        speed: 1.0,
        only: None,
        cache: None,
        v2: V2Cli::default(),
    }
}

#[test]
fn runner_tail_keeps_last_1000_chars_utf8_safe_and_handles_empty() {
    assert_eq!(failure_tail(""), "Command failed. Check the output above.");
    let combined = format!("{}{}", "é".repeat(500), "x".repeat(1000));
    let tailed = tail_chars(&combined, 1000);
    assert_eq!(tailed.chars().count(), 1000);
    assert_eq!(tailed, "x".repeat(1000));
}

#[test]
fn system_runner_executes_programs_and_enforces_timeout() {
    let sys = crate::runner::SystemRunner;
    if sys.has_program("true") {
        assert!(sys.run(&RunSpec::new("true", vec![])).is_ok());
    }
    if sys.has_program("false") {
        let err = sys.run(&RunSpec::new("false", vec![])).err().unwrap();
        assert!(matches!(err, StudioError::CommandFailed { .. }));
    }
    if sys.has_program("sleep") {
        let mut spec = RunSpec::new("sleep", crate::args!["5"]);
        spec.timeout = Some(Duration::from_millis(50));
        let err = sys.run(&spec).err().unwrap();
        assert!(matches!(err, StudioError::CommandTimeout));
    }
}

#[test]
fn voice_reuses_cached_beats_keeps_manual_recordings_and_preserves_json_formatting() {
    let dir = tempdir().unwrap();
    let adapter = dir.path().join("synth_bin");
    fs::write(&adapter, b"binary-adapter-bytes").unwrap();

    let raw_in = r#"{
  "version": 1,
  "theme": "Harbor",
  "title": "River Crossing",
  "custom_top": 1.00,
  "extra_exp": 1e+3,
  "big_exact": 99999999999999999999999999,
  "scenes": [
    {
      "layout": "cover",
      "id": "s1",
      "title": "First",
      "say": "One line.",
      "source": "",
      "metric_exact": 42.50
    },
    {
      "id": "s2",
      "layout": "decision",
      "title": "Second",
      "say": "Keep this.\nEdit this.",
      "source": ""
    }
  ]
}"#;
    let in_path = dir.path().join("in.json");
    let out1 = dir.path().join("out1.json");
    fs::write(&in_path, raw_in).unwrap();

    let runner = FakeRunner::new(&[], |spec| {
        fs::write(&spec.args[0], non_silent_24k_wav(1.0)).unwrap();
        Ok(RunOutput::default())
    });

    let opts1 = VoiceArgs {
        input: in_path,
        output: out1.clone(),
        adapter: Some(adapter.clone()),
        windows: false,
        weights: None,
        voices: None,
        runtime: None,
        espeak: None,
        espeak_data: None,
        model: Some("fixture".into()),
        language: "en-us".into(),
        speed: 1.045,
        cache: None,
        only: None,
        replace: false,
    };
    assert_eq!(run_voice(&opts1, &runner).unwrap(), (3, 0));

    let calls = runner.recorded();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        PathBuf::from(&calls[0].program),
        fs::canonicalize(&adapter).unwrap()
    );
    assert_eq!(calls[0].args[1], "fixture");
    assert_eq!(calls[0].stdin.as_deref(), Some(b"One line.".as_slice()));
    assert_eq!(calls[0].timeout, Some(Duration::from_secs(180)));

    let out1_text = fs::read_to_string(&out1).unwrap();
    assert!(out1_text.find("\"theme\"").unwrap() < out1_text.find("\"title\"").unwrap());
    assert!(out1_text.contains("\"custom_top\": 1.00"));
    assert!(out1_text.contains("\"extra_exp\": 1e+3"));
    assert!(out1_text.contains("\"big_exact\": 99999999999999999999999999"));
    assert!(out1_text.contains("\"metric_exact\": 42.50"));

    let mut p: Value = serde_json::from_str(&out1_text).unwrap();
    let cues = p["scenes"][1]["audio"]["cues"].as_array().unwrap();
    assert_eq!(cues.len(), 2);
    assert!(cues[1].as_f64().unwrap() > 1.0);

    p["scenes"][0]["audio"]["provider"] = json!("Imported");
    p["scenes"][1]["say"] = json!("Keep this.\nEdit this. Change.");
    let in2 = dir.path().join("in2.json");
    let out2 = dir.path().join("out2.json");
    fs::write(&in2, serde_json::to_string_pretty(&p).unwrap()).unwrap();

    let opts2 = VoiceArgs {
        input: in2,
        output: out2.clone(),
        ..opts1
    };
    assert_eq!(run_voice(&opts2, &runner).unwrap(), (1, 1));
    assert_eq!(runner.recorded().len(), 4);

    let q: Value = serde_json::from_str(&fs::read_to_string(&out2).unwrap()).unwrap();
    assert_eq!(q["scenes"][0], p["scenes"][0]);
    assert_eq!(q["scenes"][1]["audio"]["text"], p["scenes"][1]["say"]);
    let provider = q["scenes"][1]["audio"]["provider"].as_str().unwrap();
    assert!(provider.starts_with("python-v1/fixture/"), "{provider}");
}

/// A recording of a family that the library does not know is locked there.
#[test]
fn library_can_replace_every_generated_voice() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../library/assets/narration.js");
    let script = fs::read_to_string(script).unwrap();
    let (_, rest) = script.split_once("/^(").unwrap();
    let (families, _) = rest.split_once(")-v1").unwrap();
    let mut known: Vec<String> = families
        .split('|')
        .map(|name| format!("{name}-v1"))
        .collect();
    known.sort();
    assert_eq!(known, [KOKORO_VOICE, ADAPTER_VOICE, WINDOWS_VOICE]);
}

#[test]
fn voice_py_adapter_runs_through_python3() {
    let dir = tempdir().unwrap();
    let py_adapter = dir.path().join("custom.py");
    fs::write(&py_adapter, b"# placeholder").unwrap();
    let in_path = dir.path().join("in.json");
    fs::write(
        &in_path,
        json!({ "version": 1, "scenes": [{ "id": "a", "say": "Hello world." }] }).to_string(),
    )
    .unwrap();

    let runner = FakeRunner::new(&[], |spec| {
        fs::write(&spec.args[1], non_silent_24k_wav(0.5)).unwrap();
        Ok(RunOutput::default())
    });

    run_voice(
        &VoiceArgs {
            input: in_path,
            output: dir.path().join("out.json"),
            adapter: Some(py_adapter.clone()),
            windows: false,
            weights: None,
            voices: None,
            runtime: None,
            espeak: None,
            espeak_data: None,
            model: Some("speaker-1".into()),
            language: "en-us".into(),
            speed: 1.0,
            cache: None,
            only: None,
            replace: false,
        },
        &runner,
    )
    .unwrap();
    let calls = runner.recorded();
    assert_eq!(calls[0].program, "python3");
    assert_eq!(
        PathBuf::from(&calls[0].args[0]),
        fs::canonicalize(&py_adapter).unwrap()
    );
    assert_eq!(calls[0].args[2], "speaker-1");
    assert_eq!(calls[0].timeout, Some(Duration::from_secs(180)));
}

#[test]
fn voice_windows_runs_powershell_with_env_and_rejects_non_windows() {
    let dir = tempdir().unwrap();
    let in_path = dir.path().join("in.json");
    fs::write(
        &in_path,
        json!({ "version": 1, "scenes": [{ "id": "s1", "say": "Check env." }] }).to_string(),
    )
    .unwrap();

    let opts = VoiceArgs {
        input: in_path,
        output: dir.path().join("out.json"),
        adapter: None,
        windows: true,
        weights: None,
        voices: None,
        runtime: None,
        espeak: None,
        espeak_data: None,
        model: None,
        language: "en-us".into(),
        speed: 1.045,
        cache: None,
        only: None,
        replace: false,
    };

    let linux = FakeRunner::new(&[], |_| Ok(RunOutput::default())).with_windows(false);
    assert!(matches!(
        run_voice(&opts, &linux),
        Err(StudioError::WindowsOnly)
    ));

    let win = FakeRunner::new(&[], |spec| {
        let env_map: HashMap<String, String> = spec
            .env
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        fs::write(&env_map["BRIEF_OUTPUT"], non_silent_24k_wav(0.5)).unwrap();
        Ok(RunOutput::default())
    })
    .with_windows(true);

    run_voice(&opts, &win).unwrap();
    let calls = win.recorded();
    assert_eq!(calls[0].program, "powershell.exe");
    assert_eq!(
        calls[0].args,
        vec!["-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT]
    );
    assert_eq!(calls[0].timeout, Some(Duration::from_secs(120)));
    let env_map: HashMap<String, String> = calls[0]
        .env
        .iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert_eq!(env_map["BRIEF_VOICE"], "default");
    assert_eq!(env_map["BRIEF_LINE"], "Check env.");
}

#[test]
fn voice_kokoro_missing_flags_name_each_path_and_engine_expands_english_currency() {
    let dir = tempdir().unwrap();
    let in_path = dir.path().join("in.json");
    let out_en = dir.path().join("out_en.json");
    let out_fr = dir.path().join("out_fr.json");
    fs::write(
        &in_path,
        json!({ "version": 1, "scenes": [{ "id": "s1", "say": "Cost is $61,000." }] }).to_string(),
    )
    .unwrap();

    let fake_weights = dir.path().join("model.onnx");
    let fake_voices = dir.path().join("voices.bin");
    let fake_runtime = dir.path().join("libonnxruntime.so");
    let fake_espeak = dir.path().join("libespeak-ng.so");
    let fake_data = dir.path().join("espeak-ng-data");
    fs::write(&fake_weights, b"w").unwrap();
    fs::write(&fake_voices, b"v").unwrap();
    fs::write(&fake_runtime, b"r").unwrap();
    fs::write(&fake_espeak, b"e").unwrap();
    fs::create_dir(&fake_data).unwrap();

    let dummy = FakeRunner::new(&[], |_| Ok(RunOutput::default()));
    let full = VoiceArgs {
        input: in_path,
        output: out_en.clone(),
        adapter: None,
        windows: false,
        weights: Some(fake_weights),
        voices: Some(fake_voices),
        runtime: Some(fake_runtime),
        espeak: Some(fake_espeak),
        espeak_data: Some(fake_data),
        model: Some("am_michael".into()),
        language: "en-us".into(),
        speed: 1.0,
        cache: None,
        only: None,
        replace: false,
    };

    // Each missing required Kokoro path reports one plain sentence naming the missing flag and env var.
    let missing_cases = [
        (
            VoiceArgs {
                weights: None,
                ..full.clone()
            },
            "--weights",
            "KOKORO_MODEL",
        ),
        (
            VoiceArgs {
                voices: None,
                ..full.clone()
            },
            "--voices",
            "KOKORO_VOICES",
        ),
        (
            VoiceArgs {
                runtime: None,
                ..full.clone()
            },
            "--runtime",
            "KOKORO_RUNTIME",
        ),
    ];
    for (opts, flag, env_name) in missing_cases {
        let msg = run_voice(&opts, &dummy).unwrap_err().to_string();
        assert!(msg.contains(flag), "expected {flag} in {msg:?}");
        assert!(msg.contains(env_name), "expected {env_name} in {msg:?}");
        assert!(!msg.contains('\n'), "expected one plain sentence: {msg:?}");
    }

    // Missing espeak-ng on an empty fake system tree names install commands and settings;
    // explicit paths override discovered ones and fail instead of falling back when absent.
    let fake_root = tempdir().unwrap();
    let espeak_missing = resolve_kokoro_paths_in(
        full.weights.as_ref(),
        full.voices.as_ref(),
        full.runtime.as_ref(),
        None,
        None,
        kokoro::Platform::Linux,
        Some(fake_root.path()),
    )
    .unwrap_err()
    .to_string();
    assert!(espeak_missing.contains("espeak-ng"), "msg={espeak_missing}");
    assert!(espeak_missing.contains("--espeak"), "msg={espeak_missing}");
    assert!(
        espeak_missing.contains("KOKORO_ESPEAK"),
        "msg={espeak_missing}"
    );

    let sys_lib = fake_root
        .path()
        .join("usr/lib/x86_64-linux-gnu/libespeak-ng.so.1");
    let sys_data = fake_root
        .path()
        .join("usr/lib/x86_64-linux-gnu/espeak-ng-data");
    fs::create_dir_all(&sys_data).unwrap();
    fs::write(&sys_lib, b"sys").unwrap();
    fs::write(sys_data.join("phontab"), b"ph").unwrap();

    let auto = resolve_kokoro_paths_in(
        full.weights.as_ref(),
        full.voices.as_ref(),
        full.runtime.as_ref(),
        None,
        None,
        kokoro::Platform::Linux,
        Some(fake_root.path()),
    )
    .unwrap();
    assert_eq!(auto.espeak, sys_lib);
    assert_eq!(auto.espeak_data, Some(sys_data));

    let missing_explicit = resolve_kokoro_paths_in(
        full.weights.as_ref(),
        full.voices.as_ref(),
        full.runtime.as_ref(),
        Some(&dir.path().join("missing-espeak.so")),
        None,
        kokoro::Platform::Linux,
        Some(fake_root.path()),
    )
    .unwrap_err()
    .to_string();
    assert!(missing_explicit.contains("--espeak"));

    let missing_explicit_data = resolve_kokoro_paths_in(
        full.weights.as_ref(),
        full.voices.as_ref(),
        full.runtime.as_ref(),
        None,
        Some(&dir.path().join("missing-data")),
        kokoro::Platform::Linux,
        Some(fake_root.path()),
    )
    .unwrap_err()
    .to_string();
    assert!(missing_explicit_data.contains("--espeak-data"));

    // Missing file on disk also names the specific flag cleanly.
    let not_found = run_voice(
        &VoiceArgs {
            runtime: Some(dir.path().join("nope.so")),
            ..full.clone()
        },
        &dummy,
    )
    .unwrap_err()
    .to_string();
    assert!(not_found.contains("--runtime"));

    struct MockKokoro(Vec<String>);
    impl VoiceEngine for MockKokoro {
        fn synthesize(&mut self, text: &str) -> Result<Vec<u8>, StudioError> {
            self.0.push(text.to_owned());
            Ok(non_silent_24k_wav(0.4))
        }
    }

    let mut eng_en = MockKokoro(Vec::new());
    narrate_with_engine(
        &full,
        &[json!("kokoro-v1"), json!("m")],
        "am_michael",
        true,
        &mut eng_en,
    )
    .unwrap();
    assert_eq!(eng_en.0, vec!["Cost is 61,000 dollars."]);
    let saved: Value = serde_json::from_str(&fs::read_to_string(&out_en).unwrap()).unwrap();
    assert_eq!(saved["scenes"][0]["say"], "Cost is $61,000.");

    let fr_opts = VoiceArgs {
        output: out_fr,
        language: "fr-fr".into(),
        ..full
    };
    let mut eng_fr = MockKokoro(Vec::new());
    narrate_with_engine(
        &fr_opts,
        &[json!("kokoro-v1"), json!("m")],
        "am_michael",
        true,
        &mut eng_fr,
    )
    .unwrap();
    assert_eq!(eng_fr.0, vec!["Cost is $61,000."]);
}

#[test]
fn python_json_dumps_and_kokoro_silence_cut_match_old_voice_py() {
    let payload = json!([["kokoro-v1", "af_heart", 1.045, "en-us"], "café €3.9"]);
    assert_eq!(
        python_json_dumps(&payload).unwrap(),
        r#"[["kokoro-v1", "af_heart", 1.045, "en-us"], "caf\u00e9 \u20ac3.9"]"#
    );

    // Silence below 0.006 is rejected.
    assert!(matches!(
        kokoro_samples_to_wav(&vec![0.005_f32; 4000]),
        Err(StudioError::NoUsableKokoroSpeech)
    ));

    // Active region padded by 1200 before and 1920 after (clamped to slice length).
    let mut samples = vec![0.0_f32; 10_000];
    samples[3000] = 0.5;
    samples[4000] = -0.5;
    let wav = kokoro_samples_to_wav(&samples).unwrap();
    let pcm = decode_wav(&wav).unwrap();
    // [3000 - 1200 .. 4000 + 1920] = 1800..5920 => 4120 samples = 8240 bytes.
    assert_eq!(pcm.len(), 4120 * 2);
}

#[test]
fn voice_checks_output_exists_speed_manual_change_empty_long_and_wav_edges() {
    let dir = tempdir().unwrap();
    let in_path = dir.path().join("in.json");
    let existing = dir.path().join("existing.json");
    fs::write(&existing, "{}").unwrap();
    fs::write(
        &in_path,
        json!({
            "version": 1,
            "scenes": [{
                "id": "s1",
                "say": "Edited line.",
                "audio": { "provider": "Microphone", "text": "Original line." }
            }]
        })
        .to_string(),
    )
    .unwrap();

    struct StubEngine(f64);
    impl VoiceEngine for StubEngine {
        fn synthesize(&mut self, _: &str) -> Result<Vec<u8>, StudioError> {
            Ok(non_silent_24k_wav(self.0))
        }
    }

    let base = VoiceArgs {
        input: in_path,
        output: existing,
        adapter: None,
        windows: false,
        weights: None,
        voices: None,
        runtime: None,
        espeak: None,
        espeak_data: None,
        model: Some("m".into()),
        language: "en-us".into(),
        speed: 1.0,
        cache: None,
        only: None,
        replace: false,
    };
    assert!(matches!(
        narrate_with_engine(&base, &[json!("k")], "m", false, &mut StubEngine(0.5)),
        Err(StudioError::VoiceOutputExists)
    ));
    assert!(matches!(
        narrate_with_engine(
            &VoiceArgs {
                output: dir.path().join("o1.json"),
                speed: 0.99,
                ..base.clone()
            },
            &[json!("k")],
            "m",
            false,
            &mut StubEngine(0.5)
        ),
        Err(StudioError::InvalidSpeed)
    ));
    assert!(matches!(
        narrate_with_engine(
            &VoiceArgs {
                output: dir.path().join("o2.json"),
                speed: 1.51,
                ..base.clone()
            },
            &[json!("k")],
            "m",
            false,
            &mut StubEngine(0.5)
        ),
        Err(StudioError::InvalidSpeed)
    ));
    assert!(matches!(
        narrate_with_engine(
            &VoiceArgs {
                output: dir.path().join("o3.json"),
                ..base.clone()
            },
            &[json!("k")],
            "m",
            false,
            &mut StubEngine(0.5)
        ),
        Err(StudioError::ManualRecordingChanged)
    ));
    assert!(
        narrate_with_engine(
            &VoiceArgs {
                output: dir.path().join("o4.json"),
                only: Some("s1".into()),
                replace: true,
                ..base.clone()
            },
            &[json!("k")],
            "m",
            false,
            &mut StubEngine(0.5)
        )
        .is_ok()
    );

    // Empty narration rejected; > 180s combined scene rejected.
    let empty_in = dir.path().join("empty.json");
    fs::write(
        &empty_in,
        json!({ "version": 1, "scenes": [{ "id": "s1", "say": "   " }] }).to_string(),
    )
    .unwrap();
    assert!(matches!(
        narrate_with_engine(
            &VoiceArgs {
                input: empty_in,
                output: dir.path().join("o5.json"),
                ..base.clone()
            },
            &[json!("k")],
            "m",
            false,
            &mut StubEngine(0.5)
        ),
        Err(StudioError::MissingNarration(_))
    ));

    let long_in = dir.path().join("long.json");
    fs::write(
        &long_in,
        json!({ "version": 1, "scenes": [{ "id": "s1", "say": "A.\nB." }] }).to_string(),
    )
    .unwrap();
    assert!(matches!(
        narrate_with_engine(
            &VoiceArgs {
                input: long_in,
                output: dir.path().join("o6.json"),
                ..base
            },
            &[json!("k2")],
            "m",
            false,
            &mut StubEngine(91.0)
        ),
        Err(StudioError::SceneTooLong(_))
    ));

    let silent = encode_wav(&vec![0u8; 4800]).unwrap();
    assert!(matches!(
        decode_wav(&silent),
        Err(StudioError::EmptyOrTruncatedVoice)
    ));
    assert!(matches!(
        decode_wav(&make_48k_wav(1000)),
        Err(StudioError::InvalidVoiceWav)
    ));
    let mut trunc = non_silent_24k_wav(0.2);
    trunc.truncate(60);
    assert!(matches!(
        decode_wav(&trunc),
        Err(StudioError::EmptyOrTruncatedVoice)
    ));
}

#[test]
fn finish_records_exact_ffmpeg_arguments_and_writes_qa_and_frames() {
    let dir = tempdir().unwrap();
    let packet_path = dir.path().join("production.zip");
    let out_dir = dir.path().join("cut-01");
    let frames = write_test_packet(
        &packet_path,
        "Harbor Review",
        "First beat.\nSecond beat.",
        "Closing beat.",
        "Initial body",
    );
    let total = frames as f64 / 30.0;
    let runner = fake_media_runner(frames, total, -16.0, -2.0);

    finish_with_v2_base(&packet_path, &out_dir, None, None, &runner).unwrap();

    assert!(out_dir.join("final.mp4").is_file());
    assert!(out_dir.join("frames/01.png").is_file());
    assert!(out_dir.join("frames/02.png").is_file());
    let qa: Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("qa.json")).unwrap()).unwrap();
    assert_eq!(qa["frames"], frames);
    assert_eq!(qa["lufs"], -16.0);
    assert_eq!(qa["peak_dbtp"], -2.0);
    assert_eq!(qa["video"], "H.264 1920x1080p30");
    assert_eq!(qa["audio"], "AAC 48000 Hz");
    assert_eq!(qa["review_frames"].as_array().unwrap().len(), 2);
    assert_eq!(
        qa["sha256"],
        sha256_file(&out_dir.join("final.mp4")).unwrap()
    );

    let calls = runner.recorded();
    assert_eq!(calls.len(), 8);

    let pass1: Vec<String> = calls[1]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(pass1.contains(&"loudnorm=I=-16:TP=-2.5:LRA=11:print_format=json".to_owned()));

    let encode: Vec<String> = calls[3]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(calls[3].timeout, Some(Duration::from_secs(180)));
    for required in [
        "-nostdin",
        "-xerror",
        "-map_metadata",
        "-1",
        "scale=in_range=auto:out_range=tv,format=yuv420p",
        "libx264",
        "fast",
        "16",
        "30",
        "48000",
        "aac",
        "-aac_coder",
        "twoloop",
        "192k",
        "+faststart",
    ] {
        assert!(encode.contains(&required.to_owned()), "missing {required}");
    }
    let af_idx = encode.iter().position(|a| a == "-af").unwrap();
    let expected_samples = frames * 1600;
    let af = &encode[af_idx + 1];
    assert!(af.contains(
        "loudnorm=I=-16:TP=-2.5:LRA=11:measured_i=-18.4:measured_tp=-3.1:measured_lra=6.2:measured_thresh=-29:offset=0.45,aresample=48000"
    ));
    assert!(af.contains(
        ",volume=1.20dB,alimiter=limit=0.76:level=disabled:attack=3:release=40:latency=1"
    ));
    assert!(af.ends_with(&format!(
        ",apad=whole_len={expected_samples},atrim=end_sample={expected_samples},asetpts=N/SR/TB"
    )));
}

#[test]
fn finish_rejects_existing_output_out_of_range_levels_non_finite_and_timeout() {
    let dir = tempdir().unwrap();
    let packet_path = dir.path().join("p.zip");
    let frames = write_test_packet(&packet_path, "Harbor", "One.", "Two.", "Body");
    let total = frames as f64 / 30.0;

    let existing = dir.path().join("taken");
    fs::create_dir(&existing).unwrap();
    let ok_runner = fake_media_runner(frames, total, -16.0, -2.0);
    assert!(matches!(
        finish_with_v2_base(&packet_path, &existing, None, None, &ok_runner),
        Err(StudioError::NeedPacketAndNewOutput)
    ));

    // Exact boundary (-16.8 LUFS, -1.6 dBTP) passes; just outside fails.
    assert!(
        finish_with_v2_base(
            &packet_path,
            &dir.path().join("edge_ok"),
            None,
            None,
            &fake_media_runner(frames, total, -16.8, -1.6)
        )
        .is_ok()
    );
    assert!(matches!(
        finish_with_v2_base(
            &packet_path,
            &dir.path().join("hot"),
            None,
            None,
            &fake_media_runner(frames, total, -16.0, -1.5)
        ),
        Err(StudioError::VoiceLevelsOutOfRange { .. })
    ));
    assert!(matches!(
        finish_with_v2_base(
            &packet_path,
            &dir.path().join("quiet"),
            None,
            None,
            &fake_media_runner(frames, total, -16.9, -2.0)
        ),
        Err(StudioError::VoiceLevelsOutOfRange { .. })
    ));

    // Non-finite loudnorm reading rejected.
    let inf_runner = FakeRunner::new(&["ffmpeg", "ffprobe"], move |spec| {
        if spec.program == "ffprobe" {
            return Ok(RunOutput {
                stdout: json!({
                    "streams": [{ "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080, "nb_frames": frames.to_string() }]
                })
                .to_string(),
                stderr: String::new(),
            });
        }
        Ok(RunOutput {
            stdout: String::new(),
            stderr: r#"{"input_i":"-inf","input_tp":"-inf","input_lra":"0","input_thresh":"-inf","target_offset":"0"}"#.into(),
        })
    });
    assert!(matches!(
        finish_with_v2_base(
            &packet_path,
            &dir.path().join("inf"),
            None,
            None,
            &inf_runner
        ),
        Err(StudioError::NoMeasurableNarration)
    ));

    // Encode timeout produces exact timeout message.
    let timeout_runner = FakeRunner::new(&["ffmpeg", "ffprobe"], move |spec| {
        if spec.program == "ffprobe" {
            return Ok(RunOutput {
                stdout: json!({
                    "streams": [{ "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080, "nb_frames": frames.to_string() }]
                })
                .to_string(),
                stderr: String::new(),
            });
        }
        if spec.args.iter().any(|a| a == "libx264") {
            return Err(StudioError::CommandTimeout);
        }
        if spec
            .args
            .iter()
            .any(|a| a.to_string_lossy().contains("print_format=json"))
        {
            return Ok(RunOutput {
                stdout: String::new(),
                stderr: r#"{"input_i":"-18","input_tp":"-3","input_lra":"6","input_thresh":"-29","target_offset":"0"}"#.into(),
            });
        }
        Ok(RunOutput {
            stdout: String::new(),
            stderr: "Summary:\n  I: -16.0 LUFS\n".into(),
        })
    });
    let err = finish_with_v2_base(
        &packet_path,
        &dir.path().join("slow"),
        None,
        None,
        &timeout_runner,
    )
    .err()
    .unwrap();
    assert!(matches!(err, StudioError::EncodeTimeout));
    assert_eq!(
        err.to_string(),
        "The final encode timed out. The source packet is unchanged. Check FFmpeg and try a shorter cut."
    );
}

#[test]
fn finish_and_voice_name_a_missing_input() {
    let dir = tempdir().unwrap();
    let runner = FakeRunner::new(&["ffmpeg", "ffprobe"], |_| Ok(RunOutput::default()));
    let packet = Path::new("nofile.zip");
    let err = finish_with_v2_base(packet, &dir.path().join("cut"), None, None, &runner);
    assert_eq!(err.unwrap_err().to_string(), "Could not find nofile.zip.");

    let adapter = dir.path().join("adapter");
    fs::write(&adapter, b"x").unwrap();
    let words = [
        "brief-studio",
        "voice",
        "nofile.json",
        "out.json",
        "--adapter",
    ];
    let words = words.iter().map(OsString::from).chain([adapter.into()]);
    let Command::Voice(args) = Cli::parse_from(words).command else {
        panic!("voice");
    };
    let err = run_voice(&args, &runner);
    assert_eq!(err.unwrap_err().to_string(), "Could not find nofile.json.");
}

#[test]
fn finish_v2_saves_accepts_old_scripts_finish_py_removes_it_and_rebuilds() {
    let dir = tempdir().unwrap();
    let videos = dir.path().join("Videos");
    let pkt1 = dir.path().join("p1.zip");
    let cut1 = dir.path().join("cut-01");
    let frames = write_test_packet(&pkt1, "Dock Pilot", "Line one.", "Line two.", "Body v1");
    let total = frames as f64 / 30.0;
    let runner = fake_media_runner(frames, total, -16.0, -2.0);

    let v2_opts = V2Options {
        folder: "dock-pilot".into(),
        message: "Initial cut".into(),
        prompt: "Draft pilot".into(),
        model: "manual".into(),
        resolves: vec!["c1".into()],
    };
    finish_with_v2_base(&pkt1, &cut1, Some(&v2_opts), Some(&videos), &runner).unwrap();

    let project_dir = videos.join("dock-pilot");
    assert!(!project_dir.join("scripts/finish.py").exists());
    let config: Value =
        serde_json::from_str(&fs::read_to_string(project_dir.join(".v2/config.json")).unwrap())
            .unwrap();
    assert_eq!(config["render"], "out/final.mp4");
    assert_eq!(config["assemble"], "brief-studio rebuild");
    assert_eq!(config["keep_setting"], 7);

    let receipt: Value = serde_json::from_str(
        &fs::read_to_string(project_dir.join("src/studio-files.json")).unwrap(),
    )
    .unwrap();
    assert!(receipt.get("scripts/finish.py").is_none());
    assert!(receipt.get("README.md").is_some());

    rebuild_in(&project_dir, &runner).unwrap();

    // Legacy v2 project with scripts/finish.py in receipt: tampered copy is rejected, intact copy is accepted & removed.
    fs::create_dir_all(project_dir.join("scripts")).unwrap();
    fs::write(project_dir.join("scripts/finish.py"), b"# old script").unwrap();
    let old_sha = sha256_file(&project_dir.join("scripts/finish.py")).unwrap();
    let mut legacy_receipt = receipt.as_object().unwrap().clone();
    legacy_receipt.insert("scripts/finish.py".into(), Value::String(old_sha));
    fs::write(
        project_dir.join("src/studio-files.json"),
        serde_json::to_string_pretty(&Value::Object(legacy_receipt)).unwrap(),
    )
    .unwrap();

    rebuild_in(&project_dir, &runner).unwrap();

    let pkt2 = dir.path().join("p2.zip");
    write_test_packet(&pkt2, "Dock Pilot", "Line one.", "Line two.", "Body v2");

    // Tampered legacy script must be rejected before overwriting.
    fs::write(project_dir.join("scripts/finish.py"), b"# local edit").unwrap();
    let update_v2 = V2Options {
        folder: "dock-pilot".into(),
        message: "Revise body".into(),
        prompt: "Update opening body".into(),
        model: "manual".into(),
        resolves: vec![],
    };
    assert!(matches!(
        finish_with_v2_base(
            &pkt2,
            &dir.path().join("cut-tampered"),
            Some(&update_v2),
            Some(&videos),
            &runner
        ),
        Err(StudioError::LocalChangesInV2(ref p)) if p == "scripts/finish.py"
    ));

    // Restore original legacy script -> update succeeds and removes scripts/finish.py from disk and receipt.
    fs::write(project_dir.join("scripts/finish.py"), b"# old script").unwrap();
    finish_with_v2_base(
        &pkt2,
        &dir.path().join("cut-02"),
        Some(&update_v2),
        Some(&videos),
        &runner,
    )
    .unwrap();

    assert!(!project_dir.join("scripts/finish.py").exists());
    let updated_receipt: Value = serde_json::from_str(
        &fs::read_to_string(project_dir.join("src/studio-files.json")).unwrap(),
    )
    .unwrap();
    assert!(updated_receipt.get("scripts/finish.py").is_none());

    // Tampering with tracked file causes rebuild to fail; outside a v2 project also fails.
    fs::write(project_dir.join("README.md"), b"edited locally").unwrap();
    assert!(matches!(
        rebuild_in(&project_dir, &runner),
        Err(StudioError::SavedInputsChanged)
    ));
    assert!(matches!(
        rebuild_in(dir.path(), &runner),
        Err(StudioError::NotInV2Project)
    ));
}

#[test]
fn stamp_and_changes_match_python_rules() {
    assert_eq!(stamp(0.0), "0:00");
    assert_eq!(stamp(5.3), "0:05.3");
    assert_eq!(stamp(12.0), "0:12");
    assert_eq!(stamp(65.0), "1:05");
    assert_eq!(stamp(59.96), "1:00");

    let old = json!({
        "brand": "A",
        "theme": "Harbor",
        "scenes": [
            { "id": "s1", "title": "Intro", "body": "old", "audio": { "text": "a" } },
            { "id": "removed_id", "title": "Old  Slide", "body": "gone" }
        ]
    });
    let new = json!({
        "brand": "A",
        "theme": "Harbor",
        "scenes": [
            { "id": "s1", "title": "Intro", "body": "old", "audio": { "text": "b" } }
        ]
    });
    let tl: packet::Timeline = serde_json::from_value(json!({
        "fps": 30,
        "frames": 90,
        "total": 3.0,
        "scenes": [{
            "id": "s1",
            "frame": 0,
            "start": 0.0,
            "frames": 90,
            "dur": 3.0,
            "estimated": false,
            "beats": [{ "text": "b" }]
        }]
    }))
    .unwrap();
    assert_eq!(
        changes(Some(&old), &new, &tl),
        vec![
            "0:00-0:03 voice assets/generated/narration.wav: updated narration for Intro",
            "video src/project.brief.json: removed Old Slide",
        ]
    );
}

#[test]
fn produce_review_full_pipeline_recovery_zip_and_flag_validation() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bin");
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("render.cjs"), b"// render").unwrap();
    fs::write(root.join("dist/Brief Studio.html"), b"<html></html>").unwrap();

    let project_path = dir.path().join("draft.brief.json");
    fs::write(
        &project_path,
        json!({
            "version": 1,
            "title": "Pilot Cut",
            "scenes": [{ "id": "open", "say": "Line one." }]
        })
        .to_string(),
    )
    .unwrap();

    // A wrong name is reported by name.
    let idle = FakeRunner::new(&["node"], |_| Ok(RunOutput::default()));
    let missing = |args: ProduceArgs| {
        let args = ProduceArgs {
            review: true,
            ..args
        };
        produce_with_root(&args, &root, None, &idle)
            .unwrap_err()
            .to_string()
    };
    let out = dir.path().join("named.zip");
    assert_eq!(
        missing(default_produce("nofile.json".into(), out.clone())),
        "Could not find nofile.json."
    );
    assert_eq!(
        missing(ProduceArgs {
            editor: Some("nofile.html".into()),
            ..default_produce(project_path.clone(), out)
        }),
        "Could not find the editor nofile.html. Build it with brief-studio kit build, or name one with --editor."
    );

    // 1. --review validates flags and writes zip without FFmpeg.
    let review_runner = FakeRunner::new(&["node"], |spec| {
        assert_eq!(spec.program, "node");
        assert_eq!(spec.args.last().unwrap(), "--review");
        fs::write(&spec.args[3], b"review-zip-content").unwrap();
        Ok(RunOutput::default())
    });
    assert!(matches!(
        produce_with_root(
            &ProduceArgs {
                review: true,
                ..default_produce(project_path.clone(), dir.path().join("not-a-zip"))
            },
            &root,
            None,
            &review_runner
        ),
        Err(StudioError::InvalidReviewOptions)
    ));
    let review_out = dir.path().join("review.zip");
    produce_with_root(
        &ProduceArgs {
            review: true,
            ..default_produce(project_path.clone(), review_out.clone())
        },
        &root,
        None,
        &review_runner,
    )
    .unwrap();
    assert_eq!(fs::read(&review_out).unwrap(), b"review-zip-content");
    assert!(matches!(
        produce_with_root(
            &ProduceArgs {
                review: true,
                ..default_produce(project_path.clone(), review_out)
            },
            &root,
            None,
            &review_runner
        ),
        Err(StudioError::ProduceOutputExists)
    ));

    // 2. --voice kokoro validates all five required paths cleanly.
    let media_tools = FakeRunner::new(&["node", "ffmpeg", "ffprobe"], |_| Ok(RunOutput::default()));
    assert!(matches!(
        produce_with_root(
            &ProduceArgs {
                voice: Some(VoiceMode::Kokoro),
                ..default_produce(project_path.clone(), dir.path().join("k1"))
            },
            &root,
            None,
            &media_tools
        ),
        Err(StudioError::MissingKokoroPath {
            flag: "--weights",
            ..
        })
    ));
    let dummy_weights = dir.path().join("m.onnx");
    let dummy_voices = dir.path().join("v.bin");
    fs::write(&dummy_weights, b"m").unwrap();
    fs::write(&dummy_voices, b"v").unwrap();
    assert!(matches!(
        produce_with_root(
            &ProduceArgs {
                voice: Some(VoiceMode::Kokoro),
                weights: Some(dummy_weights),
                voices: Some(dummy_voices),
                ..default_produce(project_path.clone(), dir.path().join("k2"))
            },
            &root,
            None,
            &media_tools
        ),
        Err(StudioError::MissingKokoroPath {
            flag: "--runtime",
            ..
        })
    ));

    // 3. Finish failure preserves recovery-*.zip beside output.
    let fail_dir = dir.path().join("fail_run");
    fs::create_dir(&fail_dir).unwrap();
    let fail_runner = FakeRunner::new(&["node", "ffmpeg", "ffprobe"], |spec| {
        if spec.program == "node" {
            fs::write(&spec.args[3], b"exported-browser-packet-bytes").unwrap();
        }
        Ok(RunOutput::default())
    });
    assert!(matches!(
        produce_with_root(
            &default_produce(project_path.clone(), fail_dir.join("cut-fail")),
            &root,
            None,
            &fail_runner
        ),
        Err(StudioError::Packet(_))
    ));
    let recovery: Vec<_> = fs::read_dir(&fail_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("recovery-") && n.ends_with(".zip")
        })
        .collect();
    assert_eq!(recovery.len(), 1);
    assert_eq!(
        fs::read(recovery[0].path()).unwrap(),
        b"exported-browser-packet-bytes"
    );

    // 4. Full pipeline with --voice adapter runs voice + render + finish in-process.
    let adapter = dir.path().join("tts-bin");
    fs::write(&adapter, b"tts").unwrap();
    let ok_out = dir.path().join("cut-ok");
    let frames = 129u64;
    let total = frames as f64 / 30.0;
    let adapter_canon = fs::canonicalize(&adapter).unwrap();
    let full_runner = FakeRunner::new(&["node", "ffmpeg", "ffprobe"], move |spec| {
        if Path::new(&spec.program) == adapter_canon {
            fs::write(&spec.args[0], non_silent_24k_wav(0.5)).unwrap();
            return Ok(RunOutput::default());
        }
        if spec.program == "node" {
            let voiced: Value =
                serde_json::from_str(&fs::read_to_string(&spec.args[2]).unwrap()).unwrap();
            assert!(voiced["scenes"][0]["audio"]["data"].is_string());
            write_test_packet(
                Path::new(&spec.args[3]),
                "Pilot Cut",
                "Line one.",
                "Line two.",
                "Body",
            );
            return Ok(RunOutput::default());
        }
        fake_media_runner(frames, total, -16.0, -2.0).run(spec)
    });
    produce_with_root(
        &ProduceArgs {
            voice: Some(VoiceMode::Adapter),
            adapter: Some(adapter),
            speaker: Some("narrator-1".into()),
            ..default_produce(project_path, ok_out.clone())
        },
        &root,
        None,
        &full_runner,
    )
    .unwrap();
    assert!(ok_out.join("final.mp4").is_file());
    assert!(ok_out.join("qa.json").is_file());
}

#[test]
fn cli_parses_all_subcommands_and_v2_validation() {
    assert!(
        Cli::try_parse_from([
            "brief-studio",
            "finish",
            "p.zip",
            "cut-1",
            "--v2",
            "proj",
            "--message",
            "m",
            "--prompt",
            "p",
            "--model",
            "manual",
            "--resolves",
            "c1",
            "--resolves",
            "c2",
        ])
        .is_ok()
    );
    assert!(Cli::try_parse_from(["brief-studio", "rebuild"]).is_ok());
    assert!(
        Cli::try_parse_from([
            "brief-studio",
            "voice",
            "in.json",
            "out.json",
            "--windows",
            "--only",
            "s1,s2",
            "--replace",
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "brief-studio",
            "voice",
            "in.json",
            "out.json",
            "--weights",
            "m.onnx",
            "--voices",
            "v.bin",
            "--runtime",
            "libonnxruntime.so",
            "--espeak",
            "libespeak-ng.so",
            "--espeak-data",
            "espeak-ng-data",
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "brief-studio",
            "produce",
            "draft.json",
            "review.zip",
            "--review",
        ])
        .is_ok()
    );

    let no_v2 = FakeRunner::new(&["git"], |_| Ok(RunOutput::default()));
    let v2_cli = V2Cli {
        v2: Some("proj".into()),
        message: Some("m".into()),
        prompt: Some("p".into()),
        model: Some("mod".into()),
        resolves: vec![],
    };
    assert!(matches!(
        v2_cli.validate(&no_v2, StudioError::MissingV2Requirements),
        Err(StudioError::MissingV2Requirements)
    ));
}

#[test]
fn produce_finds_render_script_above_the_executable() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("render.cjs"), b"// render").unwrap();

    // A built checkout: rust/target/release/brief-studio.
    let release = root.join("rust/target/release");
    fs::create_dir_all(&release).unwrap();
    assert_eq!(
        root_for_exe(&release.join("brief-studio")),
        Some(root.to_path_buf())
    );

    // Beside the program.
    assert_eq!(
        root_for_exe(&root.join("brief-studio")),
        Some(root.to_path_buf())
    );

    // Too far away to be the same installation: stay with the program's folder.
    let far = root.join("a/b/c/d/e");
    fs::create_dir_all(&far).unwrap();
    assert_eq!(root_for_exe(&far.join("brief-studio")), Some(far));
}

#[test]
fn produce_with_kokoro_narrates_as_am_michael_unless_told_otherwise() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("render.cjs"), b"// render").unwrap();
    fs::write(root.join("dist/Brief Studio.html"), b"<html>").unwrap();
    let project = dir.path().join("in.brief.json");
    fs::write(
        &project,
        json!({ "version": 1, "scenes": [{ "id": "s1", "say": "Hello harbor." }] }).to_string(),
    )
    .unwrap();
    let file = |name: &str| {
        let path = dir.path().join(name);
        fs::write(&path, name).unwrap();
        path
    };
    let (weights, voices) = (file("model.onnx"), file("voices.bin"));
    let data = dir.path().join("espeak-ng-data");
    fs::create_dir(&data).unwrap();

    // A cached line for am_michael, so no speech engine is needed.
    let cache = dir.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let key = json!([
        "kokoro-v1",
        sha256_file(&weights).unwrap(),
        sha256_file(&voices).unwrap(),
        "am_michael",
        1.0,
        "en-us"
    ]);
    let entry = python_json_dumps(&json!([key, "Hello harbor."])).unwrap();
    fs::write(
        cache.join(format!("{}.wav", hex::encode(sha2::Sha256::digest(entry)))),
        non_silent_24k_wav(0.5),
    )
    .unwrap();

    let seen = std::sync::Arc::new(Mutex::new(String::new()));
    let captured = seen.clone();
    let runner = FakeRunner::new(&["node", "ffmpeg", "ffprobe"], move |spec| {
        let source = PathBuf::from(&spec.args[2]);
        *captured.lock().unwrap() = fs::read_to_string(source).unwrap();
        Err(StudioError::CommandFailed {
            tail: "stop after narration".into(),
        })
    });
    let result = produce_with_root(
        &ProduceArgs {
            voice: Some(VoiceMode::Kokoro),
            weights: Some(weights),
            voices: Some(voices),
            runtime: Some(file("libonnxruntime.so")),
            espeak: Some(file("libespeak-ng.so")),
            espeak_data: Some(data),
            cache: Some(cache),
            ..default_produce(project, dir.path().join("out"))
        },
        &root,
        None,
        &runner,
    );
    assert!(
        matches!(result, Err(StudioError::CommandFailed { .. })),
        "{result:?}"
    );
    let voiced: Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
    let provider = voiced["scenes"][0]["audio"]["provider"].as_str().unwrap();
    assert!(provider.starts_with("kokoro-v1/am_michael/"), "{provider}");
}

#[test]
fn windows_voice_keeps_recordings_made_by_the_earlier_tools() {
    let dir = tempdir().unwrap();
    // Providers the earlier tools stored for their Windows voice script, as checked out
    // with Unix or Windows line endings.
    let legacy = |script: &str| {
        let key = json!(["python-v1", script, "default"]);
        let hash = hex::encode(sha2::Sha256::digest(python_json_dumps(&key).unwrap()));
        format!("python-v1/default/{}", &hash[..12])
    };
    let lf = legacy("1ea4fe13659532b47466656d20eee7b45a8d7426b140354b1421e02b69e49c39");
    let crlf = legacy("232119af4a6e64b82dee01acb414de4f6902592d9e1e09d874f0307479c50abe");
    let other = legacy("0000000000000000000000000000000000000000000000000000000000000000");
    let scene = |id: &str, say: &str, text: &str, provider: &str| {
        json!({
            "id": id,
            "say": say,
            "audio": { "provider": provider, "text": text, "seconds": 1.0, "cues": [0.4] }
        })
    };
    let input = dir.path().join("in.json");
    fs::write(
        &input,
        json!({ "version": 1, "scenes": [
            scene("lf", "Same.", "Same.", &lf),
            scene("crlf", "Same.", "Same.", &crlf),
            scene("edited", "New words.", "Old words.", &lf),
            scene("other", "Same.", "Same.", &other),
        ]})
        .to_string(),
    )
    .unwrap();

    let runner = FakeRunner::new(&[], |spec| {
        let dest = spec
            .env
            .iter()
            .find(|(k, _)| k == "BRIEF_OUTPUT")
            .map(|(_, v)| PathBuf::from(v))
            .unwrap();
        fs::write(dest, non_silent_24k_wav(0.3)).unwrap();
        Ok(RunOutput::default())
    })
    .with_windows(true);
    let output = dir.path().join("out.json");
    let counts = run_voice(
        &VoiceArgs {
            input,
            output: output.clone(),
            adapter: None,
            windows: true,
            weights: None,
            voices: None,
            runtime: None,
            espeak: None,
            espeak_data: None,
            model: None,
            language: "en-us".into(),
            speed: 1.0,
            cache: None,
            only: None,
            replace: false,
        },
        &runner,
    )
    .unwrap();
    // "New words." and the first "Same." from another script are spoken; lf and crlf are kept.
    assert_eq!(counts, (2, 0));
    let voiced: Value = serde_json::from_str(&fs::read_to_string(output).unwrap()).unwrap();
    for (index, provider) in [(0, &lf), (1, &crlf)] {
        assert_eq!(
            voiced["scenes"][index]["audio"]["provider"],
            json!(provider)
        );
        assert_eq!(voiced["scenes"][index]["audio"]["cues"], json!([0.4]));
    }
    for index in [2, 3] {
        let provider = voiced["scenes"][index]["audio"]["provider"]
            .as_str()
            .unwrap();
        assert!(provider.starts_with("windows-v1/default/"), "{provider}");
    }
}
