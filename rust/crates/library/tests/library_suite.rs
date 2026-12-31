#[cfg(test)]
mod library_tests {
    use std::collections::{HashMap, HashSet};
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::{
        CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_SECURITY_POLICY,
        CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, RANGE, REFERRER_POLICY, SET_COOKIE,
        X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
    };
    use axum::http::{Method, Request, StatusCode};
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use chrono::{Duration as ChronoDuration, Utc};
    use http_body_util::BodyExt;
    use pbkdf2::pbkdf2_hmac;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use sha2::Sha256;
    use studio::voice::{RATE, encode_wav};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use library::AppState;
    use library::access::{ORIGIN_REJECT_MESSAGE, ROUTE_POLICIES};
    use library::auth::{
        check_activation_token, generate_session_token, hash_password, make_activation_token,
        make_unusable_password, password_auth_hash, validate_password, verify_password,
    };
    use library::brand::{read_style, set_brand_cli};
    use library::build_router;
    use library::cli::{ensure_initial_owner, import_manifest_cli};
    use library::config::{
        Config, DJANGO_PBKDF2_ROUNDS, InstanceLock, SESSION_AGE_SECONDS, sha256_hex,
    };
    use library::db::{self, Database, SessionPayload, User};
    use library::error::LibraryError;
    use library::media::{ProcessRunner, intervals, note_indices, run_command_pg_sync, soundtrack};
    use library::moved::find_moved_cli;
    use library::writing::request_for;

    const TEST_PORT: u16 = 8741;
    const TEST_ORIGIN: &str = "http://127.0.0.1:8741";
    const TEST_HOST: &str = "127.0.0.1:8741";
    const TEST_ROUNDS: u32 = 1_000;

    const FAKE_JPEG: &[u8] =
        b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9";
    const FAKE_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde";

    const SAMPLE_EDITOR_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; connect-src 'none'" />
</head>
<body>
<header><button id="new">New</button><button id="save">Save project</button></header>
<script>
window.BRIEF_EDITOR = true;
</script>
<!-- LIBRARY -->
</body>
</html>"#;

    type RunnerFn = Box<
        dyn Fn(
                &OsStr,
                &[OsString],
                Option<&Path>,
                &[(OsString, OsString)],
                Option<Vec<u8>>,
                Duration,
                usize,
            ) -> Result<Vec<u8>, LibraryError>
            + Send
            + Sync,
    >;

    struct MockRunner {
        calls: AtomicUsize,
        handler: RunnerFn,
    }

