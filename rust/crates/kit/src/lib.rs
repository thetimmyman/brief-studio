pub mod error;

use std::env;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::{Args, Subcommand};
use serde_json::Value;
use sha2::{Digest, Sha256};
use studio::voice::python_json_dumps;
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::error::KitError;

const JS_FILES: &[&str] = &[
    "node_modules/pptxgenjs/dist/pptxgen.bundle.js",
    "node_modules/mp4-muxer/build/mp4-muxer.js",
    "project.js",
    "layout.js",
    "evidence.js",
    "outputs.js",
    "video.js",
    "feedback.js",
    "compare.js",
    "editor.js",
];

const LICENSE_FILES: &[&str] = &[
    "node_modules/pptxgenjs/LICENSE",
    "node_modules/jszip/LICENSE.markdown",
    "node_modules/pako/LICENSE",
    "node_modules/mp4-muxer/LICENSE",
];

const HTML_PLACEHOLDERS: &[&[u8]] = &[b"<!-- EXAMPLE -->", b"/* CSS */", b"<!-- JS -->"];

const PRIVATE_MARKS: &[&[u8]] = &[
    b"/home/",
    b"/Users/",
    b"127.0.0.1:",
    b"v2 push",
    b"v2 publish",
    b"v2 login",
    b"v2 review",
];

const ABSENT_TOOLS_MARKS: &[&[u8]] = &[
    b"Tools/",
    b"Tools\\",
    b"Tools /",
    b"Tools folder",
    b"Tools directory",
];

#[derive(Debug, Clone, Args)]
pub struct KitArgs {
    #[command(subcommand)]
    pub command: KitCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum KitCommand {
    /// Assemble the standalone offline editor into dist/Brief Studio.html and dist/Notices.txt.
    Build {
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
    },
    /// Build the editor, write a reproducible dist/Brief Studio.zip, check it and print its SHA-256.
    Release {
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long, value_name = "FOLDER")]
        tools: Option<PathBuf>,
    },
}

#[derive(Debug, Clone)]
pub struct BuildOutput {
    pub html_path: PathBuf,
    pub notices_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ReleaseOutput {
    pub zip_path: PathBuf,
    pub sha256: String,
}

pub fn run_kit(args: &KitArgs) -> Result<(), KitError> {
    match &args.command {
        KitCommand::Build { root } => {
            let dir = resolve_root(root.as_deref())?;
            println!("Saved {}", build(&dir)?.html_path.display());
            Ok(())
        }
        KitCommand::Release { root, tools } => {
            let dir = resolve_root(root.as_deref())?;
            let out = release(&dir, tools.as_deref())?;
            eprintln!("Saved {}", out.zip_path.display());
            println!("{}", out.sha256);
            Ok(())
        }
    }
}

fn resolve_root(root: Option<&Path>) -> Result<PathBuf, KitError> {
    match root {
        Some(path) => Ok(path.to_path_buf()),
        None => Ok(env::current_dir()?),
    }
}

pub fn build(root: &Path) -> Result<BuildOutput, KitError> {
    let canon_root = checked_root_dir(root)?;
    let dist_dir = checked_dist_dir(&canon_root)?;

    let mut sample: Value = serde_json::from_str(&read_root_text(&canon_root, "sample.json")?)
        .map_err(|_| KitError::InvalidJson {
            path: "sample.json",
        })?;
    let timing: Value = serde_json::from_str(&read_root_text(&canon_root, "example/timing.json")?)
        .map_err(|_| KitError::InvalidJson {
            path: "example/timing.json",
        })?;
    let timing_obj = timing.as_object().ok_or(KitError::InvalidJson {
        path: "example/timing.json",
    })?;

    let dock_uri = data_uri(&canon_root, "dock.jpg", "image/jpeg")?;
    let scenes = sample
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .ok_or(KitError::InvalidJson {
            path: "sample.json",
        })?;
    let first_scene =
        scenes
            .first_mut()
            .and_then(Value::as_object_mut)
            .ok_or(KitError::InvalidJson {
                path: "sample.json",
            })?;
    first_scene.insert("image".into(), Value::String(dock_uri));

    for scene_val in scenes.iter_mut() {
        let scene = scene_val.as_object_mut().ok_or(KitError::InvalidJson {
            path: "sample.json",
        })?;
        let key = scene
            .get("id")
            .and_then(Value::as_str)
            .ok_or(KitError::InvalidJson {
                path: "sample.json",
            })?
            .to_owned();
        if !is_safe_scene_id(&key) {
            return Err(KitError::InvalidSceneId);
        }
        let say = scene
            .get("say")
            .and_then(Value::as_str)
            .ok_or(KitError::InvalidJson {
                path: "sample.json",
            })?;
        let timing_entry = timing_obj
            .get(&key)
            .and_then(Value::as_object)
            .ok_or_else(|| KitError::DemoVoiceMismatch { scene: key.clone() })?;
        let timing_text = timing_entry
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| KitError::DemoVoiceMismatch { scene: key.clone() })?;
        if say != timing_text {
            return Err(KitError::DemoVoiceMismatch { scene: key });
        }
        let mp3_uri = data_uri(&canon_root, &format!("example/{key}.mp3"), "audio/mpeg")?;
        let mut audio = timing_entry.clone();
        audio.insert("data".into(), Value::String(mp3_uri));
        scene.insert("audio".into(), Value::Object(audio));
    }

