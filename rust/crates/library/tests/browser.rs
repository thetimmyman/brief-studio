//! Starts a new library with made-up tools and drives it with `tests/library.cjs`.
//!
//! Needs Node.js with Playwright, FFmpeg and a built editor, so it only runs
//! when asked. In a debug build a password takes seconds, longer than the browser waits:
//!
//!     cargo test --release --locked --manifest-path rust/Cargo.toml -p library --test browser -- --ignored
//!
//! The library starts this same program as its writing and voice tool. Under the name
//! `writer` it answers with fixed text and a short tone.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Read, stdin};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use studio::voice::encode_wav;

type Outcome<T> = Result<T, Box<dyn Error>>;

const WRITER: &str = "writer";
const BROWSER_LIMIT: Duration = Duration::from_secs(90);

fn main() -> ExitCode {
    let mut words = env::args_os();
    let name = words.next().map(PathBuf::from).unwrap_or_default();
    let outcome = if name.file_name().is_some_and(|name| name == WRITER) {
        answer_library(words.next().map(PathBuf::from))
    } else if env::args().any(|word| word == "--ignored") {
        drive_library()
    } else {
        println!("The browser test runs with -- --ignored.");
        Ok(())
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn must(condition: bool, what: &str) -> Outcome<()> {
    if condition { Ok(()) } else { Err(what.into()) }
}

/// Stops the library however the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn brief_studio(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_brief-studio"));
    command.env("BRIEF_STUDIO_HOME", home);
    command
}

fn drive_library() -> Outcome<()> {
    let root = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))?;
    let folder = tempfile::tempdir()?;
    let home = folder.path().join("library");
    let made = brief_studio(&home).args(["library", "init"]).status()?;
    must(made.success(), "The library folder could not be made.")?;
    let tools = home.join("tools");
    fs::create_dir(&tools)?;
    let writer = tools.join(WRITER);
    fs::copy(env::current_exe()?, &writer)?;
    fs::write(tools.join("writer.txt"), "Test writer")?;
    let voice = json!({"adapter": writer, "name": "Sample voice", "model": "fixture"});
    fs::write(tools.join("narrator.json"), voice.to_string())?;

    let movie = home.join("sample.mp4");
    let made = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-f", "lavfi"])
        .args(["-i", "color=c=0x145149:s=320x180:d=3"])
        .args(["-c:v", "libx264", "-threads", "1", "-pix_fmt", "yuv420p"])
        .arg(&movie)
        .status()?;
    must(made.success(), "FFmpeg could not make the sample movie.")?;

    let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    let mut library = Running(
        brief_studio(&home)
            .args(["library", "serve", "--no-browser", "--port"])
            .arg(port.to_string())
            .arg("--root")
            .arg(&root)
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let output = library
        .0
        .stdout
        .take()
        .ok_or("The library has no output.")?;
    let mut lines = BufReader::new(output).lines();
    loop {
        let line = lines.next().ok_or("The library did not start.")??;
        if line.starts_with("Choose your owner password") {
            break;
        }
    }

    let mut browser = Running(
        Command::new("node")
            .arg("tests/library.cjs")
            .args([&home, &movie])
            .current_dir(&root)
            .spawn()?,
    );
    let end = Instant::now() + BROWSER_LIMIT;
    loop {
        if let Some(status) = browser.0.try_wait()? {
            return must(status.success(), "The browser test failed.");
        }
        must(Instant::now() < end, "The browser test took too long.")?;
        sleep(Duration::from_millis(100));
    }
}

fn answer_library(recording: Option<PathBuf>) -> Outcome<()> {
    if let Some(path) = recording {
        let tone = [30, 12, 60, 250].repeat(12_000);
        return Ok(fs::write(path, encode_wav(&tone)?)?);
    }
    let mut text = String::new();
    stdin().read_to_string(&mut text)?;
    println!("{}", answer(&serde_json::from_str(&text)?)?);
    Ok(())
}