    impl MockRunner {
        fn new(
            handler: impl Fn(
                &OsStr,
                &[OsString],
                Option<&Path>,
                &[(OsString, OsString)],
                Option<Vec<u8>>,
                Duration,
                usize,
            ) -> Result<Vec<u8>, LibraryError>
            + Send
            + Sync
            + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                handler: Box::new(handler),
            })
        }

        fn count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ProcessRunner for MockRunner {
        fn run(
            &self,
            program: &OsStr,
            args: &[OsString],
            cwd: Option<&Path>,
            env: &[(OsString, OsString)],
            stdin_bytes: Option<Vec<u8>>,
            timeout: Duration,
            max_stdout: usize,
        ) -> Result<Vec<u8>, LibraryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.handler)(program, args, cwd, env, stdin_bytes, timeout, max_stdout)
        }
    }

    fn default_media_runner() -> Arc<MockRunner> {
        MockRunner::new(|program, args, _cwd, _env, _stdin, _timeout, _max_out| {
            let prog = program.to_string_lossy();
            let arg_strs: Vec<String> = args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            if prog == "ffprobe" {
                let target = arg_strs.last().map(String::as_str).unwrap_or("");
                let bytes = fs::read(target).map_err(|_| LibraryError::InvalidMedia("missing"))?;
                if !bytes.starts_with(b"FTYP_TEST_MP4") {
                    return Err(LibraryError::InvalidMedia("not an mp4"));
                }
                let dur = if bytes.starts_with(b"FTYP_TEST_MP4_LONG") {
                    "4.0"
                } else {
                    "1.0"
                };
                return Ok(json!({
                    "format": {"duration": dur},
                    "streams": [{"width": 1920, "height": 1080, "codec_name": "h264"}]
                })
                .to_string()
                .into_bytes());
            }
            if prog == "ffmpeg" {
                if arg_strs.iter().any(|a| a == "s16le") {
                    // 1.0s of 24 kHz mono non-silent PCM16
                    let samples = RATE as usize;
                    let mut pcm = Vec::with_capacity(samples * 2);
                    for i in 0..samples {
                        let v: i16 = if i % 2 == 0 { 1600 } else { -1600 };
                        pcm.extend_from_slice(&v.to_le_bytes());
                    }
                    return Ok(pcm);
                }
                if arg_strs.iter().any(|a| a == "mjpeg") {
                    return Ok(FAKE_JPEG.to_vec());
                }
            }
            Err(LibraryError::InvalidMedia("unexpected command"))
        })
    }

    fn non_silent_24k_wav(seconds: f64) -> Vec<u8> {
        let samples = (seconds * f64::from(RATE)).round() as usize;
        let mut pcm = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let v: i16 = if i % 2 == 0 { 1400 } else { -1400 };
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        encode_wav(&pcm).unwrap()
    }

    fn make_48k_wav(samples: usize) -> Vec<u8> {
        let data_len = (samples * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        out.extend_from_slice(&48_000u32.to_le_bytes());
        out.extend_from_slice(&96_000u32.to_le_bytes());
        out.extend_from_slice(b"\x02\0\x10\0data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.resize(44 + data_len as usize, 0);
        out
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
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            let len = data.len() as u32;
            let name_b = name.as_bytes();
            let name_len = name_b.len() as u16;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_b);
            out.extend_from_slice(data);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&name_len.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name_b);
        }
        let cd_start = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn build_valid_production_zip(title: &str, movie_bytes: &[u8]) -> Vec<u8> {
        // 1.0 second total = 30 frames => audio.seconds = 0.6s => ceil((0.6 + 0.4) * 30) = 30 frames.
        let say = "Dock line opens cleanly.";
        let project = json!({
            "version": 1,
            "title": title,
            "theme": "Harbor",
            "scenes": [
                {
                    "id": "opening",
                    "layout": "cover",
                    "title": "Opening Summary",
                    "body": "Morning plan",
                    "say": say,
                    "source": "Harbor log 2027-04-01",
                    "audio": {
                        "text": say,
                        "seconds": 0.6,
                        "provider": "python-v1/m/111111111111"
                    }
                }
            ]
        });
        let timeline = json!({
            "title": title,
            "fps": 30,
            "frames": 30,
            "total": 1.0,
            "scenes": [
                {
                    "id": "opening",
                    "frame": 0,
                    "start": 0.0,
                    "frames": 30,
                    "dur": 1.0,
                    "estimated": false,
                    "beats": [{"text": say}]
                }
            ]
        });
        let script = json!({
            "title": title,
            "scenes": [
                {"id": "opening", "beats": [{"say": say, "gap": 0.38}]}
            ]
        });
        let slide1 = concat!(
            r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>"#,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
            r#"<p:txBody><a:p><a:r><a:t>Opening Summary</a:t></a:r></a:p></p:txBody></p:sp>"#,
            r#"</p:spTree></p:cSld></p:sld>"#,
        );
        let notes1 = concat!(
            r#"<p:notes xmlns:p="urn:p" xmlns:a="urn:a">"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Dock line opens cleanly.</a:t></a:r></a:p>"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Harbor log 2027-04-01</a:t></a:r></a:p>"#,
            r#"</p:notes>"#,
        );
        let pptx = zip_bytes(&[
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
            ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
        ]);
        let wav = make_48k_wav(30 * 1600);
        let proj_b = serde_json::to_vec(&project).unwrap();
        let time_b = serde_json::to_vec(&timeline).unwrap();
        let script_b = serde_json::to_vec(&script).unwrap();

        zip_bytes(&[
            ("project.brief.json", &proj_b),
            ("slides.pptx", &pptx),
            ("brief.html", b"<!doctype html><p>Brief</p>"),
            ("brief.md", b"# Brief\n"),
            ("narration.txt", b"Dock line opens cleanly.\n"),
            ("review.md", b"# Review\n"),
            ("script.json", &script_b),
            ("build/timeline.json", &time_b),
            ("build/narration.wav", &wav),
            ("preview.mp4", movie_bytes),
        ])
    }

    struct TestApp {
        _root_dir: TempDir,
        _data_dir: TempDir,
        state: Arc<AppState>,
        router: Router,
    }

    impl TestApp {
        fn new(runner: Arc<dyn ProcessRunner>) -> Self {
            let root_dir = TempDir::new().unwrap();
            let data_dir = TempDir::new().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(data_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            }
            fs::create_dir_all(root_dir.path().join("dist")).unwrap();
            fs::write(
                root_dir.path().join("dist").join("Brief Studio.html"),
                SAMPLE_EDITOR_HTML,
            )
            .unwrap();
            fs::write(root_dir.path().join("dock.jpg"), FAKE_JPEG).unwrap();
            let assets = root_dir.path().join("library").join("assets");
            fs::create_dir_all(&assets).unwrap();
            for f in [
                "style.css",
                "bridge.js",
                "app.js",
                "writer.js",
                "drafts.js",
                "rewrite.js",
                "narration.js",
            ] {
                fs::write(assets.join(f), format!("/* {f} */")).unwrap();
            }

            let mut config = Config::load(
                data_dir.path().to_path_buf(),
                Some(root_dir.path().to_path_buf()),
                TEST_PORT,
            )
            .unwrap();
            config.password_rounds = TEST_ROUNDS;
            let db = Database::open(&config.db_path()).unwrap();
            let state = Arc::new(AppState::with_runner(config, db, runner));
            let router = build_router(Arc::clone(&state));
            Self {
                _root_dir: root_dir,
                _data_dir: data_dir,
                state,
                router,
            }
        }

        fn create_user(&self, username: &str, password: Option<&str>, is_staff: bool) -> User {
            let encoded = match password {
                Some(pw) => hash_password(pw, TEST_ROUNDS),
                None => make_unusable_password(),
            };
            self.state
                .db
                .run_sync(|conn| db::create_user(conn, username, &encoded, is_staff))
                .unwrap()
        }

        fn session_cookie_for(&self, user: &User) -> String {
            let (raw, hash) = generate_session_token();
            let payload = SessionPayload {
                uid: user.id,
                auth_hash: password_auth_hash(&user.password),
                flash: Vec::new(),
            };
            let exp = Utc::now() + ChronoDuration::seconds(SESSION_AGE_SECONDS);
            self.state
                .db
                .run_sync(|conn| db::insert_session(conn, &hash, &payload, exp))
                .unwrap();
            format!("{}={raw}", self.state.config.session_cookie_name())
        }

        async fn send(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let resp = self.router.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec();
            (status, headers, bytes)
        }

        async fn get(
            &self,
            uri: &str,
            cookie: Option<&str>,
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let mut b = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .header(HOST, TEST_HOST);
            if let Some(c) = cookie {
                b = b.header(COOKIE, c);
            }
            self.send(b.body(Body::empty()).unwrap()).await
        }

        async fn head(
            &self,
            uri: &str,
            cookie: Option<&str>,
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let mut b = Request::builder()
                .method(Method::HEAD)
                .uri(uri)
                .header(HOST, TEST_HOST);
            if let Some(c) = cookie {
                b = b.header(COOKIE, c);
            }
            self.send(b.body(Body::empty()).unwrap()).await
        }

        async fn post_form(
            &self,
            uri: &str,
            cookie: Option<&str>,
            fields: &[(&str, &str)],
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let encoded = encode_form(fields);
            let mut b = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(HOST, TEST_HOST)
                .header(ORIGIN, TEST_ORIGIN)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(c) = cookie {
                b = b.header(COOKIE, c);
            }
            self.send(b.body(Body::from(encoded)).unwrap()).await
        }

        async fn post_json(
            &self,
            uri: &str,
            cookie: Option<&str>,
            value: &Value,
            extra_headers: &[(&str, &str)],
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let mut b = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(HOST, TEST_HOST)
                .header(ORIGIN, TEST_ORIGIN)
                .header(CONTENT_TYPE, "application/json");
            if let Some(c) = cookie {
                b = b.header(COOKIE, c);
            }
            for &(k, v) in extra_headers {
                b = b.header(k, v);
            }
            self.send(
                b.body(Body::from(serde_json::to_vec(value).unwrap()))
                    .unwrap(),
            )
            .await
        }

        async fn post_multipart(
            &self,
            uri: &str,
            cookie: Option<&str>,
            fields: &[(&str, &str)],
            files: &[(&str, &str, &str, &[u8])],
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let boundary = "----BriefStudioTestBoundary";
            let body = build_multipart(boundary, fields, files);
            let mut b = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(HOST, TEST_HOST)
                .header(ORIGIN, TEST_ORIGIN)
                .header(
                    CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                );
            if let Some(c) = cookie {
                b = b.header(COOKIE, c);
            }
            self.send(b.body(Body::from(body)).unwrap()).await
        }
    }

    fn encode_form(fields: &[(&str, &str)]) -> String {
        fields
            .iter()
            .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    fn url_encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    fn build_multipart(
        boundary: &str,
        fields: &[(&str, &str)],
        files: &[(&str, &str, &str, &[u8])],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, val) in fields {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(val.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
        for (field, filename, ctype, bytes) in files {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\n\
                 Content-Type: {ctype}\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    fn make_executable_stub(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    fn sample_mp4_bytes(size: usize) -> Vec<u8> {
        let mut data = b"FTYP_TEST_MP4_HEADER".to_vec();
        while data.len() < size {
            data.push(((data.len() * 31 + 7) % 251) as u8);
        }
        data.truncate(size);
        data
    }

    fn extract_link(html: &str, prefix: &str) -> String {
        let needle = format!("\"{prefix}");
        let start = html.find(&needle).unwrap() + 1;
        let rest = &html[start..];
        let end = rest.find(['"', '?']).unwrap();
        rest[..end].to_owned()
    }

    fn count_files_recursive(dir: &Path) -> usize {
        if !dir.exists() {
            return 0;
        }
        let mut total = 0;
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                total += count_files_recursive(&p);
            } else {
                total += 1;
            }
        }
        total
    }

    // ---------------------------------------------------------------------------
    // 1. Accounts, films, notes and saved versions
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn brand_is_private_and_reset_keeps_saved_brief_style() {
        let app = TestApp::new(default_media_runner());
        let lead = app.create_user("captain", None, false);
        let second = app.create_user("mate", None, false);
        let lead_cookie = app.session_cookie_for(&lead);
        let second_cookie = app.session_cookie_for(&second);

        let style = json!({
            "version": 1,
            "name": "North pier ochre",
            "accent": "#ad6000",
            "logo": "",
            "background": ""
        });
        let style_bytes = serde_json::to_vec(&style).unwrap();
        let (status, headers, _) = app
            .post_multipart(
                "/brand/",
                Some(&lead_cookie),
                &[],
                &[(
                    "style",
                    "ochre.brief-style.json",
                    "application/json",
                    &style_bytes,
                )],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/brand/");

        let (status, _, body) = app.get("/studio/?new=1", Some(&lead_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("North pier ochre")
        );

        let project = json!({
            "version": 1,
            "title": "Harbor brief",
            "style": style,
            "scenes": [{"title": "Opening"}]
        });
        let (status, _, body) = app
            .post_json("/revisions/", Some(&lead_cookie), &project, &[])
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let saved_url = serde_json::from_slice::<Value>(&body).unwrap()["url"]
            .as_str()
            .unwrap()
            .to_owned();

        let (_, _, other_brand) = app.get("/brand/", Some(&second_cookie)).await;
        assert!(
            !String::from_utf8(other_brand)
                .unwrap()
                .contains("North pier ochre")
        );
        let (_, _, other_studio) = app.get("/studio/", Some(&second_cookie)).await;
        assert!(
            !String::from_utf8(other_studio)
                .unwrap()
                .contains("North pier ochre")
        );

        let (status, headers, _) = app
            .post_form("/brand/", Some(&lead_cookie), &[("remove", "1")])
            .await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/brand/");

        let (_, _, lead_studio) = app.get("/studio/", Some(&lead_cookie)).await;
        assert!(
            !String::from_utf8(lead_studio)
                .unwrap()
                .contains("North pier ochre")
        );

        let (status, _, rev_body) = app.get(&saved_url, Some(&lead_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&rev_body).unwrap()["style"],
            style
        );
    }

    #[tokio::test]
    async fn owner_controls_enrollment_and_disable_takes_effect() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let owner_cookie = app.session_cookie_for(&owner);

        let (status, headers, _) = app.get("/", None).await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/login/?next=/");

        let (status, _, body) = app.get("/accounts/", Some(&owner_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(body).unwrap().contains("Add account"));

        let (status, headers, _) = app
            .post_form("/accounts/", Some(&owner_cookie), &[("username", "guest")])
            .await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/accounts/");

        let guest = app
            .state
            .db
            .run_sync(|conn| db::get_user_by_username(conn, "guest"))
            .unwrap()
            .unwrap();
        assert!(!guest.is_staff);
        assert!(!guest.has_usable_password());

        // Duplicate case-insensitive username is rejected with form error.
        let (status, _, dup_body) = app
            .post_form("/accounts/", Some(&owner_cookie), &[("username", "GUEST")])
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            String::from_utf8(dup_body)
                .unwrap()
                .contains("That name is taken.")
        );

        let guest_cookie = app.session_cookie_for(&guest);
        let (status, _, _) = app.get("/accounts/", Some(&guest_cookie)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = app.get("/", Some(&guest_cookie)).await;
        assert_eq!(status, StatusCode::OK);

        // Owner disables guest -> guest's existing session is immediately invalidated.
        let (status, _, _) = app
            .post_form(
                &format!("/accounts/{}/toggle/", guest.id),
                Some(&owner_cookie),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);

        let (status, headers, _) = app.get("/", Some(&guest_cookie)).await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/login/?next=/");

        // Owner cannot toggle their own account -> 404.
        let (status, _, _) = app
            .post_form(
                &format!("/accounts/{}/toggle/", owner.id),
                Some(&owner_cookie),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn import_to_playback_and_separate_accounts() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let director = app.create_user("director", None, false);
        let other = app.create_user("editor", None, true);
        let dir_cookie = app.session_cookie_for(&director);
        let other_cookie = app.session_cookie_for(&other);

        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("harbor.mp4");
        let mp4_bytes = sample_mp4_bytes(2048);
        fs::write(&mp4_path, &mp4_bytes).unwrap();
        let doc_path = media_dir.path().join("notes.pdf");
        let doc_bytes = b"%PDF-1.7 fictional brief";
        fs::write(&doc_path, doc_bytes).unwrap();
        let manifest_path = media_dir.path().join("catalog.json");
        fs::write(
            &manifest_path,
            serde_json::to_string(&json!([{
                "title": "Quay schedule review",
                "collection": "Weekly",
                "date": "2027-02-14",
                "cuts": [{
                    "path": mp4_path.to_str().unwrap(),
                    "label": "Main",
                    "chapters": [{
                        "start": 0,
                        "title": "Opening",
                        "text": "This is the weekly harbor review."
                    }]
                }],
                "files": [{"path": doc_path.to_str().unwrap(), "label": "Brief"}]
            }]))
            .unwrap(),
        )
        .unwrap();

        // Importing twice keeps a single film entry.
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "director",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "director",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (status, _, home_bytes) = app.get("/", Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let home_html = String::from_utf8(home_bytes).unwrap();
        assert_eq!(home_html.matches("Quay schedule review").count(), 1);

        let watch_url = extract_link(&home_html, "/watch/");
        let (status, _, watch_bytes) = app.get(&watch_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let watch_html = String::from_utf8(watch_bytes).unwrap();
        assert!(watch_html.contains("Opening"));

        let video_url = extract_link(&watch_html, "/movie/");
        let poster_url = extract_link(&watch_html, "/poster/");
        let file_url = extract_link(&watch_html, "/file/");

        let req = Request::builder()
            .method(Method::GET)
            .uri(&video_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &dir_cookie)
            .header(RANGE, "bytes=3-12")
            .body(Body::empty())
            .unwrap();
        let (status, headers, body) = app.send(req).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, &mp4_bytes[3..13]);
        assert!(
            headers
                .get(CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("no-store")
        );

        let req = Request::builder()
            .method(Method::GET)
            .uri(&video_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &dir_cookie)
            .header(RANGE, "bytes=800000-")
            .body(Body::empty())
            .unwrap();
        let (status, headers, _) = app.send(req).await;
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(headers.get(CONTENT_RANGE).unwrap(), "bytes */2048");

        let (status, headers, body) = app.head(&file_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(CONTENT_LENGTH).unwrap(),
            &doc_bytes.len().to_string()
        );
        assert!(body.is_empty());

        let (status, _, body) = app.get(&file_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, doc_bytes);

        let (status, _, body) = app.get(&poster_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, FAKE_JPEG);

        // Separate accounts cannot see or fetch the other's media.
        let (_, _, other_home) = app.get("/", Some(&other_cookie)).await;
        assert!(
            !String::from_utf8(other_home)
                .unwrap()
                .contains("Quay schedule review")
        );
        for url in [&watch_url, &video_url, &poster_url, &file_url] {
            let (st, _, _) = app.get(url, Some(&other_cookie)).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "other user GET {url}");
            let (st_anon, _, _) = app.get(url, None).await;
            assert_eq!(st_anon, StatusCode::FOUND, "anon GET {url}");
        }
    }

    #[tokio::test]
    async fn timed_notes_return_to_cut_and_reject_out_of_bounds() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let director = app.create_user("director", None, false);
        let other = app.create_user("other", None, true);
        let dir_cookie = app.session_cookie_for(&director);
        let other_cookie = app.session_cookie_for(&other);

        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("clip.mp4");
        fs::write(&mp4_path, sample_mp4_bytes(1024)).unwrap();
        let manifest_path = media_dir.path().join("m.json");
        fs::write(
            &manifest_path,
            serde_json::to_string(&json!([{
                "title": "Dock pilot",
                "date": "2027-03-10",
                "cuts": [{"path": mp4_path.to_str().unwrap(), "label": "Main"}]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "director",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (_, _, home_bytes) = app.get("/", Some(&dir_cookie)).await;
        let watch_url = extract_link(&String::from_utf8(home_bytes).unwrap(), "/watch/");

        let (status, headers, _) = app
            .post_form(
                &watch_url,
                Some(&dir_cookie),
                &[
                    ("at", "0.5"),
                    ("text", "Tighten this opening"),
                    ("action", "add"),
                ],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(
            headers.get(LOCATION).unwrap(),
            &format!("{watch_url}?notes=1")
        );

        let (status, _, page_bytes) = app
            .get(&format!("{watch_url}?notes=1"), Some(&dir_cookie))
            .await;
        assert_eq!(status, StatusCode::OK);
        let page = String::from_utf8(page_bytes).unwrap();
        assert!(page.contains("Tighten this opening"));
        assert!(page.contains("data-seek=\"0.5\""));

        // Download notes summary.
        let notes_url = watch_url.replace("/watch/", "/notes/");
        let (status, headers, notes_body) = app.get(&notes_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            headers
                .get(CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Review notes.txt")
        );
        assert!(
            String::from_utf8(notes_body)
                .unwrap()
                .contains("0:00  Open  Tighten this opening")
        );

        // Boundary checks: beyond duration, negative, NaN, empty, 1501 chars.
        let too_long = "x".repeat(1501);
        for (at, text) in [
            ("12.5", "Too late"),
            ("-0.1", "Negative"),
            ("NaN", "Not a number"),
            ("0.5", "   "),
            ("0.5", too_long.as_str()),
        ] {
            let (st, _, _) = app
                .post_form(
                    &watch_url,
                    Some(&dir_cookie),
                    &[("at", at), ("text", text), ("action", "add")],
                )
                .await;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "at={at} text_len={}",
                text.len()
            );
        }

        // Other account gets 404 on note POST.
        let (status, _, _) = app
            .post_form(
                &watch_url,
                Some(&other_cookie),
                &[("at", "0"), ("text", "hello"), ("action", "add")],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn uploads_are_account_local_deduplicated_and_reject_non_mp4() {
        let app = TestApp::new(default_media_runner());
        let first = app.create_user("alice", None, false);
        let second = app.create_user("bob", None, true);
        let first_cookie = app.session_cookie_for(&first);
        let second_cookie = app.session_cookie_for(&second);

        let mp4 = sample_mp4_bytes(1536);
        let (status, headers, _) = app
            .post_multipart(
                "/add/",
                Some(&second_cookie),
                &[("title", "New dock footage"), ("collection", "Trial")],
                &[("video", "trial.mp4", "video/mp4", &mp4)],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);
        let watch_url = headers.get(LOCATION).unwrap().to_str().unwrap().to_owned();

        let (status, _, body) = app.get(&watch_url, Some(&second_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("New dock footage")
        );

        // Duplicate upload returns existing cut and leaves only 1 file on disk.
        let (status, headers, _) = app
            .post_multipart(
                "/add/",
                Some(&second_cookie),
                &[("title", "Duplicate copy")],
                &[("video", "dup.mp4", "video/mp4", &mp4)],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap().to_str().unwrap(), watch_url);
        assert_eq!(
            count_files_recursive(&app.state.config.data_dir.join("uploads")),
            1
        );

        // Non-MP4 file is rejected with form error.
        let (status, _, body) = app
            .post_multipart(
                "/add/",
                Some(&second_cookie),
                &[("title", "Not a movie")],
                &[("video", "brief.pdf", "application/pdf", b"%PDF-1.5")],
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(body).unwrap().contains("Choose an MP4"));

        // Other account cannot view the uploaded cut.
        let (status, _, _) = app.get(&watch_url, Some(&first_cookie)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn revisions_start_from_script_and_stay_immutable_per_account() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let director = app.create_user("director", None, false);
        let other = app.create_user("other", None, true);
        let dir_cookie = app.session_cookie_for(&director);
        let other_cookie = app.session_cookie_for(&other);

        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("demo.mp4");
        fs::write(&mp4_path, sample_mp4_bytes(1024)).unwrap();
        let manifest_path = media_dir.path().join("m.json");
        fs::write(
            &manifest_path,
            serde_json::to_string(&json!([{
                "title": "Port summary",
                "date": "2027-04-02",
                "cuts": [{
                    "path": mp4_path.to_str().unwrap(),
                    "label": "Main",
                    "chapters": [{"start": 0, "title": "Opening", "text": "Weekly harbor brief."}]
                }]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "director",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (_, _, home_bytes) = app.get("/", Some(&dir_cookie)).await;
        let watch_url = extract_link(&String::from_utf8(home_bytes).unwrap(), "/watch/");
        let story_url = watch_url.replace("/watch/", "/script/");

        app.post_form(
            &watch_url,
            Some(&dir_cookie),
            &[("at", "0.4"), ("text", "Trim opening"), ("action", "add")],
        )
        .await;

        let (status, _, script_bytes) = app.get(&story_url, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let mut project: Value = serde_json::from_slice(&script_bytes).unwrap();
        assert_eq!(project["scenes"][0]["say"], "Weekly harbor brief.");
        assert_eq!(project["scenes"][0]["notes"][0]["at"], 0.4);

        let (status, headers, editor_bytes) = app.get("/studio/", Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let editor_html = String::from_utf8(editor_bytes).unwrap();
        assert!(editor_html.contains("Save revision"));
        let csp = headers
            .get(CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.contains("script-src 'self' 'nonce-"));
        assert!(csp.contains("form-action 'none'"));
        assert!(editor_html.contains("<script nonce=\""));

        let (st1, _, b1) = app
            .post_json("/revisions/", Some(&dir_cookie), &project, &[])
            .await;
        assert_eq!(st1, StatusCode::CREATED);
        let first = serde_json::from_slice::<Value>(&b1).unwrap()["url"]
            .as_str()
            .unwrap()
            .to_owned();

        project["title"] = Value::String("Updated closing".into());
        let (st2, _, b2) = app
            .post_json("/revisions/", Some(&dir_cookie), &project, &[])
            .await;
        assert_eq!(st2, StatusCode::CREATED);
        let second = serde_json::from_slice::<Value>(&b2).unwrap()["url"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(first, second);

        let (_, _, first_json) = app.get(&first, Some(&dir_cookie)).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&first_json).unwrap()["title"],
            "Port summary"
        );

        let (_, _, rev_list) = app.get("/revisions/", Some(&dir_cookie)).await;
        assert!(
            String::from_utf8(rev_list)
                .unwrap()
                .contains("Updated closing")
        );

        let (_, _, other_list) = app.get("/revisions/", Some(&other_cookie)).await;
        assert!(
            !String::from_utf8(other_list)
                .unwrap()
                .contains("Updated closing")
        );
        for route in [&first, &second, &story_url] {
            let (st, _, _) = app.get(route, Some(&other_cookie)).await;
            assert_eq!(st, StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn scene_draft_reuses_recorded_audio_and_checks_fingerprint() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let director = app.create_user("director", None, false);
        let other = app.create_user("other", None, true);
        let dir_cookie = app.session_cookie_for(&director);
        let other_cookie = app.session_cookie_for(&other);

        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("scene.mp4");
        fs::write(&mp4_path, sample_mp4_bytes(1024)).unwrap();
        let manifest_path = media_dir.path().join("m.json");
        fs::write(
            &manifest_path,
            serde_json::to_string(&json!([{
                "title": "Berth check",
                "date": "2027-04-05",
                "cuts": [{
                    "path": mp4_path.to_str().unwrap(),
                    "label": "Main",
                    "chapters": [{"start": 0, "title": "Opening", "text": "Review this shot."}]
                }]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "director",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (_, _, home_bytes) = app.get("/", Some(&dir_cookie)).await;
        let watch_url = extract_link(&String::from_utf8(home_bytes).unwrap(), "/watch/");
        let endpoint = watch_url.replace("/watch/", "/scenes/");

        let (status, _, _) = app.get(&endpoint, Some(&dir_cookie)).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

        app.post_form(
            &watch_url,
            Some(&dir_cookie),
            &[
                ("at", "0.4"),
                ("action", "add"),
                ("text", "Review this frame"),
            ],
        )
        .await;

        let (status, _, body) = app.post_form(&endpoint, Some(&dir_cookie), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let draft: Value = serde_json::from_slice(&body).unwrap();
        let scene = &draft["scenes"][0];
        assert_eq!(scene["layout"], "image");
        assert!(
            scene["image"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );
        assert_eq!(scene["notes"][0]["text"], "Review this frame");
        assert_eq!(scene["audio"]["text"], scene["say"]);
        let audio_b64 = scene["audio"]["data"]
            .as_str()
            .unwrap()
            .strip_prefix("data:audio/wav;base64,")
            .unwrap();
        let wav = STANDARD.decode(audio_b64).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        let data_bytes = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as f64;
        let seconds = data_bytes / f64::from(2 * RATE);
        assert!((seconds - 1.0).abs() < 0.02);

        let (status, _, _) = app.post_form(&endpoint, Some(&other_cookie), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Replace file bytes -> fingerprint changes -> 404.
        fs::write(&mp4_path, b"file replaced").unwrap();
        let (status, _, _) = app.post_form(&endpoint, Some(&dir_cookie), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // ---------------------------------------------------------------------------
    // 2. Writing
    // ---------------------------------------------------------------------------

    fn sample_brief() -> Value {
        json!({
            "audience": "Operations",
            "decision": "Authorize the trial",
            "facts": "Gate log records a 40 minute wait.\nTarget is 15 minutes.",
            "target": 45,
            "direction": ""
        })
    }

    fn sample_plan() -> Value {
        json!({
            "openings": ["Show the queue", "Start at the gate"],
            "choice": 1,
            "reason": "The delay makes the decision concrete.",
            "arc": ["Wait", "Evidence", "Goal", "Action", "Ask"],
            "cautions": ["The target is untested."]
        })
    }

    #[tokio::test]
    async fn writer_tool_only_visible_to_configured_owner() {
        let plan = sample_plan();
        let plan_out = serde_json::to_vec(&plan).unwrap();
        let runner = MockRunner::new(move |_, _, _, _, _, _, _| Ok(plan_out.clone()));
        let app = TestApp::new(runner);
        let owner = app.create_user("lead", None, true);
        let member = app.create_user("member", None, false);
        let owner_cookie = app.session_cookie_for(&owner);
        let member_cookie = app.session_cookie_for(&member);

        let (_, _, home) = app.get("/", Some(&owner_cookie)).await;
        assert!(!String::from_utf8(home).unwrap().contains("?write=1"));
        let (status, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Enable writer tool.
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let (_, _, home) = app.get("/", Some(&owner_cookie)).await;
        assert!(
            String::from_utf8(home)
                .unwrap()
                .contains("Draft with Local writer")
        );
        let (_, _, studio) = app.get("/studio/", Some(&owner_cookie)).await;
        assert!(
            String::from_utf8(studio)
                .unwrap()
                .contains("/assets/writer.js")
        );

        // Member never sees writer and gets 404.
        let (_, _, m_home) = app.get("/", Some(&member_cookie)).await;
        assert!(!String::from_utf8(m_home).unwrap().contains("?write=1"));
        let (_, _, m_studio) = app.get("/studio/", Some(&member_cookie)).await;
        assert!(
            !String::from_utf8(m_studio)
                .unwrap()
                .contains("/assets/writer.js")
        );
        let (status, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&member_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Anonymous redirects to login.
        let (status, _, _) = app
            .post_json(
                "/writer/plan/",
                None,
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::FOUND);
    }

    #[tokio::test]
    async fn writer_submits_only_chosen_text_and_never_leaks_bad_reply() {
        let mode = Arc::new(Mutex::new("plan"));
        let mode_c = Arc::clone(&mode);
        let plan = sample_plan();
        let plan_c = plan.clone();
        let runner = MockRunner::new(move |_prog, _args, _cwd, _env, stdin, _timeout, _max_out| {
            let req_str = String::from_utf8(stdin.unwrap()).unwrap();
            assert!(!req_str.contains("PRIVATE_MARKER"));
            let req: Value = serde_json::from_str(&req_str).unwrap();
            assert_eq!(req["stage"], "plan");
            assert_eq!(req["schema"]["type"], "object");
            assert!(
                req["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("Gate log")
            );
            if *mode_c.lock().unwrap() == "plan" {
                Ok(serde_json::to_vec(&plan_c).unwrap())
            } else {
                Ok(b"PRIVATE_MARKER".to_vec())
            }
        });
        let app = TestApp::new(runner);
        let owner = app.create_user("lead", None, true);
        let owner_cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let mut brief = sample_brief();
        brief["profile"] = Value::String("PRIVATE_MARKER".into());
        let (status, _, body) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": brief, "media": "PRIVATE_MARKER"}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), plan);

        *mode.lock().unwrap() = "leak";
        let (status, _, body) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!String::from_utf8(body).unwrap().contains("PRIVATE_MARKER"));
    }

    #[tokio::test]
    async fn writer_bad_input_never_runs_adapter() {
        let runner = MockRunner::new(|_, _, _, _, _, _, _| Ok(b"{}".to_vec()));
        let app = TestApp::new(runner.clone());
        let owner = app.create_user("lead", None, true);
        let owner_cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let (st, _, _) = app
            .post_json(
                "/writer/revise/",
                Some(&owner_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _, _) = app
            .post_json(
                "/writer/unexpected/",
                Some(&owner_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (st, _, _) = app.get("/writer/plan/", Some(&owner_cookie)).await;
        assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);

        let mut bad_brief = sample_brief();
        bad_brief["facts"] = Value::String("   ".into());
        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": bad_brief}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Limit + 1 facts (81 lines) and control char rejected.
        let mut too_many = sample_brief();
        too_many["facts"] = Value::String(
            (1..=81)
                .map(|i| format!("Line {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": too_many}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Bad UTF-8 rejected.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/writer/plan/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &owner_cookie)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(vec![0xff, 0xfe, 0xfd]))
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        assert_eq!(runner.count(), 0);
    }

    #[tokio::test]
    async fn writer_partial_scene_revision_keeps_layout_and_strips_private_fields() {
        let reply = json!({
            "headline": "Test the change",
            "lines": ["Try it", "Report"],
            "spoken": ["Try it.", "Then report."],
            "check": "Confirm who reports."
        });
        let reply_bytes = serde_json::to_vec(&reply).unwrap();
        let runner = MockRunner::new(move |_, _, _, _, stdin, _, _| {
            let raw = String::from_utf8(stdin.unwrap()).unwrap();
            assert!(!raw.contains("PRIVATE_MARKER"));
            let req: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(req["stage"], "scene");
            assert!(
                req["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("Approved trial")
            );
            Ok(reply_bytes.clone())
        });
        let app = TestApp::new(runner);
        let owner = app.create_user("lead", None, true);
        let owner_cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let mut scene = json!({
            "layout": "steps",
            "headline": "Next steps",
            "body": "One\nTwo",
            "spoken": "Try it.\nThen report.",
            "source": "Approved trial",
            "value": "",
            "data": "",
            "logo": "PRIVATE_MARKER"
        });
        let (st, _, body) = app
            .post_json(
                "/writer/scene/",
                Some(&owner_cookie),
                &json!({"scene": scene, "direction": "Make the heading specific"}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), reply);

        let (st, _, _) = app
            .post_json(
                "/writer/scene/",
                Some(&owner_cookie),
                &json!({"scene": scene, "direction": ""}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        scene["layout"] = Value::String("decision".into());
        let (st, _, _) = app
            .post_json(
                "/writer/scene/",
                Some(&owner_cookie),
                &json!({"scene": scene, "direction": "Shorten"}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn writer_rejects_concurrent_pass_with_409() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("lead", None, true);
        let owner_cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let _hold = app.state.writer_busy.clone().try_acquire_owned().unwrap();
        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::CONFLICT);
    }

    // ---------------------------------------------------------------------------
    // 3. Narration
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn narration_disabled_until_configured_and_owned_then_caches_beats() {
        let allowed: HashSet<&'static str> = ["First beat.", "Second beat.", "Closing."].into();
        let runner = MockRunner::new(move |_prog, args, _cwd, _env, stdin, _timeout, _max_out| {
            let line = String::from_utf8(stdin.unwrap()).unwrap();
            assert!(allowed.contains(line.trim()), "unexpected line: {line}");
            let dest = PathBuf::from(&args[0]);
            fs::write(dest, non_silent_24k_wav(0.5)).unwrap();
            Ok(Vec::new())
        });
        let app = TestApp::new(runner.clone());
        let owner = app.create_user("producer", None, true);
        let other = app.create_user("other", None, false);
        let owner_cookie = app.session_cookie_for(&owner);
        let other_cookie = app.session_cookie_for(&other);

        let sentences = vec!["First beat.\nSecond beat.", "Closing."];
        let payload = json!({"lines": sentences, "source": "Never sent"});

        let (st, _, _) = app
            .post_json("/narrate/", Some(&owner_cookie), &payload, &[])
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Configure narrator adapter.
        let tools = app.state.config.data_dir.join("tools");
        let adapter = tools.join("voice-fixture");
        make_executable_stub(&adapter);
        fs::write(
            tools.join("narrator.json"),
            serde_json::to_string(&json!({
                "adapter": adapter.to_str().unwrap(),
                "model": "fixture",
                "name": "Sample voice"
            }))
            .unwrap(),
        )
        .unwrap();

        let (_, _, owner_studio) = app.get("/studio/", Some(&owner_cookie)).await;
        assert!(
            String::from_utf8(owner_studio)
                .unwrap()
                .contains("Sample voice")
        );

        let (_, _, other_studio) = app.get("/studio/", Some(&other_cookie)).await;
        assert!(
            !String::from_utf8(other_studio)
                .unwrap()
                .contains("Sample voice")
        );
        let (st, _, _) = app
            .post_json("/narrate/", Some(&other_cookie), &payload, &[])
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (st, _, _) = app.post_json("/narrate/", None, &payload, &[]).await;
        assert_eq!(st, StatusCode::FOUND);

        // First narration generates 3 beats.
        let (st, _, body1) = app
            .post_json("/narrate/", Some(&owner_cookie), &payload, &[])
            .await;
        assert_eq!(st, StatusCode::OK);
        let result1 = serde_json::from_slice::<Value>(&body1).unwrap()["audio"].clone();
        assert_eq!(result1[0]["text"], "First beat.\nSecond beat.");
        assert_eq!(result1[1]["text"], "Closing.");
        assert_eq!(result1[0]["cues"].as_array().unwrap().len(), 2);
        assert!(
            result1[0]["data"]
                .as_str()
                .unwrap()
                .starts_with("data:audio/wav;base64,")
        );
        assert_eq!(runner.count(), 3);

        // Second narration reuses beat cache (no extra adapter invocations).
        let (st, _, body2) = app
            .post_json("/narrate/", Some(&owner_cookie), &payload, &[])
            .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body2).unwrap()["audio"],
            result1
        );
        assert_eq!(runner.count(), 3);

        // Edge rejections: empty line, > 2000 chars, > 12000 total, bad speaker.
        let too_long_line = "a".repeat(2001);
        let many_lines: Vec<String> = (0..7).map(|_| "b".repeat(1800)).collect();
        for bad in [
            json!({"lines": [""]}),
            json!({"lines": [too_long_line]}),
            json!({"lines": many_lines}),
            json!({"lines": ["Ok."], "speaker": 1}),
        ] {
            let (st, _, _) = app
                .post_json("/narrate/", Some(&owner_cookie), &bad, &[])
                .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad}");
        }
    }

    // ---------------------------------------------------------------------------
    // 4. Required Table Test: every address x (nobody, invited person, owner)
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn access_matrix_covers_every_route_for_nobody_member_and_owner() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());

        let owner = app.create_user("owner", Some("OwnerPass#2027"), true);
        let member = app.create_user("invited", Some("MemberPass#2027"), false);
        let pending = app.create_user("pending", None, false);
        let owner_cookie = app.session_cookie_for(&owner);
        let member_cookie = app.session_cookie_for(&member);

        // Configure writer and narrator tools for owner so /writer/ and /narrate/ distinguish roles clearly.
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Matrix writer").unwrap();
        let narrator_bin = tools.join("narrator-bin");
        make_executable_stub(&narrator_bin);
        fs::write(
            tools.join("narrator.json"),
            serde_json::to_string(&json!({
                "adapter": narrator_bin.to_str().unwrap(),
                "name": "Matrix voice",
                "model": "m1"
            }))
            .unwrap(),
        )
        .unwrap();

        // Seed owner-owned film, cut, attachment (.brief.json), revision, and production.
        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("owner.mp4");
        let mp4_bytes = sample_mp4_bytes(1024);
        fs::write(&mp4_path, &mp4_bytes).unwrap();
        let brief_path = media_dir.path().join("deck.brief.json");
        fs::write(&brief_path, r#"{"version":1,"title":"Deck","scenes":[]}"#).unwrap();
        let manifest_path = media_dir.path().join("manifest.json");
        fs::write(
            &manifest_path,
            serde_json::to_string(&json!([{
                "title": "Owner Film",
                "date": "2027-05-01",
                "cuts": [{
                    "path": mp4_path.to_str().unwrap(),
                    "label": "Main",
                    "chapters": [{"start": 0, "title": "Opening", "text": "Hello harbor."}]
                }],
                "files": [{"path": brief_path.to_str().unwrap(), "label": "Source"}]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest_path,
            "owner",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (film_id, cut_id, att_id) = app
            .state
            .db
            .run_sync(|conn| {
                let films = db::list_films_with_cuts(conn, owner.id)?;
                let (film, cuts) = &films[0];
                let atts = db::list_attachments_for_film(conn, film.id)?;
                Ok((film.id, cuts[0].id, atts[0].id))
            })
            .unwrap();

        let rev_id = app
            .state
            .db
            .run_sync(|conn| {
                db::create_revision(
                    conn,
                    owner.id,
                    "Owner Rev",
                    None,
                    r#"{"version":1,"title":"Owner Rev","scenes":[{"title":"A"}]}"#,
                    1,
                )
            })
            .unwrap();

        let zip_data = build_valid_production_zip("Owner Prod", &mp4_bytes);
        let (st, _, prod_resp) = app
            .post_multipart(
                "/produce/",
                Some(&owner_cookie),
                &[],
                &[("packet", "production.zip", "application/zip", &zip_data)],
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        let assemble_path = serde_json::from_slice::<Value>(&prod_resp).unwrap()["source"]
            .as_str()
            .unwrap()
            .to_owned();
        let prod_id = assemble_path
            .trim_matches('/')
            .split('/')
            .nth(1)
            .unwrap()
            .to_owned();

        // Every route in ROUTE_POLICIES: (policy_name, method, path, nobody, invited, owner).
        // Note: owned objects belong to `owner`, so `invited` gets 404 on owner-owned objects,
        // 403 on OwnerOnly routes, and 404 on OwnerTool routes.
        let cases: Vec<(&str, Method, String, StatusCode, StatusCode, StatusCode)> = vec![
            (
                "favicon",
                Method::GET,
                "/favicon.ico".into(),
                StatusCode::NO_CONTENT,
                StatusCode::NO_CONTENT,
                StatusCode::NO_CONTENT,
            ),
            (
                "asset",
                Method::GET,
                "/assets/style.css".into(),
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "login",
                Method::GET,
                "/login/".into(),
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "logout",
                Method::POST,
                "/logout/".into(),
                StatusCode::FOUND,
                StatusCode::FOUND,
                StatusCode::FOUND,
            ),
            (
                "activate",
                Method::GET,
                format!("/activate/{}/", pending.id),
                StatusCode::OK,
                StatusCode::FOUND,
                StatusCode::FOUND,
            ),
            (
                "home",
                Method::GET,
                "/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "watch",
                Method::GET,
                format!("/watch/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "movie",
                Method::GET,
                format!("/movie/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "poster",
                Method::GET,
                format!("/poster/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "file",
                Method::GET,
                format!("/file/{}/", att_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "summary",
                Method::GET,
                format!("/notes/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "add",
                Method::GET,
                "/add/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "add-cut",
                Method::GET,
                format!("/add/{}/", film_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "editor",
                Method::GET,
                "/studio/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "brand",
                Method::GET,
                "/brand/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "revisions",
                Method::GET,
                "/revisions/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "revision",
                Method::GET,
                format!("/revision/{}/", rev_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "script",
                Method::GET,
                format!("/script/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "source",
                Method::GET,
                format!("/source/{}/", att_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "scenes",
                Method::POST,
                format!("/scenes/{}/", cut_id.hyphenated()),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "produce",
                Method::POST,
                "/produce/".into(),
                StatusCode::FOUND,
                StatusCode::BAD_REQUEST,
                StatusCode::BAD_REQUEST,
            ),
            (
                "assemble",
                Method::GET,
                format!("/assemble/{prod_id}/"),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "deliver",
                Method::GET,
                format!("/deliver/{prod_id}/packet/"),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ),
            (
                "password",
                Method::GET,
                "/password/".into(),
                StatusCode::FOUND,
                StatusCode::OK,
                StatusCode::OK,
            ),
            (
                "accounts",
                Method::GET,
                "/accounts/".into(),
                StatusCode::FOUND,
                StatusCode::FORBIDDEN,
                StatusCode::OK,
            ),
            (
                "member",
                Method::POST,
                format!("/accounts/{}/setup/", pending.id),
                StatusCode::FOUND,
                StatusCode::FORBIDDEN,
                StatusCode::OK,
            ),
            (
                "writer",
                Method::POST,
                "/writer/plan/".into(),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::BAD_REQUEST,
            ),
            (
                "narrate",
                Method::POST,
                "/narrate/".into(),
                StatusCode::FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::BAD_REQUEST,
            ),
        ];

        // Guarantee this table covers every single route in the central ROUTE_POLICIES table.
        let covered: HashSet<&str> = cases.iter().map(|c| c.0).collect();
        let expected: HashSet<&str> = ROUTE_POLICIES.iter().map(|p| p.name).collect();
        assert_eq!(covered, expected, "table test must cover every route");

        for (name, method, path, exp_nobody, exp_member, exp_owner) in cases {
            for (role, cookie, expected_status) in [
                ("nobody", None, exp_nobody),
                ("invited", Some(member_cookie.clone()), exp_member),
                ("owner", Some(owner_cookie.clone()), exp_owner),
            ] {
                // Recreate fresh sessions before logout tests so subsequent rows still have valid cookies.
                let active_cookie = if name == "logout" {
                    match role {
                        "invited" => Some(app.session_cookie_for(&member)),
                        "owner" => Some(app.session_cookie_for(&owner)),
                        _ => None,
                    }
                } else {
                    cookie
                };
                let mut builder = Request::builder()
                    .method(method.clone())
                    .uri(&path)
                    .header(HOST, TEST_HOST);
                if method != Method::GET && method != Method::HEAD {
                    builder = builder.header(ORIGIN, TEST_ORIGIN);
                }
                if let Some(ref c) = active_cookie {
                    builder = builder.header(COOKIE, c);
                }
                let body = if name == "produce" {
                    builder = builder.header(
                        CONTENT_TYPE,
                        "multipart/form-data; boundary=----EmptyBoundary",
                    );
                    Body::from("------EmptyBoundary--\r\n")
                } else if name == "writer" || name == "narrate" {
                    builder = builder.header(CONTENT_TYPE, "application/json");
                    Body::from("{}")
                } else {
                    Body::empty()
                };
                let (actual, _, _) = app.send(builder.body(body).unwrap()).await;
                assert_eq!(
                    actual, expected_status,
                    "route={name} method={method} path={path} role={role}"
                );
            }
        }
    }

    // ---------------------------------------------------------------------------
    // 5. Required Django PBKDF2 hash test with fixed salt computed via pbkdf2 crate
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn django_pbkdf2_password_hash_from_fixed_salt_works_for_login() {
        let salt = "FixedSaltTest000000001";
        let secret = "Harbor!Crane#2027";
        let rounds = 5_000u32;

        // Independently compute Django's exact pbkdf2_sha256$rounds$salt$base64 format.
        let mut derived = [0u8; 32];
        pbkdf2_hmac::<Sha256>(secret.as_bytes(), salt.as_bytes(), rounds, &mut derived);
        let django_encoded = format!("pbkdf2_sha256${rounds}${salt}${}", STANDARD.encode(derived));

        assert!(verify_password(secret, &django_encoded));
        assert!(!verify_password("Harbor!Crane#2028", &django_encoded));
        assert!(!verify_password("", &django_encoded));
        assert!(!verify_password(secret, "md5$abc$def"));

        // Verify default production rounds produce Django 5.2 format (1,000,000 rounds).
        let fresh = hash_password("QuickCheck!9", DJANGO_PBKDF2_ROUNDS);
        let parts: Vec<&str> = fresh.split('$').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "pbkdf2_sha256");
        assert_eq!(parts[1], "1000000");
        assert_eq!(parts[2].len(), 22);
        assert_eq!(STANDARD.decode(parts[3]).unwrap().len(), 32);
        assert!(verify_password("QuickCheck!9", &fresh));

        // Store the Django-formatted hash directly in SQLite and sign in through POST /login/.
        let app = TestApp::new(default_media_runner());
        app.state
            .db
            .run_sync(|conn| db::create_user(conn, "skipper", &django_encoded, true))
            .unwrap();

        let (st, headers, _) = app
            .post_form(
                "/login/",
                None,
                &[("username", "skipper"), ("password", secret)],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(headers.get(LOCATION).unwrap(), "/");

        let set_cookie = headers.get(SET_COOKIE).unwrap().to_str().unwrap();
        assert!(set_cookie.starts_with(&format!("{}=", app.state.config.session_cookie_name())));
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        assert!(!set_cookie.to_ascii_lowercase().contains("max-age"));
        assert!(!set_cookie.to_ascii_lowercase().contains("expires"));

        // Confirm raw cookie secret is NOT stored in django_session; only its SHA-256 hash is stored.
        let cookie_pair = set_cookie.split(';').next().unwrap();
        let raw_secret = cookie_pair.split_once('=').unwrap().1;
        let stored_keys: Vec<String> = app
            .state
            .db
            .run_sync(|conn| {
                let mut stmt = conn.prepare("SELECT session_key FROM django_session")?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .unwrap();
        assert_eq!(stored_keys.len(), 1);
        assert_ne!(stored_keys[0], raw_secret);
        assert_eq!(stored_keys[0], sha256_hex(raw_secret.as_bytes()));

        // Wrong password stays on login page with 200 and no session cookie.
        let (st_bad, hdr_bad, body_bad) = app
            .post_form(
                "/login/",
                None,
                &[("username", "skipper"), ("password", "wrong-password")],
            )
            .await;
        assert_eq!(st_bad, StatusCode::OK);
        assert!(hdr_bad.get(SET_COOKIE).is_none());
        assert!(
            String::from_utf8(body_bad)
                .unwrap()
                .contains("correct username and password")
        );
    }

    // ---------------------------------------------------------------------------
    // 6. Required Range Requests test (start, middle, end, beyond end, several ranges)
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn movie_range_requests_start_middle_end_beyond_and_several_ranges() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("ranges.mp4");
        let data = sample_mp4_bytes(1000);
        fs::write(&mp4_path, &data).unwrap();
        let manifest = media_dir.path().join("m.json");
        fs::write(
            &manifest,
            serde_json::to_string(&json!([{
                "title": "Range check",
                "date": "2027-06-01",
                "cuts": [{"path": mp4_path.to_str().unwrap(), "label": "Main"}]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest,
            "owner",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (_, _, home) = app.get("/", Some(&cookie)).await;
        let watch_url = extract_link(&String::from_utf8(home).unwrap(), "/watch/");
        let movie_url = watch_url.replace("/watch/", "/movie/");

        // Start range.
        let req = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "bytes=0-15")
            .body(Body::empty())
            .unwrap();
        let (st, hdrs, body) = app.send(req).await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(hdrs.get(CONTENT_RANGE).unwrap(), "bytes 0-15/1000");
        assert_eq!(hdrs.get(CONTENT_LENGTH).unwrap(), "16");
        assert_eq!(body, &data[0..16]);

        // Middle range.
        let req = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "bytes=200-249")
            .body(Body::empty())
            .unwrap();
        let (st, hdrs, body) = app.send(req).await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(hdrs.get(CONTENT_RANGE).unwrap(), "bytes 200-249/1000");
        assert_eq!(body, &data[200..250]);

        // End open range, suffix range, and clamped end range.
        for (hdr, exp_range, exp_slice) in [
            ("bytes=980-", "bytes 980-999/1000", &data[980..1000]),
            ("bytes=-25", "bytes 975-999/1000", &data[975..1000]),
            ("bytes=990-5000", "bytes 990-999/1000", &data[990..1000]),
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(&movie_url)
                .header(HOST, TEST_HOST)
                .header(COOKIE, &cookie)
                .header(RANGE, hdr)
                .body(Body::empty())
                .unwrap();
            let (st, hdrs, body) = app.send(req).await;
            assert_eq!(st, StatusCode::PARTIAL_CONTENT, "hdr={hdr}");
            assert_eq!(hdrs.get(CONTENT_RANGE).unwrap(), exp_range);
            assert_eq!(body, exp_slice);
        }

        // Beyond the end, reversed, zero suffix, malformed -> 416.
        for bad in [
            "bytes=1000-",
            "bytes=5000-6000",
            "bytes=50-10",
            "bytes=-0",
            "items=0-5",
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(&movie_url)
                .header(HOST, TEST_HOST)
                .header(COOKIE, &cookie)
                .header(RANGE, bad)
                .body(Body::empty())
                .unwrap();
            let (st, hdrs, _) = app.send(req).await;
            assert_eq!(st, StatusCode::RANGE_NOT_SATISFIABLE, "bad={bad}");
            assert_eq!(hdrs.get(CONTENT_RANGE).unwrap(), "bytes */1000");
        }

        // Several ranges -> 206 multipart/byteranges with exact slices and Content-Length.
        let req = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "bytes=0-9, 100-109, -10")
            .body(Body::empty())
            .unwrap();
        let (st, hdrs, body) = app.send(req).await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        let ct = hdrs.get(CONTENT_TYPE).unwrap().to_str().unwrap();
        let boundary = ct
            .strip_prefix("multipart/byteranges; boundary=")
            .expect("multipart/byteranges header");
        assert_eq!(
            hdrs.get(CONTENT_LENGTH)
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            body.len()
        );
        let marker = format!("--{boundary}").into_bytes();
        let mut slices = Vec::new();
        let mut pos = 0;
        while let Some(idx) = body[pos..].windows(marker.len()).position(|w| w == marker) {
            let after = pos + idx + marker.len();
            if body[after..].starts_with(b"--") {
                break;
            }
            let part_start = after + 2; // skip \r\n
            let hdr_end = body[part_start..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .unwrap();
            let hdr_str = std::str::from_utf8(&body[part_start..part_start + hdr_end]).unwrap();
            let data_start = part_start + hdr_end + 4;
            let next_boundary = body[data_start..]
                .windows(marker.len())
                .position(|w| w == marker)
                .unwrap();
            let part_data = &body[data_start..data_start + next_boundary - 2]; // strip trailing \r\n
            slices.push((hdr_str.to_owned(), part_data.to_vec()));
            pos = data_start + next_boundary;
        }
        assert_eq!(slices.len(), 3);
        assert!(slices[0].0.contains("Content-Range: bytes 0-9/1000"));
        assert_eq!(slices[0].1, &data[0..10]);
        assert!(slices[1].0.contains("Content-Range: bytes 100-109/1000"));
        assert_eq!(slices[1].1, &data[100..110]);
        assert!(slices[2].0.contains("Content-Range: bytes 990-999/1000"));
        assert_eq!(slices[2].1, &data[990..1000]);

        // HEAD with several ranges returns 206, exact Content-Length, and empty body.
        let req = Request::builder()
            .method(Method::HEAD)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "bytes=0-9, 100-109")
            .body(Body::empty())
            .unwrap();
        let (st, hdrs, head_body) = app.send(req).await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert!(
            hdrs.get(CONTENT_LENGTH)
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap()
                > 20
        );
        assert!(head_body.is_empty());
    }

    // ---------------------------------------------------------------------------
    // 7. Required Broken Upload Test: stops halfway, leaves nothing behind
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn broken_upload_halfway_leaves_nothing_behind() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        let boundary = "----HalfwayBoundary";
        let partial_upload = format!(
            "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"title\"\r\n\r\n\
         Interrupted cut\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"video\"; filename=\"broken.mp4\"\r\n\
         Content-Type: video/mp4\r\n\r\n\
         FTYP_TEST_MP4_HALFWAY_BYTES_WITHOUT_CLOSING_BOUNDARY"
        );

        // 1. Truncated stream to /add/
        let req = Request::builder()
            .method(Method::POST)
            .uri("/add/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &cookie)
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(partial_upload))
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            count_files_recursive(&app.state.config.data_dir.join("uploads")),
            0
        );

        // 2. Truncated stream to /produce/
        let partial_zip = format!(
            "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"packet\"; filename=\"cut.zip\"\r\n\
         Content-Type: application/zip\r\n\r\n\
         PK\x03\x04TRUNCATED_PRODUCTION_ZIP"
        );
        let req = Request::builder()
            .method(Method::POST)
            .uri("/produce/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &cookie)
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(partial_zip))
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            count_files_recursive(&app.state.config.data_dir.join("productions")),
            0
        );

        // 3. Real streaming upload that writes > 128 KB to disk then fails mid-stream with I/O error.
        struct FailingUploadReader {
            header: Vec<u8>,
            sent_header: bool,
            chunks_left: usize,
        }
        impl tokio::io::AsyncRead for FailingUploadReader {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                if !self.sent_header {
                    self.sent_header = true;
                    buf.put_slice(&self.header);
                    return std::task::Poll::Ready(Ok(()));
                }
                if self.chunks_left > 0 {
                    self.chunks_left -= 1;
                    let n = buf.remaining().min(16 * 1024);
                    buf.put_slice(&vec![0x5Au8; n]);
                    return std::task::Poll::Ready(Ok(()));
                }
                std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "simulated mid-upload disconnect",
                )))
            }
        }
        let header = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"title\"\r\n\r\n\
             Streamed cut\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"video\"; filename=\"streamed.mp4\"\r\n\
             Content-Type: video/mp4\r\n\r\n\
             FTYP_TEST_MP4"
        )
        .into_bytes();
        let stream_body =
            Body::from_stream(tokio_util::io::ReaderStream::new(FailingUploadReader {
                header,
                sent_header: false,
                chunks_left: 10,
            }));
        let req = Request::builder()
            .method(Method::POST)
            .uri("/add/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &cookie)
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(stream_body)
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            count_files_recursive(&app.state.config.data_dir.join("uploads")),
            0
        );
    }

    // ---------------------------------------------------------------------------
    // 8. Origin CSRF check, Security Headers, Activation, Password Rules, Productions
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn origin_header_enforced_on_non_safe_requests_and_security_headers_set() {
        let app = TestApp::new(default_media_runner());

        // Missing, null, and mismatched Origins -> 403 with human-readable sentence.
        for origin in [
            None,
            Some("null"),
            Some("https://evil.example"),
            Some("http://127.0.0.1:9999"),
        ] {
            let mut b = Request::builder()
                .method(Method::POST)
                .uri("/login/")
                .header(HOST, TEST_HOST);
            if let Some(o) = origin {
                b = b.header(ORIGIN, o);
            }
            let (st, hdrs, body) = app.send(b.body(Body::empty()).unwrap()).await;
            assert_eq!(st, StatusCode::FORBIDDEN, "origin={origin:?}");
            assert_eq!(String::from_utf8(body).unwrap(), ORIGIN_REJECT_MESSAGE);
            assert_eq!(hdrs.get(REFERRER_POLICY).unwrap(), "same-origin");
            assert_eq!(hdrs.get(X_FRAME_OPTIONS).unwrap(), "DENY");
            assert_eq!(hdrs.get(X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
            assert_eq!(
                hdrs.get("x-brief-studio").unwrap(),
                app.state.config.instance_id.as_str()
            );
            assert_eq!(
                hdrs.get("cross-origin-resource-policy").unwrap(),
                "same-origin"
            );
            assert!(hdrs.get(CONTENT_SECURITY_POLICY).is_some());
        }

        // Disallowed Host header -> 400.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/login/")
            .header(HOST, "evil.example:8741")
            .body(Body::empty())
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn activation_lifecycle_expiry_password_rules_and_password_change_invalidates_other_sessions()
     {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let setup_file = app.state.config.data_dir.join("Set up Brief Studio.html");
        fs::write(&setup_file, b"setup").unwrap();

        let now = Utc::now();
        let expired_token = make_activation_token(
            &app.state.config.signing_key,
            &owner,
            now - ChronoDuration::seconds(3601),
        );
        assert!(!check_activation_token(
            &app.state.config.signing_key,
            &owner,
            &expired_token,
            now
        ));

        let (st, _, body) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &expired_token),
                    ("new_password1", "ValidHarbor#2027"),
                    ("new_password2", "ValidHarbor#2027"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("Setup link expired")
        );

        // Password validators isolate each rule: short, numeric, common, and username-similar.
        assert!(
            validate_password("Qx!9zK2", &owner)
                .iter()
                .any(|e| e.contains("at least 8"))
        );
        assert!(
            validate_password("8392047165", &owner)
                .iter()
                .any(|e| e.contains("entirely numeric"))
        );
        assert!(
            validate_password("password", &owner)
                .iter()
                .any(|e| e.contains("too common"))
        );
        assert!(
            validate_password("Owner!23", &owner)
                .iter()
                .any(|e| e.contains("too similar"))
        );
        assert!(validate_password("ValidHarbor#2027", &owner).is_empty());

        // Valid token activates owner, removes setup file, signs in, and cannot be reused.
        let valid_token = make_activation_token(&app.state.config.signing_key, &owner, now);
        let (st, hdrs, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &valid_token),
                    ("new_password1", "ValidHarbor#2027"),
                    ("new_password2", "ValidHarbor#2027"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(hdrs.get(LOCATION).unwrap(), "/");
        assert!(!setup_file.exists());

        let owner_after = app
            .state
            .db
            .run_sync(|conn| db::get_user_by_id(conn, owner.id))
            .unwrap()
            .unwrap();
        let cookie_a = app.session_cookie_for(&owner_after);
        let cookie_b = app.session_cookie_for(&owner_after);

        // Reusing activation route after activation redirects to /login/.
        let (st, hdrs, _) = app.get(&format!("/activate/{}/", owner.id), None).await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(hdrs.get(LOCATION).unwrap(), "/login/");

        // Changing password keeps current session (rotated) and invalidates second session.
        let (st, hdrs, _) = app
            .post_form(
                "/password/",
                Some(&cookie_a),
                &[
                    ("old_password", "ValidHarbor#2027"),
                    ("new_password1", "SecondHarbor#2028"),
                    ("new_password2", "SecondHarbor#2028"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        let rotated = hdrs
            .get(SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();

        let (st_ok, _, _) = app.get("/", Some(&rotated)).await;
        assert_eq!(st_ok, StatusCode::OK);
        let (st_revoked, _, _) = app.get("/", Some(&cookie_b)).await;
        assert_eq!(st_revoked, StatusCode::FOUND);
    }

    #[tokio::test]
    async fn production_zip_produce_assemble_deliver_and_linked_next_cut() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        let mp4_1 = sample_mp4_bytes(1024);
        let zip_1 = build_valid_production_zip("Single scene pilot", &mp4_1);
        let (st, _, body) = app
            .post_multipart(
                "/produce/",
                Some(&cookie),
                &[],
                &[("packet", "production.zip", "application/zip", &zip_1)],
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        let resp1: Value = serde_json::from_slice(&body).unwrap();
        let watch1 = resp1["watch"].as_str().unwrap().to_owned();
        let assemble1 = resp1["source"].as_str().unwrap().to_owned();
        let prod1_id = assemble1
            .trim_matches('/')
            .split('/')
            .nth(1)
            .unwrap()
            .to_owned();

        // Download all 6 delivery parts and verify attachment headers + non-empty bytes.
        for part in ["movie", "deck", "brief", "voice", "source", "packet"] {
            let url = format!("/deliver/{prod1_id}/{part}/");
            let (st, hdrs, bytes) = app.get(&url, Some(&cookie)).await;
            assert_eq!(st, StatusCode::OK, "part={part}");
            assert!(
                hdrs.get(CONTENT_DISPOSITION)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .contains("attachment")
            );
            assert!(!bytes.is_empty());
            let (hst, hhdrs, hbytes) = app.head(&url, Some(&cookie)).await;
            assert_eq!(hst, StatusCode::OK);
            assert_eq!(hhdrs.get(CONTENT_LENGTH).unwrap(), &bytes.len().to_string());
            assert!(hbytes.is_empty());
        }
        let (st_bad, _, _) = app
            .get(&format!("/deliver/{prod1_id}/unknown/"), Some(&cookie))
            .await;
        assert_eq!(st_bad, StatusCode::NOT_FOUND);

        // Add note to cut 1, then assemble merges note into scene 0.
        app.post_form(
            &watch1,
            Some(&cookie),
            &[
                ("at", "0.25"),
                ("text", "Move the deadline"),
                ("action", "add"),
            ],
        )
        .await;
        let (st, _, assembled_bytes) = app.get(&assemble1, Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK);
        let assembled: Value = serde_json::from_slice(&assembled_bytes).unwrap();
        assert_eq!(
            assembled["scenes"][0]["notes"][0]["text"],
            "Move the deadline"
        );
        assert_eq!(assembled["scenes"][0]["notes"][0]["at"], 0.25);

        // Import form action redirects to watch page for valid ZIP and /add/ for invalid ZIP.
        let (st, hdrs, _) = app
            .post_multipart(
                "/produce/",
                Some(&cookie),
                &[("action", "import")],
                &[("packet", "production.zip", "application/zip", &zip_1)],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(hdrs.get(LOCATION).unwrap().to_str().unwrap(), watch1);

        let (st, hdrs, _) = app
            .post_multipart(
                "/produce/",
                Some(&cookie),
                &[("action", "import")],
                &[("packet", "bad.zip", "application/zip", b"not-a-zip")],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(hdrs.get(LOCATION).unwrap(), "/add/");

        // Second cut attached to same parent production updates film cover to Cut 2.
        let mut mp4_2 = sample_mp4_bytes(1024);
        mp4_2[500] ^= 0x55;
        let zip_2 = build_valid_production_zip("Single scene pilot", &mp4_2);
        let (st, _, body2) = app
            .post_multipart(
                "/produce/",
                Some(&cookie),
                &[("parent", &prod1_id)],
                &[("packet", "production.zip", "application/zip", &zip_2)],
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        let watch2 = serde_json::from_slice::<Value>(&body2).unwrap()["watch"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(watch1, watch2);

        let (_, _, home_bytes) = app.get("/", Some(&cookie)).await;
        assert_eq!(
            extract_link(&String::from_utf8(home_bytes).unwrap(), "/watch/"),
            watch2
        );
    }

    // ---------------------------------------------------------------------------
    // 9. SQLite Django Compatibility, CLI Commands, InstanceLock, Media & Schema Edges
    // ---------------------------------------------------------------------------

    #[test]
    fn sqlite_schema_uuids_dates_cli_and_instance_lock() {
        let root = TempDir::new().unwrap();
        let data = TempDir::new().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(data.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }

        // Port boundaries: 1023 rejected, 1024 & 65535 accepted.
        assert!(
            Config::load(
                data.path().to_path_buf(),
                Some(root.path().to_path_buf()),
                1023
            )
            .is_err()
        );
        let cfg = Config::load(
            data.path().to_path_buf(),
            Some(root.path().to_path_buf()),
            1024,
        )
        .unwrap();
        assert!(
            Config::load(
                data.path().to_path_buf(),
                Some(root.path().to_path_buf()),
                65535
            )
            .is_ok()
        );

        // Data folder inside source root is rejected without creating it.
        let inside = root.path().join("inside-data");
        assert!(Config::load(inside.clone(), Some(root.path().to_path_buf()), 8741).is_err());
        assert!(!inside.exists());

        // One-instance lock blocks a second concurrent lock on the same folder.
        let lock1 = InstanceLock::acquire(&cfg.data_dir).unwrap();
        assert!(matches!(
            InstanceLock::acquire(&cfg.data_dir),
            Err(LibraryError::AlreadyRunning)
        ));
        drop(lock1);
        assert!(InstanceLock::acquire(&cfg.data_dir).is_ok());

        // Empty folder creates all 9 Django-compatible tables and initial owner.
        let db = Database::open(&cfg.db_path()).unwrap();
        let owner = ensure_initial_owner(&db).unwrap();
        assert_eq!(owner.username, "owner");
        assert!(owner.is_staff);
        assert!(!owner.has_usable_password());

        let conn = Connection::open(cfg.db_path()).unwrap();
        let tables: HashSet<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for expected in [
            "auth_user",
            "django_session",
            "library_film",
            "library_cut",
            "library_attachment",
            "library_note",
            "library_production",
            "library_revision",
            "library_brandprofile",
        ] {
            assert!(tables.contains(expected), "missing table {expected}");
        }

        // Verify revision UUID stored as 32 lowercase hex chars and timestamp as Django UTC string.
        let rev_id = db
            .run_sync(|c| {
                db::create_revision(c, owner.id, "Check format", None, r#"{"version":1}"#, 1)
            })
            .unwrap();
        let (stored_id, stored_ts): (String, String) = conn
            .query_row(
                "SELECT id, created FROM library_revision WHERE id = ?1",
                [rev_id.simple().to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored_id.len(), 32);
        assert!(
            stored_id
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(stored_ts.len(), 26); // YYYY-MM-DD HH:MM:SS.ffffff
        assert_eq!(&stored_ts[10..11], " ");

        // set-brand CLI sets empty profile, verifies identical, refuses different default.
        let s1 = data.path().join("s1.json");
        let s2 = data.path().join("s2.json");
        fs::write(
            &s1,
            serde_json::to_vec(&json!({
                "version": 1,
                "name": "Pier Blue",
                "accent": "#114488",
                "logo": format!("data:image/png;base64,{}", STANDARD.encode(FAKE_PNG)),
                "background": ""
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &s2,
            serde_json::to_vec(&json!({
                "version": 1,
                "name": "Different Red",
                "accent": "#881122",
                "logo": "",
                "background": ""
            }))
            .unwrap(),
        )
        .unwrap();
        set_brand_cli(&db, &s1, "owner").unwrap();
        set_brand_cli(&db, &s1, "owner").unwrap();
        assert!(matches!(
            set_brand_cli(&db, &s2, "owner"),
            Err(LibraryError::DifferentBrandPresent)
        ));
    }

    /// Version 1.0 had no productions, so its saved versions lack that column.
    #[test]
    fn library_of_version_1_0_opens_and_keeps_its_saved_versions() {
        let data = TempDir::new().unwrap();
        let path = data.path().join("library.sqlite3");
        let old_revision = "0123456789abcdef0123456789abcdef";
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                r#"CREATE TABLE "library_revision" (
                    "id" char(32) NOT NULL PRIMARY KEY,
                    "title" varchar(250) NOT NULL,
                    "project" text NOT NULL,
                    "scenes" smallint unsigned NOT NULL,
                    "created" datetime NOT NULL,
                    "owner_id" integer NOT NULL)"#,
            )
            .unwrap();
            old.execute(
                "INSERT INTO library_revision VALUES (?1, 'First cut', '{\"version\":1}', 1, '2026-08-01 10:00:00.000000', 1)",
                [old_revision],
            )
            .unwrap();
        }
        // The second start must find nothing left to do.
        for _ in 0..2 {
            Database::open(&path).unwrap();
        }
        let db = Database::open(&path).unwrap();
        let owner = ensure_initial_owner(&db).unwrap();
        let titles = db
            .run_sync(|c| {
                db::create_revision(c, owner.id, "Second cut", None, r#"{"version":1}"#, 1)?;
                db::list_revisions_for_user(c, owner.id)
            })
            .unwrap()
            .into_iter()
            .map(|revision| revision.title)
            .collect::<Vec<_>>();
        assert_eq!(titles, ["Second cut", "First cut"]);
    }

    /// Films are listed by hand, so numbers and texts get mixed up and names go wrong.
    #[test]
    fn import_takes_loose_values_and_names_what_is_wrong() {
        let dir = TempDir::new().unwrap();
        let db = Database::open(&dir.path().join("library.sqlite3")).unwrap();
        ensure_initial_owner(&db).unwrap();
        let film = dir.path().join("harbor.mp4");
        fs::write(&film, sample_mp4_bytes(64)).unwrap();
        let other = dir.path().join("notes.mp4");
        fs::write(&other, b"not a film").unwrap();
        let catalog = dir.path().join("catalog.json");
        let import = |text: &str| {
            fs::write(&catalog, text).unwrap();
            let runner = default_media_runner();
            let limit = Duration::from_secs(5);
            import_manifest_cli(&db, &catalog, "owner", limit, runner.as_ref())
                .map_err(|e| e.to_string())
        };
        let entry = |path: &Path, date: &str, version: Value| {
            json!([{
                "title": "Quay review",
                "collection": "Weekly",
                "date": date,
                "cuts": [{
                    "path": path, "label": "Main", "version": version, "poster_at": "0.5",
                    "chapters": [{"start": "0", "title": 2026, "text": "Opening."}]
                }]
            }])
            .to_string()
        };

        import(&entry(&film, "20260115", json!(2))).unwrap();
        let (version, date): (String, String) = db
            .run_sync(|c| {
                let read = "SELECT version, date FROM library_cut c JOIN library_film f ON f.id = c.film_id";
                Ok(c.query_row(read, [], |r| Ok((r.get(0)?, r.get(1)?)))?)
            })
            .unwrap();
        assert_eq!((version.as_str(), date.as_str()), ("2", "2026-01-15"));

        assert_eq!(
            import(&entry(&film, "January", json!("2"))),
            Err("Check film 1. Write the date like 2026-01-15.".to_owned())
        );
        let missing = dir.path().join("gone.mp4");
        assert_eq!(
            import(&entry(&missing, "2026-01-15", json!("2"))),
            Err(format!(
                "Check film 1. Could not find {}.",
                missing.display()
            ))
        );
        assert_eq!(
            import(&entry(&other, "2026-01-15", json!("2"))),
            Err(format!("Check film 1. not an mp4 ({})", other.display()))
        );
        let broken = import("[\n  {\"title\": \"Quay\",}\n]").unwrap_err();
        assert!(
            broken.starts_with(&format!("Check {}: ", catalog.display())),
            "{broken}"
        );
        assert!(broken.contains("line 2 column 20"), "{broken}");

        fs::remove_file(&catalog).unwrap();
        let runner = default_media_runner();
        let gone = import_manifest_cli(
            &db,
            Path::new("catalog.json"),
            "owner",
            Duration::from_secs(5),
            runner.as_ref(),
        );
        assert_eq!(
            gone.unwrap_err().to_string(),
            "Could not find catalog.json."
        );
    }

    #[test]
    fn native_media_rules_note_indices_intervals_and_soundtrack() {
        let starts = [0.3, 2.0, 5.0];
        let notes = [5.0, 0.0, 2.0, 1.99, 7.0, 7.01];
        assert_eq!(
            note_indices(&starts, 7.0, &notes),
            [vec![1, 3], vec![2], vec![0, 4]]
        );
        assert_eq!(
            note_indices(&[0.0, 2.0, 2.0], 6.0, &[2.0]),
            [vec![], vec![], vec![0]]
        );

        let r = RATE as usize;
        let marks = intervals(&[0.4, 1.0], 3.0, Some(3 * r + 10)).unwrap();
        assert_eq!(marks, [0, r, 3 * r + 10]);
        assert!(intervals(&[0.0], 1.0, Some(r + r / 4 + 1)).is_err());
        assert!(intervals(&[0.0, 0.0], 1.0, None).is_err());
        assert!(intervals(&[0.0], 180.01, None).is_err());
        assert!(intervals(&[0.0, 1.0], 1.01, Some(r)).is_err());
        assert!(intervals(&[0.0, 150.0, 300.0, 450.0], 600.0, None).is_err());

        let data = soundtrack(&[99, 99, 0, 0, 255, 127, 11, 12], 1, 3).unwrap();
        let wav = STANDARD
            .decode(data.strip_prefix("data:audio/wav;base64,").unwrap())
            .unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[4..8], &40u32.to_le_bytes());
        assert_eq!(&wav[40..44], &4u32.to_le_bytes());
        assert_eq!(&wav[44..], &[0, 0, 255, 127]);
        assert!(soundtrack(&[0; 4], 0, 3).is_err());
    }

    #[test]
    fn brand_and_writing_edges_reject_invalid_inputs() {
        // Bad image signature in brand style.
        let bad_img = serde_json::to_vec(&json!({
            "version": 1,
            "name": "Bad",
            "accent": "#112233",
            "logo": format!("data:image/png;base64,{}", STANDARD.encode(b"not-a-png")),
            "background": ""
        }))
        .unwrap();
        assert!(read_style(&bad_img).is_err());

        // Bad accent color and empty name.
        let bad_accent = serde_json::to_vec(&json!({
            "version": 1,
            "name": "Good",
            "accent": "112233"
        }))
        .unwrap();
        assert!(read_style(&bad_accent).is_err());

        // Writing target boundary: 45/90/150 valid, 60 invalid; control chars invalid.
        assert!(request_for("plan", &json!({"brief": sample_brief()})).is_ok());
        let mut bad_target = sample_brief();
        bad_target["target"] = json!(60);
        assert!(request_for("plan", &json!({"brief": bad_target})).is_err());
        let mut ctrl = sample_brief();
        ctrl["decision"] = json!("Approve\x07now");
        assert!(request_for("plan", &json!({"brief": ctrl})).is_err());
    }

    // ---------------------------------------------------------------------------
    // 10. Real OS Process-Group Timeout Kills Both Parent and Grandchild
    // ---------------------------------------------------------------------------

    #[test]
    #[ignore]
    fn pg_grandchild_helper() {
        if let Ok(started) = std::env::var("BRIEF_PG_STARTED") {
            let _ = fs::write(started, b"started");
        }
        if let Ok(marker) = std::env::var("BRIEF_PG_MARKER") {
            std::thread::sleep(Duration::from_millis(800));
            let _ = fs::write(marker, b"grandchild-survived");
        }
    }

    #[test]
    #[ignore]
    fn pg_parent_helper() {
        if let Ok(marker) = std::env::var("BRIEF_PG_MARKER") {
            let exe = std::env::current_exe().unwrap();
            let mut cmd = std::process::Command::new(exe);
            cmd.args([
                "--exact",
                "library_tests::pg_grandchild_helper",
                "--ignored",
            ])
            .env("BRIEF_PG_MARKER", marker);
            if let Ok(started) = std::env::var("BRIEF_PG_STARTED") {
                cmd.env("BRIEF_PG_STARTED", started);
            }
            let mut grandchild = cmd.spawn().unwrap();
            let _ = grandchild.wait();
        }
    }

    #[test]
    #[ignore]
    fn pg_loud_stdout_helper() {
        if std::env::var("BRIEF_PG_LOUD").is_ok() {
            let mut out = std::io::stdout().lock();
            let chunk = vec![b'A'; 4096];
            for _ in 0..64 {
                if out.write_all(&chunk).is_err() {
                    break;
                }
            }
        }
    }

    #[test]
    fn process_group_timeout_stops_parent_and_grandchild_and_caps_stdout() {
        let tmp = TempDir::new().unwrap();
        let started = tmp.path().join("started.txt");
        let marker = tmp.path().join("marker.txt");
        let exe = std::env::current_exe().unwrap();

        // Timeout after 350 ms kills parent AND spawned grandchild before 800 ms marker write.
        let res = run_command_pg_sync(
            exe.as_os_str(),
            &[
                OsString::from("--exact"),
                OsString::from("library_tests::pg_parent_helper"),
                OsString::from("--ignored"),
            ],
            None,
            &[
                (
                    OsString::from("BRIEF_PG_STARTED"),
                    started.as_os_str().to_os_string(),
                ),
                (
                    OsString::from("BRIEF_PG_MARKER"),
                    marker.as_os_str().to_os_string(),
                ),
            ],
            None,
            Duration::from_millis(350),
            16 * 1024,
        );
        assert!(res.is_err());
        assert!(
            started.exists(),
            "grandchild must have actually started before timeout so the kill is proven"
        );
        std::thread::sleep(Duration::from_millis(900));
        assert!(
            !marker.exists(),
            "grandchild must be killed with process group"
        );

        // Stdout size cap stops oversized writer output immediately.
        let res_cap = run_command_pg_sync(
            exe.as_os_str(),
            &[
                OsString::from("--exact"),
                OsString::from("library_tests::pg_loud_stdout_helper"),
                OsString::from("--ignored"),
            ],
            None,
            &[(OsString::from("BRIEF_PG_LOUD"), OsString::from("1"))],
            None,
            Duration::from_secs(5),
            1024,
        );
        assert!(res_cap.is_err());
    }

    // Sanity test that a real SQLite DB written by library works with standard rusqlite queries
    // and no extra Django tables were created or touched.
    #[test]
    fn only_users_sessions_and_library_tables_are_written() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("library.sqlite3")).unwrap();
        let owner = ensure_initial_owner(&db).unwrap();
        let (_, hash) = generate_session_token();
        let payload = SessionPayload {
            uid: owner.id,
            auth_hash: password_auth_hash(&owner.password),
            flash: Vec::new(),
        };
        let exp = Utc::now() + ChronoDuration::seconds(SESSION_AGE_SECONDS);
        db.run_sync(|c| db::insert_session(c, &hash, &payload, exp))
            .unwrap();
        let counts = db
            .run_sync(|conn| {
                let mut map = HashMap::new();
                let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
                let names: Vec<String> = stmt
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for name in names {
                    if name.starts_with("sqlite_") {
                        continue;
                    }
                    let count: i64 =
                        conn.query_row(&format!("SELECT COUNT(*) FROM \"{name}\""), [], |r| {
                            r.get(0)
                        })?;
                    map.insert(name, count);
                }
                Ok(map)
            })
            .unwrap();
        assert_eq!(counts.get("auth_user"), Some(&1));
        assert_eq!(counts.get("django_session"), Some(&1));
        assert_eq!(counts.len(), 9);
        assert_eq!(owner.username, "owner");
        let conn = Connection::open(tmp.path().join("library.sqlite3")).unwrap();
        let forbidden: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name IN \
             ('django_migrations', 'django_content_type', 'auth_permission', 'auth_group', 'django_admin_log')",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
        assert!(forbidden.is_empty());
        let _ = File::open(tmp.path().join("library.sqlite3")).unwrap();
    }

    #[tokio::test]
    async fn live_loopback_instance_check_cli_parsing_and_range_utf8_edge() {
        use axum::http::HeaderValue;
        use clap::Parser;
        use library::cli::{LibraryArgs, verify_running_instance};

        #[derive(Parser)]
        struct Wrap {
            #[command(flatten)]
            lib: LibraryArgs,
        }
        for argv in [
            &["lib", "serve", "--port", "8741", "--no-browser"][..],
            &["lib", "start", "--no-browser"][..],
            &["lib", "open", "--port", "8741", "--no-browser"][..],
            &["lib", "init"][..],
            &["lib", "import", "catalog.json", "--user", "owner"][..],
            &["lib", "import_library", "catalog.json", "--user", "owner"][..],
            &["lib", "set-brand", "team.json", "--user", "owner"][..],
            &["lib", "set_brand", "team.json", "--user", "owner"][..],
        ] {
            assert!(Wrap::try_parse_from(argv).is_ok(), "argv={argv:?}");
        }

        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        // Non-UTF-8 Range header -> 416; empty Range header -> 200.
        let mp4 = sample_mp4_bytes(512);
        let (_, hdrs, _) = app
            .post_multipart(
                "/add/",
                Some(&cookie),
                &[("title", "Edge range")],
                &[("video", "edge.mp4", "video/mp4", &mp4)],
            )
            .await;
        let watch_url = hdrs.get(LOCATION).unwrap().to_str().unwrap().to_owned();
        let movie_url = watch_url.replace("/watch/", "/movie/");

        let bad_utf8 = HeaderValue::from_bytes(b"bytes=\xff-\xfe").unwrap();
        let req = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, bad_utf8)
            .body(Body::empty())
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::RANGE_NOT_SATISFIABLE);

        let req_empty = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "")
            .body(Body::empty())
            .unwrap();
        let (st, _, body) = app.send(req_empty).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body, mp4);

        // Live loopback server check for X-Brief-Studio matching.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let router = app.router.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let expected_id = app.state.config.instance_id.clone();
        let ok = tokio::task::spawn_blocking(move || verify_running_instance(port, &expected_id))
            .await
            .unwrap();
        assert!(ok.is_ok());

        let wrong =
            tokio::task::spawn_blocking(move || verify_running_instance(port, "wrong-instance"))
                .await
                .unwrap();
        assert!(matches!(wrong, Err(LibraryError::NoMatchingInstance)));

        server.abort();
    }

    // ---------------------------------------------------------------------------
    // 11. Regression tests proving each discovered fault
    // ---------------------------------------------------------------------------

    #[tokio::test]
    async fn session_cookie_expires_at_browser_close_and_server_enforces_12h_limit() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", Some("Harbor!Crane#2027"), true);

        let (st, hdrs, _) = app
            .post_form(
                "/login/",
                None,
                &[("username", "owner"), ("password", "Harbor!Crane#2027")],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        let set_cookie = hdrs.get(SET_COOKIE).unwrap().to_str().unwrap();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        assert!(
            !set_cookie.to_ascii_lowercase().contains("max-age"),
            "session cookie must expire on browser close (no Max-Age): {set_cookie}"
        );
        assert!(
            !set_cookie.to_ascii_lowercase().contains("expires"),
            "session cookie must expire on browser close (no Expires): {set_cookie}"
        );

        // Server-side 12-hour limit still rejects expired sessions.
        let (raw, hash) = generate_session_token();
        let payload = SessionPayload {
            uid: owner.id,
            auth_hash: password_auth_hash(&owner.password),
            flash: Vec::new(),
        };
        let expired = Utc::now() - ChronoDuration::seconds(1);
        app.state
            .db
            .run_sync(|c| db::insert_session(c, &hash, &payload, expired))
            .unwrap();
        let cookie = format!("{}={raw}", app.state.config.session_cookie_name());
        let (st_exp, hdrs_exp, _) = app.get("/", Some(&cookie)).await;
        assert_eq!(st_exp, StatusCode::FOUND);
        assert_eq!(hdrs_exp.get(LOCATION).unwrap(), "/login/?next=/");
    }

    #[test]
    fn common_and_weak_passwords_rejected_and_each_validator_isolated() {
        let user = User {
            id: 1,
            username: "harbormaster".into(),
            password: make_unusable_password(),
            last_login: None,
            first_name: String::new(),
            last_name: String::new(),
            email: String::new(),
            is_staff: true,
            is_active: true,
        };

        // Common passwords from Django's 20k list that the 42-entry list missed.
        for weak in [
            "chocolate",
            "basketball",
            "Password1!",
            "P@ssw0rd1",
            "qwertyuiopas",
            "asdfghjkl",
            "administrator",
            "ab12ab12ab12",
            "dragon123",
        ] {
            assert!(
                !validate_password(weak, &user).is_empty(),
                "expected weak/common password to be rejected: {weak}"
            );
        }

        // Isolated length check (< 8, 4 classes, not common, not numeric, not similar).
        let short_errs = validate_password("Qx!9zK2", &user);
        assert!(
            short_errs.iter().any(|e| e.contains("at least 8")),
            "short_errs={short_errs:?}"
        );

        // Isolated numeric check (non-common 10-digit number).
        let num_errs = validate_password("8392047165", &user);
        assert!(
            num_errs.iter().any(|e| e.contains("entirely numeric")),
            "num_errs={num_errs:?}"
        );

        // Isolated similarity check (>= 12 chars, 4 classes, not common, similar to username).
        let sim_errs = validate_password("Harbormaster!9", &user);
        assert!(
            sim_errs.iter().any(|e| e.contains("too similar")),
            "sim_errs={sim_errs:?}"
        );

        // Strong passwords and NIST passphrases/random hex keys pass.
        for strong in [
            "ValidHarbor#2027",
            "correct horse battery staple",
            "7a9f2c8e1b4d6035a2f9e1c4b8d07362",
            "Qx!9zK2m",
        ] {
            assert!(
                validate_password(strong, &user).is_empty(),
                "expected strong password to pass: {strong} -> {:?}",
                validate_password(strong, &user)
            );
        }
    }

    #[tokio::test]
    async fn narrator_json_with_kokoro_files_runs_the_built_in_voice_command() {
        let seen = Arc::new(Mutex::new(Vec::<(OsString, Vec<String>)>::new()));
        let seen_c = Arc::clone(&seen);
        let runner = MockRunner::new(move |prog, args, _, _, _, timeout, _| {
            assert_eq!(timeout, Duration::from_secs(240));
            seen_c.lock().unwrap().push((
                prog.to_owned(),
                args.iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect(),
            ));
            // Play the voice command: voiced copy of the input at the output path.
            let input: Value = serde_json::from_slice(&fs::read(&args[1]).unwrap()).unwrap();
            let scenes: Vec<Value> = input["scenes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| json!({"audio": {"text": s["say"], "provider": "kokoro-v1/am_michael/x"}}))
                .collect();
            fs::write(&args[2], json!({"scenes": scenes}).to_string()).unwrap();
            Ok(Vec::new())
        });
        let app = TestApp::new(runner);
        let owner = app.create_user("owner", None, true);
        let owner_cookie = app.session_cookie_for(&owner);

        let tools = app.state.config.data_dir.join("tools");
        fs::create_dir_all(tools.join("espeak-ng-data")).unwrap();
        let mut config = serde_json::Map::new();
        for (key, name) in [
            ("weights", "model.onnx"),
            ("voices", "voices.bin"),
            ("runtime", "libonnxruntime.so"),
            ("espeak", "libespeak-ng.so"),
        ] {
            let path = tools.join(name);
            fs::write(&path, name).unwrap();
            config.insert(key.into(), json!(path.to_str().unwrap()));
        }
        config.insert(
            "espeak_data".into(),
            json!(tools.join("espeak-ng-data").to_str().unwrap()),
        );
        config.insert(
            "speakers".into(),
            json!([{"name": "Kokoro voice", "model": "am_michael"}]),
        );
        config.insert("speed".into(), json!(1.03));
        fs::write(
            tools.join("narrator.json"),
            Value::Object(config).to_string(),
        )
        .unwrap();

        let (st, _, body) = app
            .post_json(
                "/narrate/",
                Some(&owner_cookie),
                &json!({"lines": ["Hello harbor."]}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        let audio = serde_json::from_slice::<Value>(&body).unwrap()["audio"].clone();
        assert_eq!(audio[0]["text"], "Hello harbor.");

        let calls = seen.lock().unwrap();
        let (program, args) = &calls[0];
        assert_eq!(program, std::env::current_exe().unwrap().as_os_str());
        assert_eq!(args[0], "voice");
        let tool = |name: &str| tools.join(name).to_str().unwrap().to_owned();
        for (flag, value) in [
            ("--model", "am_michael".to_owned()),
            ("--speed", "1.03".to_owned()),
            (
                "--cache",
                app.state
                    .config
                    .data_dir
                    .join("speech")
                    .to_str()
                    .unwrap()
                    .to_owned(),
            ),
            ("--weights", tool("model.onnx")),
            ("--voices", tool("voices.bin")),
            ("--runtime", tool("libonnxruntime.so")),
            ("--espeak", tool("libespeak-ng.so")),
            ("--espeak-data", tool("espeak-ng-data")),
        ] {
            let at = args.iter().position(|a| a == flag).expect(flag);
            assert_eq!(args[at + 1], value, "{flag}");
        }
    }

    #[tokio::test]
    async fn narrator_json_missing_engine_paths_says_what_to_add() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let member = app.create_user("member", None, false);
        let owner_cookie = app.session_cookie_for(&owner);
        let member_cookie = app.session_cookie_for(&member);

        let tools = app.state.config.data_dir.join("tools");
        fs::create_dir_all(&tools).unwrap();
        let weights = tools.join("model.onnx");
        let voices = tools.join("voices.bin");
        let py_stub = tools.join("python-bin");
        fs::write(&weights, b"onnx").unwrap();
        fs::write(&voices, b"bin").unwrap();
        make_executable_stub(&py_stub);
        fs::write(
            tools.join("narrator.json"),
            serde_json::to_string(&json!({
                "python": py_stub.to_str().unwrap(),
                "weights": weights.to_str().unwrap(),
                "voices": voices.to_str().unwrap(),
                "speakers": [{"name": "Kokoro voice", "model": "am_michael"}],
                "speed": 1.03
            }))
            .unwrap(),
        )
        .unwrap();

        let payload = json!({"lines": ["Hello harbor."]});
        let (st, _, body) = app
            .post_json("/narrate/", Some(&owner_cookie), &payload, &[])
            .await;
        assert_eq!(st, StatusCode::CONFLICT);
        let msg = serde_json::from_slice::<Value>(&body).unwrap()["error"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(msg.contains("narrator.json"), "msg={msg}");
        for key in ["runtime", "espeak", "espeak_data"] {
            assert!(msg.contains(key), "msg={msg}");
        }

        // Editor exposes the Kokoro voice button to owner so clicking it shows that message;
        // invited member never sees narration controls.
        let (st_ed, _, ed_html) = app.get("/studio/", Some(&owner_cookie)).await;
        assert_eq!(st_ed, StatusCode::OK);
        assert!(String::from_utf8(ed_html).unwrap().contains("Kokoro voice"));
        let (st_ed_m, _, ed_html_m) = app.get("/studio/", Some(&member_cookie)).await;
        assert_eq!(st_ed_m, StatusCode::OK);
        assert!(
            !String::from_utf8(ed_html_m)
                .unwrap()
                .contains("narration.js")
        );

        // Invited member still gets 404 without revealing owner config.
        let (st_m, _, _) = app
            .post_json("/narrate/", Some(&member_cookie), &payload, &[])
            .await;
        assert_eq!(st_m, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn python_writer_and_narrator_adapters_work_without_executable_bit() {
        let plan = sample_plan();
        let plan_bytes = serde_json::to_vec(&plan).unwrap();
        let seen_progs = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
        let seen_c = Arc::clone(&seen_progs);
        let runner = MockRunner::new(move |prog, args, _, _, stdin, _, _| {
            if args.len() == 1 {
                let sent = String::from_utf8(stdin.unwrap()).unwrap();
                assert!(sent.is_ascii() && sent.contains("Caf\\u00e9"), "{sent}");
            }
            let p = prog.to_string_lossy().into_owned();
            let a: Vec<String> = args
                .iter()
                .map(|x| x.to_string_lossy().into_owned())
                .collect();
            seen_c.lock().unwrap().push((p.clone(), a.clone()));
            if a.len() >= 2 && a[1].ends_with("beat.wav") {
                fs::write(&a[1], non_silent_24k_wav(0.5)).unwrap();
                return Ok(Vec::new());
            }
            Ok(plan_bytes.clone())
        });
        let app = TestApp::new(runner);
        let owner = app.create_user("owner", None, true);
        let owner_cookie = app.session_cookie_for(&owner);

        let tools = app.state.config.data_dir.join("tools");
        fs::create_dir_all(&tools).unwrap();

        // Plain non-executable writer.py (no +x, no shebang) as documented in WRITING.md.
        let writer_py = tools.join("writer.py");
        fs::write(&writer_py, "import json, sys\n").unwrap();
        fs::write(tools.join("writer.txt"), "Loopback writer").unwrap();

        let (st, _, home) = app.get("/", Some(&owner_cookie)).await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            String::from_utf8(home)
                .unwrap()
                .contains("Draft with Loopback writer")
        );

        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&owner_cookie),
                &json!({"brief": {"audience": "Caf\u{e9} team", "decision": "Authorize the trial",
                    "facts": "Gate log records a 40 minute wait.", "target": 45, "direction": ""}}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::OK);

        // Plain non-executable fixture.py with explicit "python" in narrator.json.
        let py_bin = tools.join("venv-python");
        make_executable_stub(&py_bin);
        let adapter_py = tools.join("fixture.py");
        fs::write(&adapter_py, "import sys, wave\n").unwrap();
        fs::write(
            tools.join("narrator.json"),
            serde_json::to_string(&json!({
                "python": py_bin.to_str().unwrap(),
                "adapter": adapter_py.to_str().unwrap(),
                "name": "Python fixture",
                "model": "fixture"
            }))
            .unwrap(),
        )
        .unwrap();

        let (st, _, _) = app
            .post_json(
                "/narrate/",
                Some(&owner_cookie),
                &json!({"lines": ["Test line."]}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::OK);

        let calls = seen_progs.lock().unwrap();
        assert_eq!(calls[0].0, studio::runner::python_program());
        assert_eq!(calls[0].1[0], writer_py.to_str().unwrap());
        assert_eq!(calls[1].0, py_bin.to_str().unwrap());
        assert_eq!(calls[1].1[0], adapter_py.to_str().unwrap());
        assert_eq!(calls[1].1[2], "fixture");
    }

    #[tokio::test]
    async fn signed_int_and_invalid_path_segments_cannot_bypass_access_control() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", Some("OwnerPass#2027"), true);
        let member = app.create_user("invited", Some("MemberPass#2027"), false);
        let pending = app.create_user("pending", None, false);
        let owner_cookie = app.session_cookie_for(&owner);
        let member_cookie = app.session_cookie_for(&member);

        // Anonymous MUST NOT bypass auth on /accounts/+<id>/setup/.
        let (st, _, _) = app
            .post_form(&format!("/accounts/+{}/setup/", pending.id), None, &[])
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Invited member MUST NOT bypass OwnerOnly on /accounts/+<id>/toggle/.
        let (st, _, _) = app
            .post_form(
                &format!("/accounts/+{}/toggle/", pending.id),
                Some(&member_cookie),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let still_active = app
            .state
            .db
            .run_sync(|c| db::get_user_by_id(c, pending.id))
            .unwrap()
            .unwrap()
            .is_active;
        assert!(still_active, "member must not be able to toggle via +id");

        // Signed-in owner MUST NOT bypass AnonymousOnly via /activate/+<id>/.
        let (st, _, _) = app
            .get(&format!("/activate/+{}/", pending.id), Some(&owner_cookie))
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Invalid UUID returns 404, not Axum 400 leaking parser details.
        let (st, _, body) = app.get("/watch/not-a-uuid/", Some(&owner_cookie)).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn writer_schema_rejects_i64_min_without_panic_and_splits_cr_facts() {
        let app = TestApp::new(MockRunner::new(|_, _, _, _, _, _, _| Ok(b"{}".to_vec())));
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Local writer").unwrap();

        let slides: Vec<Value> = (0..5)
            .map(|_| {
                json!({
                    "layout": "cover",
                    "headline": "H",
                    "lines": ["L"],
                    "spoken": ["S."],
                    "value": "",
                    "chart": [],
                    "refs": [i64::MIN]
                })
            })
            .collect();
        let (st, _, _) = app
            .post_json(
                "/writer/review/",
                Some(&cookie),
                &json!({
                    "brief": sample_brief(),
                    "plan": sample_plan(),
                    "draft": {"title": "T", "slides": slides},
                    "checks": []
                }),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // 81 facts separated by bare CR (\r) must exceed the 80-line limit.
        let mut cr_brief = sample_brief();
        cr_brief["facts"] = Value::String(
            (1..=81)
                .map(|i| format!("Row {i}"))
                .collect::<Vec<_>>()
                .join("\r"),
        );
        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&cookie),
                &json!({"brief": cr_brief}),
                &[],
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[test]
    #[ignore]
    fn pg_detached_grandchild_parent_helper() {
        if let (Ok(started), Ok(marker)) = (
            std::env::var("BRIEF_PG_STARTED"),
            std::env::var("BRIEF_PG_MARKER"),
        ) {
            let exe = std::env::current_exe().unwrap();
            assert!(
                std::process::Command::new(exe)
                    .args([
                        "--exact",
                        "library_tests::pg_detached_grandchild_helper",
                        "--ignored",
                    ])
                    .env("BRIEF_PG_STARTED", &started)
                    .env("BRIEF_PG_MARKER", marker)
                    .spawn()
                    .is_ok()
            );
            // Wait briefly for the detached grandchild to start, then exit 0 while it still holds stdout open.
            let started_path = Path::new(&started);
            for _ in 0..50 {
                if started_path.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    #[ignore]
    fn pg_detached_grandchild_helper() {
        if let (Ok(started), Ok(marker)) = (
            std::env::var("BRIEF_PG_STARTED"),
            std::env::var("BRIEF_PG_MARKER"),
        ) {
            let _ = fs::write(started, b"started");
            std::thread::sleep(Duration::from_millis(1800));
            let _ = fs::write(marker, b"grandchild-survived");
        }
    }

    #[test]
    fn process_group_timeout_kills_grandchild_holding_stdout_after_parent_exits() {
        let tmp = TempDir::new().unwrap();
        let started = tmp.path().join("started.txt");
        let marker = tmp.path().join("marker.txt");
        let exe = std::env::current_exe().unwrap();

        let t0 = std::time::Instant::now();
        let res = run_command_pg_sync(
            exe.as_os_str(),
            &[
                OsString::from("--exact"),
                OsString::from("library_tests::pg_detached_grandchild_parent_helper"),
                OsString::from("--ignored"),
            ],
            None,
            &[
                (
                    OsString::from("BRIEF_PG_STARTED"),
                    started.as_os_str().to_os_string(),
                ),
                (
                    OsString::from("BRIEF_PG_MARKER"),
                    marker.as_os_str().to_os_string(),
                ),
            ],
            None,
            Duration::from_millis(350),
            16 * 1024,
        );
        let elapsed = t0.elapsed();
        assert!(
            res.is_err(),
            "detached grandchild holding stdout must time out"
        );
        assert!(
            elapsed < Duration::from_millis(1200),
            "timed out too late: {elapsed:?}"
        );
        assert!(
            started.exists(),
            "grandchild must have started before timeout"
        );
        std::thread::sleep(Duration::from_millis(600));
        assert!(!marker.exists(), "detached grandchild must be killed");
    }

    #[tokio::test]
    async fn non_ascii_attachment_filename_and_login_next_url_preserve_headers() {
        let runner = default_media_runner();
        let app = TestApp::new(runner.clone());
        let owner = app.create_user("owner", Some("Harbor!Crane#2027"), true);
        let cookie = app.session_cookie_for(&owner);

        // Non-ASCII attachment filename must still emit Content-Disposition.
        let media_dir = TempDir::new().unwrap();
        let mp4_path = media_dir.path().join("clip.mp4");
        fs::write(&mp4_path, sample_mp4_bytes(1024)).unwrap();
        let doc_path = media_dir.path().join("résumé.pdf");
        fs::write(&doc_path, b"%PDF-1.7 utf8").unwrap();
        let manifest = media_dir.path().join("m.json");
        fs::write(
            &manifest,
            serde_json::to_string(&json!([{
                "title": "Café update",
                "date": "2027-06-15",
                "cuts": [{"path": mp4_path.to_str().unwrap(), "label": "Main"}],
                "files": [{"path": doc_path.to_str().unwrap(), "label": "Résumé"}]
            }]))
            .unwrap(),
        )
        .unwrap();
        import_manifest_cli(
            &app.state.db,
            &manifest,
            "owner",
            Duration::from_secs(5),
            runner.as_ref(),
        )
        .unwrap();

        let (_, _, home) = app.get("/", Some(&cookie)).await;
        let watch_url = extract_link(&String::from_utf8(home).unwrap(), "/watch/");
        let (_, _, watch) = app.get(&watch_url, Some(&cookie)).await;
        let file_url = extract_link(&String::from_utf8(watch).unwrap(), "/file/");
        let (st, hdrs, _) = app.get(&file_url, Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK);
        let disp = hdrs
            .get(CONTENT_DISPOSITION)
            .expect("Content-Disposition must be set for non-ASCII filenames")
            .to_str()
            .unwrap();
        assert!(disp.starts_with("attachment;"), "disp={disp}");
        assert!(
            disp.contains("filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"),
            "disp={disp}"
        );

        // Non-ASCII `next` URL on login must still produce a valid Location header.
        let (st, hdrs, _) = app
            .post_form(
                "/login/",
                None,
                &[
                    ("username", "owner"),
                    ("password", "Harbor!Crane#2027"),
                    ("next", "/café/"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(
            hdrs.get(LOCATION)
                .expect("Location header must never be silently dropped"),
            "/"
        );
    }

    #[test]
    fn config_load_inside_source_tree_does_not_create_directory() {
        let root = TempDir::new().unwrap();
        let inside = root.path().join("inside-data");
        assert!(matches!(
            Config::load(inside.clone(), Some(root.path().to_path_buf()), 8741),
            Err(LibraryError::DataInsideSourceTree)
        ));
        assert!(
            !inside.exists(),
            "Config::load must not create data_dir inside source tree before rejecting it"
        );
    }

    #[tokio::test]
    async fn oversized_form_and_duplicate_origin_or_host_headers_rejected() {
        let app = TestApp::new(default_media_runner());

        // Oversized login form body (> 64 KB) is rejected instead of buffered up to 540 MB.
        let huge = format!("username=owner&password={}", "a".repeat(128 * 1024));
        let req = Request::builder()
            .method(Method::POST)
            .uri("/login/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(huge))
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert!(
            st == StatusCode::PAYLOAD_TOO_LARGE || st == StatusCode::BAD_REQUEST,
            "expected 413/400 for 128KB login form, got {st}"
        );

        // Duplicate Origin header must be rejected with 403.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/login/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(ORIGIN, "https://evil.example")
            .body(Body::empty())
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Duplicate Host header or out-of-range port (> 65535) must be rejected with 400.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/login/")
            .header(HOST, TEST_HOST)
            .header(HOST, "evil.example")
            .body(Body::empty())
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let req = Request::builder()
            .method(Method::GET)
            .uri("/login/")
            .header(HOST, "127.0.0.1:99999")
            .body(Body::empty())
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn cancelled_writer_request_keeps_busy_lock_until_subprocess_finishes() {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let plan_bytes = serde_json::to_vec(&sample_plan()).unwrap();
        let runner = MockRunner::new(move |_, _, _, _, _, _, _| {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3));
            }
            Ok(plan_bytes.clone())
        });
        let app = TestApp::new(runner);
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);
        let tools = app.state.config.data_dir.join("tools");
        make_executable_stub(&tools.join("writer"));
        fs::write(tools.join("writer.txt"), "Slow writer").unwrap();

        let router1 = app.router.clone();
        let cookie1 = cookie.clone();
        let req1 = Request::builder()
            .method(Method::POST)
            .uri("/writer/plan/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &cookie1)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({"brief": sample_brief()})).unwrap(),
            ))
            .unwrap();
        let task1 = tokio::spawn(async move {
            let _ = router1.oneshot(req1).await;
        });

        // Wait until first adapter is actively executing, then abort the HTTP request.
        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .unwrap()
            .unwrap();
        task1.abort();
        let _ = task1.await;

        // While first adapter is still running, a second request MUST get 409 Conflict.
        let (st, _, _) = app
            .post_json(
                "/writer/plan/",
                Some(&cookie),
                &json!({"brief": sample_brief()}),
                &[],
            )
            .await;
        let _ = release_tx.send(());
        assert_eq!(st, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn assemble_does_not_duplicate_note_when_archived_at_is_integer_zero() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        let mp4 = sample_mp4_bytes(1024);
        let say = "Dock line opens cleanly.";
        let project = json!({
            "version": 1,
            "title": "Dedup pilot",
            "theme": "Harbor",
            "scenes": [{
                "id": "opening",
                "layout": "cover",
                "title": "Opening Summary",
                "body": "Morning plan",
                "say": say,
                "source": "Harbor log 2027-04-01",
                "notes": [{"text": "Check dock", "at": 0, "done": false}],
                "audio": {"text": say, "seconds": 0.6, "provider": "python-v1/m/111111111111"}
            }]
        });
        let timeline = json!({
            "title": "Dedup pilot",
            "fps": 30,
            "frames": 30,
            "total": 1.0,
            "scenes": [{"id": "opening", "frame": 0, "start": 0.0, "frames": 30, "dur": 1.0, "estimated": false, "beats": [{"text": say}]}]
        });
        let script = json!({"title": "Dedup pilot", "scenes": [{"id": "opening", "beats": [{"say": say, "gap": 0.38}]}]});
        let slide1 = concat!(
            r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>"#,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
            r#"<p:txBody><a:p><a:r><a:t>Opening Summary</a:t></a:r></a:p></p:txBody></p:sp>"#,
            r#"</p:spTree></p:cSld></p:sld>"#,
        );
        let notes1 = concat!(
            r#"<p:notes xmlns:p="urn:p" xmlns:a="urn:a">"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Dock line opens cleanly.</a:t></a:r></a:p>"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Harbor log 2027-04-01</a:t></a:r></a:p>"#,
            r#"</p:notes>"#,
        );
        let pptx = zip_bytes(&[
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
            ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
        ]);
        let wav = make_48k_wav(30 * 1600);
        let zip = zip_bytes(&[
            ("project.brief.json", &serde_json::to_vec(&project).unwrap()),
            ("slides.pptx", &pptx),
            ("brief.html", b"<!doctype html><p>Brief</p>"),
            ("brief.md", b"# Brief\n"),
            ("narration.txt", b"Dock line opens cleanly.\n"),
            ("review.md", b"# Review\n"),
            ("script.json", &serde_json::to_vec(&script).unwrap()),
            (
                "build/timeline.json",
                &serde_json::to_vec(&timeline).unwrap(),
            ),
            ("build/narration.wav", &wav),
            ("preview.mp4", &mp4),
        ]);

        let (st, _, body) = app
            .post_multipart(
                "/produce/",
                Some(&cookie),
                &[],
                &[("packet", "production.zip", "application/zip", &zip)],
            )
            .await;
        assert_eq!(st, StatusCode::CREATED);
        let resp: Value = serde_json::from_slice(&body).unwrap();
        let watch = resp["watch"].as_str().unwrap();
        let assemble = resp["source"].as_str().unwrap();

        app.post_form(
            watch,
            Some(&cookie),
            &[("at", "0"), ("text", "Check dock"), ("action", "add")],
        )
        .await;

        let (st, _, assembled_bytes) = app.get(assemble, Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK);
        let assembled: Value = serde_json::from_slice(&assembled_bytes).unwrap();
        assert_eq!(
            assembled["scenes"][0]["notes"].as_array().unwrap().len(),
            1,
            "duplicate note with at=0 vs at=0.0 must not be added"
        );
    }

    #[test]
    fn corrupt_db_timestamps_and_chapters_are_not_silently_swallowed() {
        let tmp = TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("library.sqlite3")).unwrap();
        let owner = ensure_initial_owner(&db).unwrap();

        // Compact offset format (+0200) must parse to exact UTC.
        let parsed = db::dt_from_db("2026-06-01 12:00:00+0200").unwrap();
        assert_eq!(
            parsed.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-06-01 10:00:00"
        );

        // Corrupt created timestamp in library_revision must return Err, not fabricated Utc::now().
        let rev_id = db
            .run_sync(|c| db::create_revision(c, owner.id, "Bad TS", None, r#"{"version":1}"#, 1))
            .unwrap();
        db.run_sync(|c| {
            c.execute(
                "UPDATE library_revision SET created = 'not-a-timestamp' WHERE id = ?1",
                [db::uuid_to_db(rev_id)],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(
            db.run_sync(|c| db::list_revisions_for_user(c, owner.id))
                .is_err()
        );

        // Corrupt chapters JSON in library_cut must return Err, not empty Vec.
        let (cut_id, _) = db
            .run_sync(|c| {
                db::save_uploaded_cut(
                    c,
                    owner.id,
                    None,
                    "Corrupt chapters",
                    "",
                    "",
                    &db::NewCutRow {
                        path: "/tmp/x.mp4",
                        fingerprint: "1:2:3:4",
                        digest: "a".repeat(64).as_str(),
                        seconds: 1.0,
                        width: 1280,
                        height: 720,
                        chapters_json: r#"{"not":"an array"}"#,
                        poster: FAKE_JPEG,
                    },
                )
            })
            .unwrap();
        assert!(
            db.run_sync(|c| db::get_owned_cut(c, cut_id, owner.id))
                .is_err()
        );
    }

    #[tokio::test]
    async fn range_20_digit_end_clamps_negative_zero_normalized_and_bad_query_renders() {
        let app = TestApp::new(default_media_runner());
        let owner = app.create_user("owner", None, true);
        let cookie = app.session_cookie_for(&owner);

        let mp4 = sample_mp4_bytes(1000);
        let (st, hdrs, _) = app
            .post_multipart(
                "/add/",
                Some(&cookie),
                &[("title", "Edge cases")],
                &[("video", "edge.mp4", "video/mp4", &mp4)],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        let watch_url = hdrs.get(LOCATION).unwrap().to_str().unwrap().to_owned();
        let movie_url = watch_url.replace("/watch/", "/movie/");

        // 20-digit end exceeding u64::MAX must clamp to size-1 as in Python.
        let req = Request::builder()
            .method(Method::GET)
            .uri(&movie_url)
            .header(HOST, TEST_HOST)
            .header(COOKIE, &cookie)
            .header(RANGE, "bytes=0-99999999999999999999")
            .body(Body::empty())
            .unwrap();
        let (st, hdrs, body) = app.send(req).await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(hdrs.get(CONTENT_RANGE).unwrap(), "bytes 0-999/1000");
        assert_eq!(body.len(), 1000);

        // -0.0 note timestamp normalizes to 0, not "-0".
        let (st, _, _) = app
            .post_form(
                &watch_url,
                Some(&cookie),
                &[("at", "-0.0"), ("text", "Start frame"), ("action", "add")],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        let (_, _, watch_body) = app.get(&watch_url, Some(&cookie)).await;
        let watch_html = String::from_utf8(watch_body).unwrap();
        assert!(!watch_html.contains("data-seek=\"-0\""));
        assert!(watch_html.contains("data-seek=\"0\""));

        // Invalid UTF-8 percent-encoding in query string renders page (200), not Axum 400.
        let (st, _, _) = app.get("/?unavailable=%FF", Some(&cookie)).await;
        assert_eq!(st, StatusCode::OK);
    }

    #[tokio::test]
    async fn verify_instance_rejects_non_200_and_concurrent_duplicate_upload_deduplicates() {
        use library::cli::verify_running_instance;
        use tokio::io::AsyncWriteExt;

        // Server returning 500 with matching X-Brief-Studio must be rejected.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nX-Brief-Studio: expected-id\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await;
            }
        });
        let res = tokio::task::spawn_blocking(move || verify_running_instance(port, "expected-id"))
            .await
            .unwrap();
        srv.abort();
        assert!(matches!(res, Err(LibraryError::NoMatchingInstance)));

        // Duplicate digest inserted concurrently to same film deduplicates instead of failing with UNIQUE error.
        let tmp = TempDir::new().unwrap();
        let db = Database::open(&tmp.path().join("library.sqlite3")).unwrap();
        let owner = ensure_initial_owner(&db).unwrap();
        let digest = "b".repeat(64);
        let (first_cut, first_created) = db
            .run_sync(|c| {
                db::save_uploaded_cut(
                    c,
                    owner.id,
                    None,
                    "Race film",
                    "",
                    "",
                    &db::NewCutRow {
                        path: "/tmp/first.mp4",
                        fingerprint: "1:2:3:4",
                        digest: &digest,
                        seconds: 1.0,
                        width: 1280,
                        height: 720,
                        chapters_json: "[]",
                        poster: FAKE_JPEG,
                    },
                )
            })
            .unwrap();
        assert!(first_created);
        let film_id = db
            .run_sync(|c| Ok(db::get_owned_cut(c, first_cut, owner.id)?.unwrap().1.id))
            .unwrap();
        let (second_cut, second_created) = db
            .run_sync(|c| {
                db::save_uploaded_cut(
                    c,
                    owner.id,
                    Some(film_id),
                    "",
                    "",
                    "",
                    &db::NewCutRow {
                        path: "/tmp/second.mp4",
                        fingerprint: "1:2:3:5",
                        digest: &digest,
                        seconds: 1.0,
                        width: 1280,
                        height: 720,
                        chapters_json: "[]",
                        poster: FAKE_JPEG,
                    },
                )
            })
            .unwrap();
        assert_eq!(second_cut, first_cut);
        assert!(!second_created);

        // Oversized brand file is bounded and rejected cleanly; truncated brand multipart is rejected.
        let big_brand = tmp.path().join("huge.json");
        fs::write(&big_brand, vec![b' '; 11_000_002]).unwrap();
        assert!(matches!(
            set_brand_cli(&db, &big_brand, "owner"),
            Err(LibraryError::InvalidStyle("Style too large"))
        ));

        let app = TestApp::new(default_media_runner());
        let u = app.create_user("owner", None, true);
        let c = app.session_cookie_for(&u);
        let broken = b"--b\r\nContent-Disposition: form-data; name=\"style\"; filename=\"s.json\"\r\n\r\n{\"version\":1,\"name\":\"Cut\"";
        let req = Request::builder()
            .method(Method::POST)
            .uri("/brand/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &c)
            .header(CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(&broken[..]))
            .unwrap();
        let (st, _, _) = app.send(req).await;
        assert_eq!(st, StatusCode::FOUND);
        assert!(
            app.state
                .db
                .run_sync(|conn| db::get_brand_style(conn, u.id))
                .unwrap()
                .is_none()
        );
    }

    // ---------------------------------------------------------------------------
    // 10. Films after a restart, and after a move to another folder
    // ---------------------------------------------------------------------------

    /// A library with one film: one cut and one companion file, both in `folder`.
    struct Shelf {
        app: TestApp,
        folder: TempDir,
        cookie: String,
        watch: String,
        runner: Arc<MockRunner>,
    }

    impl Shelf {
        async fn new() -> Self {
            let runner = default_media_runner();
            let app = TestApp::new(runner.clone());
            let owner = app.create_user("owner", None, true);
            let cookie = app.session_cookie_for(&owner);
            // A given folder can be a link itself, as /tmp is on some systems.
            let folder = TempDir::new().unwrap();
            fs::write(folder.path().join("harbor.mp4"), sample_mp4_bytes(2048)).unwrap();
            fs::write(folder.path().join("slides.pdf"), b"%PDF-1.7 berth plan").unwrap();
            let mut shelf = Self {
                app,
                folder,
                cookie,
                watch: String::new(),
                runner,
            };
            shelf.import();
            let (_, _, home) = shelf.app.get("/", Some(&shelf.cookie)).await;
            shelf.watch = extract_link(&String::from_utf8(home).unwrap(), "/watch/");
            shelf
        }

        fn import(&self) {
            let catalog = self.folder.path().join("catalog.json");
            let films = json!([{
                "key": "quay",
                "title": "Quay review",
                "date": "2027-02-14",
                "cuts": [{
                    "path": self.path("harbor.mp4"),
                    "label": "Main",
                    "chapters": [{"start": 0, "title": "Opening", "text": "Weekly review."}]
                }],
                "files": [{"path": self.path("slides.pdf"), "label": "Slides"}]
            }]);
            fs::write(&catalog, films.to_string()).unwrap();
            let limit = Duration::from_secs(5);
            let db = &self.app.state.db;
            import_manifest_cli(db, &catalog, "owner", limit, self.runner.as_ref()).unwrap();
        }

        fn path(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        async fn status(&self, url: &str) -> StatusCode {
            self.app.get(url, Some(&self.cookie)).await.0
        }

        async fn page(&self) -> String {
            let (status, _, body) = self.app.get(&self.watch, Some(&self.cookie)).await;
            assert_eq!(status, StatusCode::OK);
            String::from_utf8(body).unwrap()
        }

        fn movie_url(&self) -> String {
            self.watch.replace("/watch/", "/movie/")
        }

        fn file_url(&self) -> String {
            let id: String = self.read("SELECT id FROM library_attachment");
            let id = uuid::Uuid::parse_str(&id).unwrap();
            format!("/file/{}/", id.hyphenated())
        }

        fn read<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
            let db = &self.app.state.db;
            db.run_sync(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
                .unwrap()
        }

        /// Changes one part of every stored `device:inode:size:time`.
        fn change_stored(&self, part: usize, value: &str) {
            for table in ["library_cut", "library_attachment"] {
                let stored: String = self.read(&format!("SELECT fingerprint FROM {table}"));
                let mut parts: Vec<&str> = stored.split(':').collect();
                assert_eq!(parts.len(), 4, "{stored}");
                assert_ne!(parts[part], value);
                parts[part] = value;
                let changed = parts.join(":");
                let sql = format!("UPDATE {table} SET fingerprint = ?1");
                let db = &self.app.state.db;
                db.run_sync(|c| Ok(c.execute(&sql, [&changed])?)).unwrap();
            }
        }
    }

    /// A disk can get another device number at every start of the computer.
    #[tokio::test]
    async fn films_and_files_open_after_the_device_number_changed() {
        let shelf = Shelf::new().await;
        shelf.change_stored(0, "987654");
        assert_eq!(shelf.status(&shelf.movie_url()).await, StatusCode::OK);
        assert_eq!(shelf.status(&shelf.file_url()).await, StatusCode::OK);
        let scenes = shelf.watch.replace("/watch/", "/scenes/");
        let (status, _, _) = shelf.app.post_form(&scenes, Some(&shelf.cookie), &[]).await;
        assert_eq!(status, StatusCode::OK);

        // The cover is still known, so the new import only reads the length and size.
        let before = shelf.runner.count();
        shelf.import();
        assert_eq!(shelf.runner.count(), before + 1);
    }

    #[tokio::test]
    async fn films_and_files_with_another_inode_size_or_time_stay_closed() {
        for part in 1..4 {
            let shelf = Shelf::new().await;
            shelf.change_stored(part, "7");
            let not_found = StatusCode::NOT_FOUND;
            assert_eq!(shelf.status(&shelf.movie_url()).await, not_found, "{part}");
            assert_eq!(shelf.status(&shelf.file_url()).await, not_found, "{part}");
        }
    }

    impl Shelf {
        /// Runs the command beside the open library, the way a person does.
        fn find_moved(&self, folder: &Path, dry_run: bool) -> String {
            let db = Database::open(&self.app.state.config.db_path()).unwrap();
            let mut said = Vec::new();
            find_moved_cli(&db, &[folder.to_path_buf()], dry_run, &mut said).unwrap();
            String::from_utf8(said).unwrap()
        }

        /// Every stored path and fingerprint.
        fn stored(&self) -> String {
            self.read(
                "SELECT group_concat(path || ' ' || fingerprint, char(10)) FROM (
                    SELECT path, fingerprint FROM library_cut
                    UNION ALL SELECT path, fingerprint FROM library_attachment
                    UNION ALL SELECT path, fingerprint FROM library_production)",
            )
        }
    }

    /// The path the library stores for a file.
    fn canonical(path: &Path) -> String {
        fs::canonicalize(path).unwrap().display().to_string()
    }

    #[tokio::test]
    async fn moved_films_and_files_open_again() {
        let shelf = Shelf::new().await;
        let target = TempDir::new().unwrap();
        let shelf_was = canonical(shelf.folder.path());
        let new_home = target.path().join("2027/exports");
        fs::create_dir_all(&new_home).unwrap();
        fs::write(new_home.join("another film.mp4"), sample_mp4_bytes(2047)).unwrap();
        fs::rename(shelf.path("harbor.mp4"), new_home.join("harbor.mp4")).unwrap();
        fs::remove_file(shelf.path("slides.pdf")).unwrap();
        assert_eq!(
            shelf.status(&shelf.movie_url()).await,
            StatusCode::NOT_FOUND
        );

        let film = canonical(&new_home.join("harbor.mp4"));
        let lines = format!(
            "Quay review\n  Cut \"Main\": found at {film}\n  \
             File \"Slides\": not found. It was at {shelf_was}/slides.pdf\n\n\
             Found 1 of 1 cut and 0 of 1 file.\n"
        );
        let before = shelf.stored();
        assert_eq!(
            shelf.find_moved(target.path(), true),
            format!("{lines}This was a trial. Run the command without --dry-run to save this.\n")
        );
        assert_eq!(shelf.stored(), before);

        assert_eq!(
            shelf.find_moved(target.path(), false),
            format!(
                "{lines}Saved. Reload the library page if it is open.\n\
                 For the rest, run this again with the folder they are in now.\n"
            )
        );
        assert_eq!(shelf.status(&shelf.movie_url()).await, StatusCode::OK);

        fs::write(target.path().join("slides.pdf"), b"%PDF-1.7 berth plan").unwrap();
        let said = shelf.find_moved(target.path(), false);
        assert!(said.contains("\nFound 1 of 1 file.\nSaved."), "{said}");
        assert_eq!(shelf.status(&shelf.file_url()).await, StatusCode::OK);
        assert_eq!(
            shelf.find_moved(target.path(), false),
            "Every film and file is in its place.\n"
        );
    }

    #[tokio::test]
    async fn of_two_copies_the_one_with_the_old_name_wins() {
        let shelf = Shelf::new().await;
        let target = TempDir::new().unwrap();
        for name in ["a/copy of harbor.mp4", "b/harbor.mp4", "c/harbor.mp4"] {
            let path = target.path().join(name);
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::copy(shelf.path("harbor.mp4"), path).unwrap();
        }
        fs::remove_file(shelf.path("harbor.mp4")).unwrap();
        shelf.find_moved(target.path(), false);
        let path: String = shelf.read("SELECT path FROM library_cut");
        assert_eq!(path, canonical(&target.path().join("b/harbor.mp4")));

        // Without the old name, any copy will do.
        fs::remove_dir_all(target.path().join("b")).unwrap();
        fs::remove_dir_all(target.path().join("c")).unwrap();
        shelf.find_moved(target.path(), false);
        let path: String = shelf.read("SELECT path FROM library_cut");
        assert_eq!(path, canonical(&target.path().join("a/copy of harbor.mp4")));
    }

    #[tokio::test]
    async fn other_content_is_never_taken_for_a_moved_film() {
        let shelf = Shelf::new().await;
        let target = TempDir::new().unwrap();
        let mut other = sample_mp4_bytes(2048);
        other[1500] ^= 1;
        fs::write(target.path().join("harbor.mp4"), &other).unwrap();
        // The page offers a file by its ending, so the same text under another one is no match.
        fs::rename(shelf.path("slides.pdf"), target.path().join("slides.txt")).unwrap();
        fs::write(shelf.path("harbor.mp4"), &other).unwrap();
        let before = shelf.stored();

        let said = shelf.find_moved(target.path(), false);
        let film = canonical(&shelf.path("harbor.mp4"));
        assert!(
            said.contains(&format!(
                "Cut \"Main\": not found. The file at {film} has other content now"
            )),
            "{said}"
        );
        assert!(
            said.contains("Found 0 of 1 cut and 0 of 1 file.\nNothing was changed."),
            "{said}"
        );
        assert_eq!(shelf.stored(), before);
        assert_eq!(
            shelf.status(&shelf.movie_url()).await,
            StatusCode::NOT_FOUND
        );
    }

    /// A restored backup holds the same film at the same place, but as a new file.
    #[tokio::test]
    async fn the_same_film_in_its_old_place_opens_again() {
        let shelf = Shelf::new().await;
        let empty = TempDir::new().unwrap();
        let film = shelf.path("harbor.mp4");
        fs::copy(&film, shelf.path("restored")).unwrap();
        fs::rename(shelf.path("restored"), &film).unwrap();
        assert_eq!(
            shelf.status(&shelf.movie_url()).await,
            StatusCode::NOT_FOUND
        );
        let said = shelf.find_moved(empty.path(), false);
        let film = canonical(&film);
        assert!(
            said.contains(&format!("Cut \"Main\": still at {film}\n")),
            "{said}"
        );
        assert_eq!(shelf.status(&shelf.movie_url()).await, StatusCode::OK);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_search_follows_no_links_and_skips_hidden_folders() {
        use std::os::unix::fs::symlink;
        let shelf = Shelf::new().await;
        let (target, outside) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let film = outside.path().join("harbor.mp4");
        fs::rename(shelf.path("harbor.mp4"), &film).unwrap();
        symlink(&film, target.path().join("harbor.mp4")).unwrap();
        symlink(outside.path(), target.path().join("folder")).unwrap();
        symlink(target.path(), target.path().join("circle")).unwrap();
        symlink(&film, shelf.path("harbor.mp4.old")).unwrap();
        fs::create_dir(target.path().join(".trash")).unwrap();
        fs::copy(&film, target.path().join(".trash/harbor.mp4")).unwrap();
        // A copy on another disk with a link in the old place: the folder must be named.
        fs::copy(&film, outside.path().join("copy.mp4")).unwrap();
        symlink(outside.path().join("copy.mp4"), shelf.path("harbor.mp4")).unwrap();
        let before = shelf.stored();
        let said = shelf.find_moved(target.path(), false);
        assert!(said.contains("Found 0 of 1 cut."), "{said}");
        assert_eq!(shelf.stored(), before);

        // A folder that is named may be a link or hidden.
        let said = shelf.find_moved(&target.path().join("folder"), false);
        assert!(said.contains("Found 1 of 1 cut."), "{said}");
        let path: String = shelf.read("SELECT path FROM library_cut");
        assert_eq!(path, canonical(&film));
    }

    /// The library has no checksum of a production ZIP. It knows the project and the movie in it.
    #[tokio::test]
    async fn a_moved_production_is_known_by_its_project_and_movie() {
        let shelf = Shelf::new().await;
        let movie = sample_mp4_bytes(1024);
        let packet = build_valid_production_zip("Pilot one", &movie);
        let (status, _, body) = shelf
            .app
            .post_multipart(
                "/produce/",
                Some(&shelf.cookie),
                &[],
                &[("packet", "production.zip", "application/zip", &packet)],
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let made: Value = serde_json::from_slice(&body).unwrap();
        let assemble = made["source"].as_str().unwrap().to_owned();
        let stored: String = shelf.read("SELECT path FROM library_production");
        fs::remove_file(&stored).unwrap();

        // The same size, but another project, another movie, or no production at all.
        let target = TempDir::new().unwrap();
        let mut other_movie = movie.clone();
        other_movie[900] ^= 1;
        let others = [
            build_valid_production_zip("Pilot two", &movie),
            build_valid_production_zip("Pilot one", &other_movie),
            vec![b'x'; packet.len()],
        ];
        for (i, bytes) in others.iter().enumerate() {
            assert_eq!(bytes.len(), packet.len());
            fs::write(target.path().join(format!("{i}.zip")), bytes).unwrap();
        }
        let said = shelf.find_moved(target.path(), false);
        assert!(said.contains("Pilot one\n  Production ZIP of 20"), "{said}");
        assert!(said.contains("Found 0 of 1 production ZIP."), "{said}");

        fs::write(target.path().join("production.zip"), &packet).unwrap();
        let said = shelf.find_moved(target.path(), false);
        assert!(said.contains("Found 1 of 1 production ZIP."), "{said}");
        assert_eq!(shelf.status(&assemble).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_library_that_changed_during_the_search_keeps_every_place() {
        let shelf = Shelf::new().await;
        let db = &shelf.app.state.db;
        let files = db.run_sync(|c| db::list_recorded_files(c)).unwrap();
        assert_eq!(files.len(), 2);
        shelf.change_stored(3, "7");
        let changed = shelf.stored();
        let found: Vec<_> = files
            .iter()
            .map(|file| (file, ("/new/place".to_owned(), "1:2:3:4".to_owned())))
            .collect();
        let saved = db.run_sync(|c| db::save_new_places(c, &found));
        assert!(matches!(saved, Err(LibraryError::Conflict(_))));
        assert_eq!(shelf.stored(), changed);
    }

    const FIND_COMMAND: &str = "brief-studio library find-moved FOLDER";

    #[tokio::test]
    async fn the_watch_page_says_that_a_film_is_missing_and_how_to_find_it() {
        let shelf = Shelf::new().await;
        let add_note = [("at", "0.5"), ("text", "Shorten this"), ("action", "add")];
        shelf
            .app
            .post_form(&shelf.watch, Some(&shelf.cookie), &add_note)
            .await;
        let page = shelf.page().await;
        for part in [
            "<video id=\"screen\"",
            "class=\"noteform\"",
            "data-seek=\"0.5\"",
            &format!("href=\"{}\"", shelf.file_url()),
        ] {
            assert!(page.contains(part), "{part}\n{page}");
        }
        assert!(!page.contains("missing"), "{page}");
        assert!(!page.contains(FIND_COMMAND), "{page}");

        fs::remove_file(shelf.path("harbor.mp4")).unwrap();
        fs::remove_file(shelf.path("slides.pdf")).unwrap();
        let page = shelf.page().await;
        for part in [
            "This video’s file is missing",
            "“harbor.mp4” was moved",
            FIND_COMMAND,
            "Shorten this",
            "Weekly review.",
            "<b>Missing</b>",
        ] {
            assert!(page.contains(part), "{part}\n{page}");
        }
        // Nothing on the page asks for the film or the file, or needs a playing video.
        for part in ["<video", "/movie/", "/file/", "/scenes/", "data-seek"] {
            assert!(!page.contains(part), "{part}\n{page}");
        }
        assert!(!page.contains("class=\"noteform\""), "{page}");
        assert!(!page.contains(&canonical(shelf.folder.path())), "{page}");
    }

    #[tokio::test]
    async fn the_watch_page_tells_a_changed_film_from_a_missing_one() {
        let shelf = Shelf::new().await;
        fs::write(shelf.path("harbor.mp4"), sample_mp4_bytes(4096)).unwrap();
        fs::write(shelf.path("slides.pdf"), b"%PDF-1.7 new plan").unwrap();
        let page = shelf.page().await;
        for part in [
            "This video’s file was changed",
            FIND_COMMAND,
            "+ Add cut",
            "<b>Changed</b>",
        ] {
            assert!(page.contains(part), "{part}\n{page}");
        }
        assert!(!page.contains("<video"), "{page}");
    }

    #[tokio::test]
    async fn a_file_that_does_not_open_answers_with_a_page() {
        let shelf = Shelf::new().await;
        let url = shelf.file_url();
        fs::remove_file(shelf.path("slides.pdf")).unwrap();
        let (status, headers, body) = shelf.app.get(&url, Some(&shelf.cookie)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(headers[CONTENT_TYPE], "text/html; charset=utf-8");
        let page = String::from_utf8(body).unwrap();
        for part in ["This file is missing", "“Slides”", FIND_COMMAND] {
            assert!(page.contains(part), "{part}\n{page}");
        }

        // Someone else learns nothing about it.
        let other = shelf.app.create_user("other", None, false);
        let other = shelf.app.session_cookie_for(&other);
        let (status, _, body) = shelf.app.get(&url, Some(&other)).await;
        assert_eq!((status, body.len()), (StatusCode::NOT_FOUND, 0));
    }

    /// Only the account owner works on the computer that holds the files.
    #[tokio::test]
    async fn a_member_is_sent_to_the_account_owner_for_a_missing_film() {
        let shelf = Shelf::new().await;
        shelf.app.create_user("member", None, false);
        let sql = "UPDATE library_film SET owner_id =
                       (SELECT id FROM auth_user WHERE username = 'member')";
        let db = &shelf.app.state.db;
        db.run_sync(|c| Ok(c.execute(sql, [])?)).unwrap();
        let member = db
            .run_sync(|c| db::get_user_by_username(c, "member"))
            .unwrap()
            .unwrap();
        let cookie = shelf.app.session_cookie_for(&member);
        fs::remove_file(shelf.path("harbor.mp4")).unwrap();
        fs::remove_file(shelf.path("slides.pdf")).unwrap();
        for url in [&shelf.watch, &shelf.file_url()] {
            let (_, _, body) = shelf.app.get(url, Some(&cookie)).await;
            let page = String::from_utf8(body).unwrap();
            assert!(page.contains("Ask the account owner"), "{page}");
            assert!(!page.contains(FIND_COMMAND), "{page}");
        }
    }

    #[tokio::test]
    async fn a_lost_production_offers_none_of_its_files() {
        let shelf = Shelf::new().await;
        let packet = build_valid_production_zip("Pilot one", &sample_mp4_bytes(1024));
        let (_, _, body) = shelf
            .app
            .post_multipart(
                "/produce/",
                Some(&shelf.cookie),
                &[],
                &[("packet", "production.zip", "application/zip", &packet)],
            )
            .await;
        let made: Value = serde_json::from_slice(&body).unwrap();
        let watch = made["watch"].as_str().unwrap();
        let assemble = made["source"].as_str().unwrap();
        let (_, _, body) = shelf.app.get(watch, Some(&shelf.cookie)).await;
        let page = String::from_utf8(body).unwrap();
        assert!(page.contains(assemble), "{page}");
        assert!(page.contains("/deck/"), "{page}");

        let stored: String = shelf.read("SELECT path FROM library_production");
        fs::remove_file(&stored).unwrap();
        let (_, _, body) = shelf.app.get(watch, Some(&shelf.cookie)).await;
        let page = String::from_utf8(body).unwrap();
        assert!(!page.contains(assemble), "{page}");
        assert!(!page.contains("/deck/"), "{page}");
        // The film itself is a file of its own.
        assert!(page.contains("<video"), "{page}");
        assert!(page.contains("/movie/\""), "{page}");
        let deck = assemble.replace("/assemble/", "/deliver/") + "deck/";
        let (status, _, body) = shelf.app.get(&deck, Some(&shelf.cookie)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let page = String::from_utf8(body).unwrap();
        assert!(page.contains("This file is missing"), "{page}");
    }
}