    let mut script_blocks = Vec::with_capacity(JS_FILES.len());
    for &path in JS_FILES {
        let body = read_root_text(&canon_root, path)?.replace("</script", r"<\/script");
        script_blocks.push(format!("<script>\n{body}\n</script>"));
    }
    let scripts = script_blocks.join("\n");

    let mut notice_parts = Vec::with_capacity(LICENSE_FILES.len());
    for &path in LICENSE_FILES {
        notice_parts.push(read_root_text(&canon_root, path)?);
    }
    let notices = notice_parts.join("\n\n");

    let index_html = read_root_text(&canon_root, "index.html")?;
    let style_css = read_root_text(&canon_root, "style.css")?;
    let example_json = python_json_dumps(&sample)?.replace('<', r"\u003c");

    let mut html = index_html
        .replace("/* CSS */", &style_css)
        .replace("<!-- EXAMPLE -->", &example_json)
        .replace("<!-- JS -->", &scripts);
    html.push_str("\n<!--\n");
    html.push_str(&notices.replace("--", "- -"));
    html.push_str("\n-->\n");

    fs::create_dir_all(&dist_dir)?;
    let html_path = dist_dir.join("Brief Studio.html");
    let notices_path = dist_dir.join("Notices.txt");
    reject_symlink_file(&html_path, "dist/Brief Studio.html")?;
    reject_symlink_file(&notices_path, "dist/Notices.txt")?;
    write_product(&html_path, html.as_bytes())?;
    write_product(&notices_path, notices.as_bytes())?;

    Ok(BuildOutput {
        html_path,
        notices_path,
    })
}

pub fn release(root: &Path, tools: Option<&Path>) -> Result<ReleaseOutput, KitError> {
    let canon_root = checked_root_dir(root)?;
    let built = build(&canon_root)?;
    let dist_dir = checked_dist_dir(&canon_root)?;

    let html_bytes = fs::read(&built.html_path)?;
    let notices_bytes = fs::read(&built.notices_path)?;
    let start_here_bytes = read_root_bytes(&canon_root, "Start here.txt")?;
    let guide_bytes = read_root_bytes(&canon_root, "GUIDE.md")?;

    let mut entries: Vec<(String, Vec<u8>, u32)> = vec![
        ("Brief Studio/Brief Studio.html".into(), html_bytes, 0o644),
        ("Brief Studio/Guide.md".into(), guide_bytes, 0o644),
        ("Brief Studio/Notices.txt".into(), notices_bytes, 0o644),
        (
            "Brief Studio/Start here.txt".into(),
            start_here_bytes,
            0o644,
        ),
    ];

    if let Some(tools_dir) = tools {
        collect_tools(tools_dir, &mut entries)?;
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let fixed_date =
        DateTime::from_date_and_time(2026, 1, 1, 0, 0, 0).map_err(|_| KitError::InvalidToolsDir)?;

    let zip_path = dist_dir.join("Brief Studio.zip");
    reject_symlink_file(&zip_path, "dist/Brief Studio.zip")?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes, mode) in &entries {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(9))
            .last_modified_time(fixed_date)
            .unix_permissions(*mode);
        writer.start_file(name, options)?;
        writer.write_all(bytes)?;
    }
    write_product(&zip_path, writer.finish()?.get_ref())?;

    let expected_names: Vec<String> = entries.iter().map(|(name, _, _)| name.clone()).collect();
    if let Err(err) = verify_release_zip(
        &zip_path,
        &built.html_path,
        &expected_names,
        tools.is_some(),
    ) {
        let _ = fs::remove_file(&zip_path);
        return Err(err);
    }

    let mut file = File::open(&zip_path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    let sha256 = hex::encode(hasher.finalize());

    Ok(ReleaseOutput { zip_path, sha256 })
}