/// The answers hold mistakes on purpose: numbers without a source and titles that are too
/// long. The checks between the stages have to catch them.
fn answer(request: &Value) -> Outcome<Value> {
    let stage = request["stage"].as_str().ok_or("No stage.")?;
    let content = request["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .and_then(|message| message["content"].as_str())
        .ok_or("No message.")?;
    must(!content.contains("Example team"), "The team name was sent.")?;
    must(!content.contains("data:image"), "A picture was sent.")?;
    let data: Value = serde_json::from_str(content)?;
    let warned = |word: &str| {
        let found = data["checks"].as_array().is_some_and(|checks| {
            checks
                .iter()
                .any(|check| check.as_str().is_some_and(|check| check.contains(word)))
        });
        must(found, &format!("No check names {word}."))
    };
    if !matches!(stage, "scene" | "plan") {
        must(!content.contains("999"), "The invented number came back.")?;
    }

    Ok(match stage {
        "scene" => {
            must(!content.contains("data:audio"), "A recording was sent.")?;
            must(
                !content.contains("Confirm the start date."),
                "A private note was sent.",
            )?;
            json!({
                "headline": "Test staggered mornings",
                "lines": ["Separate arrival times"],
                "spoken": ["Test appointment slots."],
                "check": "Check the timing.",
            })
        }
        "plan" => json!({
            "openings": ["Invented 999 minutes", "Start from the request"],
            "choice": 2,
            "reason": "The decision is clear.",
            "arc": ["Request", "Wait", "Evidence", "Pilot", "Decision"],
            "cautions": [],
        }),
        "proof" => {
            must(
                data.get("plan").is_none() && data.get("review").is_none(),
                "The proof got earlier stages.",
            )?;
            warned("Shorten")?;
            let edit = |number: usize, title: &str| {
                let slide = &data["draft"]["slides"][number - 1];
                json!({
                    "scene": number,
                    "reason": "Check the length.",
                    "headline": title,
                    "lines": slide["lines"],
                    "spoken": slide["spoken"],
                    "refs": slide["refs"],
                })
            };
            json!({
                "edits": [
                    edit(1, "Rethink morning arrivals"),
                    edit(4, "Unexpected 707 minutes"),
                ],
                "questions": [],
            })
        }
        "review" => {
            warned("Shorten")?;
            warned("95")?;
            json!({
                "strongest": "Preserve the comparison.",
                "fixes": [{"scene": 1, "problem": "Long headline", "change": "Shorten it."}],
                "verify": ["Confirm the start date."],
            })
        }
        "draft" => draft(&"A very long headline ".repeat(18), "95 min"),
        "revise" => {
            must(content.contains("Long headline"), "The review is missing.")?;
            draft(
                &"The revised draft will still be too long ".repeat(12),
                "25 min",
            )
        }
        _ => return Err(format!("Unknown stage {stage}.").into()),
    })
}

fn draft(first_title: &str, target: &str) -> Value {
    let slide = |layout: &str, headline: &str, lines: &[&str]| {
        json!({
            "layout": layout,
            "headline": headline,
            "lines": lines,
            "spoken": [
                "Use the existing team to test a new schedule for staggered morning appointments.",
                "Keep track of late departures.",
            ],
            "value": if layout == "metric" { target } else { "" },
            "chart": if layout == "chart" {
                json!([{"label": "Morning", "number": "42"}, {"label": "Later", "number": "18"}])
            } else {
                json!([])
            },
            "refs": [1, 2, 3, 4, 5, 6, 7],
        })
    };
    json!({
        "title": "A morning trial",
        "slides": [
            slide("cover", first_title, &["Stagger appointments"]),
            slide(
                "chart",
                "Wait by time of day",
                &["Median wait in minutes", "Compare morning and later arrivals"],
            ),
            slide("metric", "What would success look like?", &["Target median wait"]),
            slide("steps", "Run the trial", &["Offer slots", "Log waits"]),
            slide("decision", "Approve the trial", &["Approve the pilot"]),
        ],
    })
}