pub fn verify_release_zip(
    zip_path: &Path,
    built_html_path: &Path,
    expected_names: &[String],
    has_tools: bool,
) -> Result<(), KitError> {
    let mut archive = ZipArchive::new(File::open(zip_path)?)?;
    let mut actual_names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        actual_names.push(entry.name()?.into_owned());
    }

    let mut sorted_actual = actual_names.clone();
    sorted_actual.sort();
    let mut sorted_expected = expected_names.to_vec();
    sorted_expected.sort();
    if sorted_actual != sorted_expected {
        let offending = sorted_actual
            .iter()
            .find(|name| !sorted_expected.contains(name))
            .or_else(|| {
                sorted_expected
                    .iter()
                    .find(|name| !sorted_actual.contains(name))
            })
            .cloned()
            .unwrap_or_else(|| "Brief Studio.zip".into());
        return Err(KitError::ReleaseCheckFailed {
            file: offending,
            finding: "archive file list does not match expected files".into(),
        });
    }

    let built_html = fs::read(built_html_path)?;
    let home = env::home_dir();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;

        if name == "Brief Studio/Brief Studio.html" {
            if data != built_html {
                return Err(KitError::ReleaseCheckFailed {
                    file: name,
                    finding: "HTML differs from built dist/Brief Studio.html".into(),
                });
            }
            if !page_blocks_network(&data) {
                return Err(KitError::ReleaseCheckFailed {
                    file: name,
                    finding: "the page policy has no connect-src 'none'".into(),
                });
            }
            for &placeholder in HTML_PLACEHOLDERS {
                if contains_bytes(&data, placeholder) {
                    return Err(KitError::ReleaseCheckFailed {
                        file: name,
                        finding: format!(
                            "leftover placeholder {}",
                            String::from_utf8_lossy(placeholder)
                        ),
                    });
                }
            }
        }

        if let Some(finding) = private_finding(&data, home.as_deref()) {
            return Err(KitError::ReleaseCheckFailed {
                file: name,
                finding,
            });
        }

        if !has_tools {
            for &mark in ABSENT_TOOLS_MARKS {
                if contains_bytes(&data, mark) {
                    return Err(KitError::ReleaseCheckFailed {
                        file: name,
                        finding: format!(
                            "reference to absent Tools folder ({})",
                            String::from_utf8_lossy(mark)
                        ),
                    });
                }
            }
        }
    }

    Ok(())
}

/// Whether the page's own policy stops all network use. The scripts further down also quote
/// a policy, for the review files they make.
fn page_blocks_network(html: &[u8]) -> bool {
    let html = String::from_utf8_lossy(html);
    let head = html.split_once("<script").map_or(&*html, |(head, _)| head);
    head.split_once("http-equiv=\"Content-Security-Policy\"")
        .and_then(|(_, rest)| rest.split_once('>'))
        .is_some_and(|(tag, _)| tag.contains("connect-src 'none'"))
}

/// What must not leave with the kit. A program holds paths and addresses of its own, so
/// there only the home folder of whoever built it counts.
fn private_finding(data: &[u8], home: Option<&Path>) -> Option<String> {
    if !data.contains(&0) {
        return PRIVATE_MARKS
            .iter()
            .find(|mark| contains_bytes(data, mark))
            .map(|mark| format!("private mark {}", String::from_utf8_lossy(mark)));
    }
    let home = home?.to_str().filter(|home| home.len() > 1)?;
    [home.to_owned(), home.replace('\\', "/")]
        .iter()
        .any(|path| contains_bytes(data, path.as_bytes()))
        .then(|| "the program names your home folder, see MAINTAINING.md".to_owned())
}

fn checked_root_dir(root: &Path) -> Result<PathBuf, KitError> {
    let meta = fs::metadata(root).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            KitError::MissingFile {
                path: root.display().to_string(),
            }
        } else {
            KitError::Io(e)
        }
    })?;
    if !meta.is_dir() {
        return Err(KitError::MissingFile {
            path: root.display().to_string(),
        });
    }
    Ok(fs::canonicalize(root)?)
}

fn checked_dist_dir(canon_root: &Path) -> Result<PathBuf, KitError> {
    let dist = canon_root.join("dist");
    match fs::symlink_metadata(&dist) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(KitError::UnsafePath {
                    path: "dist".into(),
                });
            }
            if !fs::canonicalize(&dist)?.starts_with(canon_root) {
                return Err(KitError::UnsafePath {
                    path: "dist".into(),
                });
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(KitError::Io(e)),
    }
    Ok(dist)
}

/// The kit is meant to be passed on, so its files get the user's normal permissions
/// and not the private ones of a temporary file.
#[cfg(unix)]
fn new_product(parent: &Path) -> io::Result<NamedTempFile> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(parent)
}

#[cfg(not(unix))]
fn new_product(parent: &Path) -> io::Result<NamedTempFile> {
    NamedTempFile::new_in(parent)
}

/// Write a finished file in one step, so that a failed run leaves the last good one.
fn write_product(path: &Path, bytes: &[u8]) -> Result<(), KitError> {
    let parent = path.parent().unwrap_or(path);
    let mut tmp = new_product(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn reject_symlink_file(path: &Path, rel: &str) -> Result<(), KitError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(KitError::UnsafePath { path: rel.into() }),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(KitError::Io(e)),
    }
}

fn read_root_bytes(canon_root: &Path, rel: &str) -> Result<Vec<u8>, KitError> {
    let mut cur = canon_root.to_path_buf();
    let components: Vec<Component<'_>> = Path::new(rel).components().collect();
    if components.is_empty() {
        return Err(KitError::UnsafePath { path: rel.into() });
    }
    let last_idx = components.len() - 1;
    for (idx, comp) in components.into_iter().enumerate() {
        let Component::Normal(seg) = comp else {
            return Err(KitError::UnsafePath { path: rel.into() });
        };
        cur.push(seg);
        let meta = match fs::symlink_metadata(&cur) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(missing_file_error(rel)),
            Err(e) => return Err(KitError::Io(e)),
        };
        if meta.file_type().is_symlink() {
            return Err(KitError::UnsafePath { path: rel.into() });
        }
        if idx < last_idx {
            if !meta.is_dir() {
                return Err(missing_file_error(rel));
            }
        } else if !meta.is_file() {
            return Err(missing_file_error(rel));
        }
    }
    let canon = fs::canonicalize(&cur)?;
    if !canon.starts_with(canon_root) {
        return Err(KitError::UnsafePath { path: rel.into() });
    }
    Ok(fs::read(&canon)?)
}

fn read_root_text(canon_root: &Path, rel: &str) -> Result<String, KitError> {
    let bytes = read_root_bytes(canon_root, rel)?;
    let text = String::from_utf8(bytes).map_err(|_| KitError::InvalidUtf8 { path: rel.into() })?;
    Ok(normalize_newlines(text))
}

fn normalize_newlines(text: String) -> String {
    if !text.contains('\r') {
        return text;
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn data_uri(canon_root: &Path, rel: &str, mime: &str) -> Result<String, KitError> {
    let bytes = read_root_bytes(canon_root, rel)?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

fn missing_file_error(rel: &str) -> KitError {
    if rel.starts_with("node_modules/") {
        KitError::MissingNodeModule { path: rel.into() }
    } else {
        KitError::MissingFile { path: rel.into() }
    }
}

fn is_safe_scene_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn collect_tools(
    tools_dir: &Path,
    entries: &mut Vec<(String, Vec<u8>, u32)>,
) -> Result<(), KitError> {
    let meta = fs::symlink_metadata(tools_dir).map_err(|_| KitError::InvalidToolsDir)?;
    if meta.file_type().is_symlink() {
        return Err(KitError::UnsafePath {
            path: tools_dir.display().to_string(),
        });
    }
    if !meta.is_dir() {
        return Err(KitError::InvalidToolsDir);
    }
    let canon_tools = fs::canonicalize(tools_dir)?;
    walk_tools(&canon_tools, &canon_tools, "", entries)
}

fn walk_tools(
    canon_tools: &Path,
    dir: &Path,
    prefix: &str,
    entries: &mut Vec<(String, Vec<u8>, u32)>,
) -> Result<(), KitError> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    children.sort();
    for path in children {
        let Some(name_str) = path.file_name().and_then(|n| n.to_str()) else {
            return Err(KitError::InvalidToolsDir);
        };
        if name_str.is_empty()
            || name_str == "."
            || name_str == ".."
            || name_str.contains('/')
            || name_str.contains('\\')
        {
            return Err(KitError::UnsafePath {
                path: format!("Tools/{name_str}"),
            });
        }
        let rel = if prefix.is_empty() {
            name_str.to_owned()
        } else {
            format!("{prefix}/{name_str}")
        };
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(KitError::UnsafePath {
                path: format!("Tools/{rel}"),
            });
        }
        let canon = fs::canonicalize(&path)?;
        if !canon.starts_with(canon_tools) {
            return Err(KitError::UnsafePath {
                path: format!("Tools/{rel}"),
            });
        }
        if meta.is_dir() {
            walk_tools(canon_tools, &canon, &rel, entries)?;
        } else if meta.is_file() {
            let mode = fixed_tool_mode(&meta);
            entries.push((format!("Brief Studio/Tools/{rel}"), fs::read(&canon)?, mode));
        } else {
            return Err(KitError::UnsafePath {
                path: format!("Tools/{rel}"),
            });
        }
    }
    Ok(())
}

fn fixed_tool_mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            0o755
        } else {
            0o644
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}
