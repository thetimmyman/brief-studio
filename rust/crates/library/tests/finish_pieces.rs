#[cfg(test)]
mod finish_pieces {
    use std::collections::HashSet;
    use std::fs;
    use std::io::Cursor;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::http::header::{CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE};
    use axum::http::{Method, Request, StatusCode};
    use chrono::{Duration as ChronoDuration, Utc};
    use clap::Parser;
    use http_body_util::BodyExt;
    use kokoro::Platform;
    use serde_json::json;
    use studio::error::StudioError;
    use studio::runner::{RunOutput, RunSpec, Runner};
    use studio::voice::{RATE, encode_wav};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use library::AppState;
    use library::app::{Cli, DropError, run_file_shortcut_in, should_pause_after_drop};
    use library::auth::{
        generate_session_token, hash_password, make_unusable_password, password_auth_hash,
        setup_file_path, verify_password,
    };
    use library::build_router;
    use library::cli::reset_password_cli;
    use library::config::{Config, InstanceLock, SESSION_AGE_SECONDS};
    use library::db::{self, Database, SessionPayload, User};
    use library::error::LibraryError;
    use library::media::ProcessRunner;
    use library::writing::{NarratorStatus, NarratorVoice, narrator_status_for_dir_in};

    const TEST_PORT: u16 = 8741;
    const TEST_HOST: &str = "127.0.0.1:8741";
    const TEST_ORIGIN: &str = "http://127.0.0.1:8741";
    const FAST_ROUNDS: u32 = 1_000;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .expect("workspace root")
            .to_path_buf()
    }

    struct NoopProcessRunner;
    impl ProcessRunner for NoopProcessRunner {
        fn run(
            &self,
            _: &std::ffi::OsStr,
            _: &[std::ffi::OsString],
            _: Option<&Path>,
            _: &[(std::ffi::OsString, std::ffi::OsString)],
            _: Option<Vec<u8>>,
            _: Duration,
            _: usize,
        ) -> Result<Vec<u8>, LibraryError> {
            Ok(Vec::new())
        }
    }

    struct Harness {
        _data_tmp: TempDir,
        _root_tmp: TempDir,
        state: Arc<AppState>,
        router: Router,
    }

    impl Harness {
        fn new(rounds: u32) -> Self {
            let data_tmp = TempDir::new().unwrap();
            let root_tmp = TempDir::new().unwrap();
            let mut config = Config::load(
                data_tmp.path().join("data"),
                Some(root_tmp.path().to_path_buf()),
                TEST_PORT,
            )
            .unwrap();
            config.password_rounds = rounds;
            let db = Database::open(&config.db_path()).unwrap();
            let state = Arc::new(AppState::with_runner(
                config,
                db,
                Arc::new(NoopProcessRunner),
            ));
            let router = build_router(Arc::clone(&state));
            Self {
                _data_tmp: data_tmp,
                _root_tmp: root_tmp,
                state,
                router,
            }
        }

        fn create_user(&self, username: &str, password: Option<&str>, is_staff: bool) -> User {
            let rounds = self.state.config.password_rounds;
            let encoded = match password {
                Some(pw) => hash_password(pw, rounds),
                None => make_unusable_password(),
            };
            self.state
                .db
                .run_sync(|c| db::create_user(c, username, &encoded, is_staff))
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
                .run_sync(|c| db::insert_session(c, &hash, &payload, exp))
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

        async fn post_form(
            &self,
            uri: &str,
            cookie: Option<&str>,
            fields: &[(&str, &str)],
        ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
            let encoded = fields
                .iter()
                .map(|(k, v)| format!("{}={}", url_enc(k), url_enc(v)))
                .collect::<Vec<_>>()
                .join("&");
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
    }

    fn url_enc(s: &str) -> String {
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

    fn extract_activation_token(html: &[u8]) -> String {
        let text = String::from_utf8_lossy(html);
        let (_, rest) = text.split_once('#').expect("fragment token in setup html");
        rest.split('"').next().expect("quoted token").to_owned()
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

    type StudioHandler = Box<dyn Fn(&RunSpec) -> Result<RunOutput, StudioError> + Send + Sync>;

    struct FakeStudioRunner {
        tools: HashSet<String>,
        windows: bool,
        calls: Mutex<Vec<RunSpec>>,
        handler: StudioHandler,
    }

    impl FakeStudioRunner {
        fn new(
            tools: &[&str],
            windows: bool,
            handler: impl Fn(&RunSpec) -> Result<RunOutput, StudioError> + Send + Sync + 'static,
        ) -> Self {
            Self {
                tools: tools.iter().map(|s| (*s).to_owned()).collect(),
                windows,
                calls: Mutex::new(Vec::new()),
                handler: Box::new(handler),
            }
        }
    }

    impl Runner for FakeStudioRunner {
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
            let nb = name.as_bytes();
            let nl = nb.len() as u16;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nl.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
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
            cd.extend_from_slice(&nl.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(nb);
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

    fn write_minimal_production_zip(dest: &Path) {
        let say = "Dock line opens cleanly.";
        let project = json!({
            "version": 1,
            "title": "Ferry Trial",
            "theme": "Harbor",
            "scenes": [{
                "id": "opening",
                "layout": "cover",
                "title": "Opening Summary",
                "body": "Morning plan",
                "say": say,
                "source": "Harbor log 2027-04-01",
                "audio": { "text": say, "seconds": 0.6, "provider": "fixture/m/111111111111" }
            }]
        });
        let timeline = json!({
            "title": "Ferry Trial",
            "fps": 30,
            "frames": 30,
            "total": 1.0,
            "scenes": [{
                "id": "opening",
                "frame": 0,
                "start": 0.0,
                "frames": 30,
                "dur": 1.0,
                "estimated": false,
                "beats": [{ "text": say }]
            }]
        });
        let script = json!({
            "title": "Ferry Trial",
            "scenes": [{ "id": "opening", "beats": [{ "say": say, "gap": 0.38 }] }]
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
            ("preview.mp4", b"FAKE_MP4"),
        ]);
        fs::write(dest, zip).unwrap();
    }

    #[tokio::test]
    async fn password_reset_requires_confirmation_invalidates_old_auth_and_works_with_lock_held() {
        let app = Harness::new(FAST_ROUNDS);
        let owner = app.create_user("owner", Some("OldHarbor#2027"), true);
        let sess1 = app.session_cookie_for(&owner);
        let sess2 = app.session_cookie_for(&owner);

        // Hold InstanceLock to simulate a running library server.
        let _server_lock = InstanceLock::acquire(&app.state.config.data_dir).unwrap();

        // Without terminal and without --yes -> refuses and changes nothing.
        let mut out = Vec::new();
        let err = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            false,
            false,
            &mut Cursor::new(b""),
            &mut out,
        )
        .unwrap_err();
        assert!(matches!(err, LibraryError::ConfirmationRequired));

        // Interactive terminal with default empty / "n" cancels and changes nothing.
        for reply in [&b"\n"[..], &b"n\n"[..]] {
            let mut prompt = Vec::new();
            let err = reset_password_cli(
                &app.state.config,
                &app.state.db,
                "owner",
                false,
                true,
                &mut Cursor::new(reply),
                &mut prompt,
            )
            .unwrap_err();
            assert!(matches!(err, LibraryError::Cancelled));
            assert!(String::from_utf8(prompt).unwrap().contains("[y/N]"));
        }
        let (st, _, _) = app.get("/", Some(&sess1)).await;
        assert_eq!(st, StatusCode::OK);

        // Interactive "y" proceeds, writes 0600 setup file, stops old password and ends all sessions.
        let mut prompt = Vec::new();
        let path = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            false,
            true,
            &mut Cursor::new(b"y\n"),
            &mut prompt,
        )
        .unwrap();
        assert_eq!(
            path,
            app.state.config.data_dir.join("Set up Brief Studio.html")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Old sessions immediately rejected.
        for cookie in [&sess1, &sess2] {
            let (st, hdrs, _) = app.get("/", Some(cookie)).await;
            assert_eq!(st, StatusCode::FOUND);
            assert!(
                hdrs.get(LOCATION)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("/login/")
            );
        }

        // Old password immediately rejected at /login/.
        let (st, _, body) = app
            .post_form(
                "/login/",
                None,
                &[("username", "owner"), ("password", "OldHarbor#2027")],
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("correct username and password")
        );

        // New setup link activates and removes setup file.
        let token = extract_activation_token(&fs::read(&path).unwrap());
        let (st, hdrs, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &token),
                    ("new_password1", "FreshHarbor#2028"),
                    ("new_password2", "FreshHarbor#2028"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert_eq!(hdrs.get(LOCATION).unwrap(), "/");
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn password_reset_for_member_uses_username_and_rejects_unknown_or_disabled() {
        let app = Harness::new(FAST_ROUNDS);
        let _owner = app.create_user("owner", Some("OwnerPass#2027"), true);
        let alice = app.create_user("alice", Some("AlicePass#2027"), false);
        let bob = app.create_user("bob", Some("BobPass#2027"), false);
        app.state
            .db
            .run_sync(|c| db::update_member_active(c, bob.id, false, None))
            .unwrap();

        let mut sink = Vec::new();
        let unknown_msg = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "nobody",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap_err()
        .to_string();
        assert!(unknown_msg.contains("nobody"), "msg={unknown_msg}");
        for existing in ["alice", "bob", "owner"] {
            assert!(unknown_msg.contains(existing), "msg={unknown_msg}");
        }

        let disabled_msg = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "bob",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap_err()
        .to_string();
        assert!(disabled_msg.contains("disabled"), "msg={disabled_msg}");
        for existing in ["alice", "bob", "owner"] {
            assert!(disabled_msg.contains(existing), "msg={disabled_msg}");
        }

        // Member setup file lives beside owner's file with username in filename.
        let path = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "alice",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap();
        assert_eq!(path.parent(), Some(app.state.config.data_dir.as_path()));
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .contains("alice")
        );
        assert_eq!(path, setup_file_path(&app.state.config.data_dir, &alice));

        let token = extract_activation_token(&fs::read(&path).unwrap());
        let (st, _, _) = app
            .post_form(
                &format!("/activate/{}/", alice.id),
                None,
                &[
                    ("code", &token),
                    ("new_password1", "AliceFresh#2028"),
                    ("new_password2", "AliceFresh#2028"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);
        assert!(
            !path.exists(),
            "member setup file must be removed on activation"
        );
    }

    #[tokio::test]
    async fn second_setup_link_invalidates_first_for_reset_and_member_setup() {
        let app = Harness::new(FAST_ROUNDS);
        let owner = app.create_user("owner", Some("OwnerPass#2027"), true);
        let pending = app.create_user("charlie", None, false);
        let owner_cookie = app.session_cookie_for(&owner);

        // 1. Two member setup downloads via /accounts/{id}/setup/ -> only second works.
        let (st1, _, body1) = app
            .post_form(
                &format!("/accounts/{}/setup/", pending.id),
                Some(&owner_cookie),
                &[],
            )
            .await;
        assert_eq!(st1, StatusCode::OK);
        let tok1 = extract_activation_token(&body1);

        let (st2, _, body2) = app
            .post_form(
                &format!("/accounts/{}/setup/", pending.id),
                Some(&owner_cookie),
                &[],
            )
            .await;
        assert_eq!(st2, StatusCode::OK);
        let tok2 = extract_activation_token(&body2);
        assert_ne!(tok1, tok2);

        let (st_old, _, _) = app
            .post_form(
                &format!("/activate/{}/", pending.id),
                None,
                &[
                    ("code", &tok1),
                    ("new_password1", "CharliePass#2028"),
                    ("new_password2", "CharliePass#2028"),
                ],
            )
            .await;
        assert_eq!(st_old, StatusCode::BAD_REQUEST);

        let (st_new, _, _) = app
            .post_form(
                &format!("/activate/{}/", pending.id),
                None,
                &[
                    ("code", &tok2),
                    ("new_password1", "CharliePass#2028"),
                    ("new_password2", "CharliePass#2028"),
                ],
            )
            .await;
        assert_eq!(st_new, StatusCode::FOUND);

        // 2. Two CLI password resets for owner -> only newest setup link works.
        let mut sink = Vec::new();
        let p1 = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap();
        let r_tok1 = extract_activation_token(&fs::read(&p1).unwrap());

        let p2 = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap();
        let r_tok2 = extract_activation_token(&fs::read(&p2).unwrap());
        assert_ne!(r_tok1, r_tok2);

        let (st_stale, _, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &r_tok1),
                    ("new_password1", "OwnerFresh#2028"),
                    ("new_password2", "OwnerFresh#2028"),
                ],
            )
            .await;
        assert_eq!(st_stale, StatusCode::BAD_REQUEST);

        let (st_cur, _, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &r_tok2),
                    ("new_password1", "OwnerFresh#2028"),
                    ("new_password2", "OwnerFresh#2028"),
                ],
            )
            .await;
        assert_eq!(st_cur, StatusCode::FOUND);
    }

    #[tokio::test]
    async fn password_reset_wins_over_in_flight_password_change_and_login() {
        // Use enough PBKDF2 rounds that the server holds the request open while CLI resets.
        let app = Harness::new(250_000);
        let owner = app.create_user("owner", Some("InitialHarbor#2027"), true);
        let cookie = app.session_cookie_for(&owner);

        let router = app.router.clone();
        let req = Request::builder()
            .method(Method::POST)
            .uri("/password/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(COOKIE, &cookie)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "old_password=InitialHarbor%232027&new_password1=RaceWinner%232028&new_password2=RaceWinner%232028",
            ))
            .unwrap();
        let in_flight = tokio::spawn(async move { router.oneshot(req).await.unwrap() });

        // Wait briefly so /password/ passes middleware and enters PBKDF2 work.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut sink = Vec::new();
        let setup_path = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap();

        let resp = in_flight.await.unwrap();
        assert_eq!(resp.status(), StatusCode::FOUND);
        assert_eq!(resp.headers().get(LOCATION).unwrap(), "/login/");
        let cleared = resp.headers().get(SET_COOKIE).unwrap().to_str().unwrap();
        assert!(cleared.contains("Max-Age=0"), "cookie={cleared}");

        // The in-flight /password/ must NOT have overwritten the CLI reset.
        let reloaded = app
            .state
            .db
            .run_sync(|c| db::get_user_by_id(c, owner.id))
            .unwrap()
            .unwrap();
        assert!(!reloaded.has_usable_password());
        assert!(!verify_password("RaceWinner#2028", &reloaded.password));

        // The CLI setup link still activates cleanly.
        let tok = extract_activation_token(&fs::read(&setup_path).unwrap());
        let (st, _, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &tok),
                    ("new_password1", "AfterRace#2028"),
                    ("new_password2", "AfterRace#2028"),
                ],
            )
            .await;
        assert_eq!(st, StatusCode::FOUND);

        // Now verify an in-flight /login/ cannot mint a session or alter last_login after CLI reset.
        let router2 = app.router.clone();
        let login_req = Request::builder()
            .method(Method::POST)
            .uri("/login/")
            .header(HOST, TEST_HOST)
            .header(ORIGIN, TEST_ORIGIN)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("username=owner&password=AfterRace%232028"))
            .unwrap();
        let in_flight_login =
            tokio::spawn(async move { router2.oneshot(login_req).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let setup_path2 = reset_password_cli(
            &app.state.config,
            &app.state.db,
            "owner",
            true,
            false,
            &mut Cursor::new(b""),
            &mut sink,
        )
        .unwrap();
        let login_resp = in_flight_login.await.unwrap();
        assert!(
            login_resp.headers().get(SET_COOKIE).is_none(),
            "in-flight login must not mint session after reset"
        );
        // Setup token created during the race must still be valid (last_login not clobbered).
        let tok2 = extract_activation_token(&fs::read(&setup_path2).unwrap());
        let (st2, _, _) = app
            .post_form(
                &format!("/activate/{}/", owner.id),
                None,
                &[
                    ("code", &tok2),
                    ("new_password1", "FinalHarbor#2028"),
                    ("new_password2", "FinalHarbor#2028"),
                ],
            )
            .await;
        assert_eq!(st2, StatusCode::FOUND);
    }

    #[test]
    fn drop_shortcut_narrates_json_finishes_zip_and_refuses_existing_outputs() {
        let tmp = TempDir::new().unwrap();
        let project = tmp.path().join("harbor.brief.json");
        fs::write(
            &project,
            json!({
                "version": 1,
                "title": "Harbor",
                "scenes": [{"id": "s1", "say": "Dock trial starts Monday."}]
            })
            .to_string(),
        )
        .unwrap();

        // 1. Non-Windows without narrator.json explains what to do.
        let empty_data = TempDir::new().unwrap();
        let noop_linux = FakeStudioRunner::new(&[], false, |_| Ok(RunOutput::default()));
        let mut out = Vec::new();
        let err = run_file_shortcut_in(
            &project,
            Some(empty_data.path()),
            Platform::Linux,
            None,
            &noop_linux,
            &mut out,
        )
        .unwrap_err();
        assert!(matches!(err, DropError::NoVoiceConfigured));
        assert!(err.to_string().contains("narrator.json"));

        // 2. Non-Windows with narrator.json adapter narrates into `harbor.brief voiced.json`.
        let tools_dir = empty_data.path().join("tools");
        fs::create_dir_all(&tools_dir).unwrap();
        let adapter = tools_dir.join("speak-stub");
        fs::write(&adapter, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&adapter, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            tools_dir.join("narrator.json"),
            json!({
                "adapter": adapter.to_str().unwrap(),
                "name": "Stub voice",
                "model": "stub-v1"
            })
            .to_string(),
        )
        .unwrap();
        let wav = non_silent_24k_wav(0.5);
        let wav_c = wav.clone();
        let adapter_runner = FakeStudioRunner::new(&[], false, move |spec| {
            fs::write(&spec.args[0], &wav_c).unwrap();
            Ok(RunOutput::default())
        });
        let mut log = Vec::new();
        let voiced = run_file_shortcut_in(
            &project,
            Some(empty_data.path()),
            Platform::Linux,
            None,
            &adapter_runner,
            &mut log,
        )
        .unwrap();
        assert_eq!(voiced, tmp.path().join("harbor.brief voiced.json"));
        assert!(voiced.is_file());
        let log_text = String::from_utf8(log).unwrap();
        assert!(log_text.contains("Creating"), "log={log_text}");
        assert!(
            log_text.contains("harbor.brief voiced.json"),
            "log={log_text}"
        );
        assert!(log_text.contains("Created"), "log={log_text}");

        // 3. Running again refuses because output exists and keeps the earlier version.
        let original_voiced = fs::read(&voiced).unwrap();
        let err_exists = run_file_shortcut_in(
            &project,
            Some(empty_data.path()),
            Platform::Linux,
            None,
            &adapter_runner,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(matches!(err_exists, DropError::OutputExists));
        assert!(err_exists.to_string().contains("Keep your earlier version"));
        assert_eq!(fs::read(&voiced).unwrap(), original_voiced);

        // A tool that leaves a link instead of a sound file gets no file read for it.
        #[cfg(unix)]
        {
            let linked = tmp.path().join("linked.json");
            fs::copy(&project, &linked).unwrap();
            let elsewhere = tmp.path().join("elsewhere.wav");
            fs::write(&elsewhere, &wav).unwrap();
            let cold_data = TempDir::new().unwrap();
            fs::create_dir_all(cold_data.path().join("tools")).unwrap();
            fs::copy(
                tools_dir.join("narrator.json"),
                cold_data.path().join("tools/narrator.json"),
            )
            .unwrap();
            let link_runner = FakeStudioRunner::new(&[], false, move |spec| {
                std::os::unix::fs::symlink(&elsewhere, &spec.args[0]).unwrap();
                Ok(RunOutput::default())
            });
            let refused = run_file_shortcut_in(
                &linked,
                Some(cold_data.path()),
                Platform::Linux,
                None,
                &link_runner,
                &mut Vec::new(),
            );
            assert!(refused.is_err());
            assert!(!tmp.path().join("linked voiced.json").exists());
        }

        // 4. Windows narrates using System.Speech without needing narrator.json.
        let win_project = tmp.path().join("dock.json");
        fs::copy(&project, &win_project).unwrap();
        let wav_w = wav.clone();
        let win_runner = FakeStudioRunner::new(&[], true, move |spec| {
            assert_eq!(spec.program, "powershell.exe");
            let dest = spec
                .env
                .iter()
                .find(|(k, _)| k == "BRIEF_OUTPUT")
                .map(|(_, v)| PathBuf::from(v))
                .unwrap();
            fs::write(dest, &wav_w).unwrap();
            Ok(RunOutput::default())
        });
        let mut win_log = Vec::new();
        let win_out = run_file_shortcut_in(
            &win_project,
            None,
            Platform::Windows,
            None,
            &win_runner,
            &mut win_log,
        )
        .unwrap();
        assert_eq!(win_out, tmp.path().join("dock voiced.json"));
        assert!(win_out.is_file());

        // 5. Production .zip finishes into `NAME finished` beside original.
        let pkt = tmp.path().join("trial.zip");
        write_minimal_production_zip(&pkt);
        let finish_runner = FakeStudioRunner::new(&["ffmpeg", "ffprobe"], false, |spec| {
            let prog = spec.program.to_string_lossy();
            let args: Vec<String> = spec
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            if prog == "ffprobe" {
                let target = args.last().unwrap();
                if target.ends_with("preview.mp4") {
                    return Ok(RunOutput {
                        stdout: json!({"streams": [{"codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080, "nb_frames": "30"}]}).to_string(),
                        stderr: String::new(),
                    });
                }
                return Ok(RunOutput {
                    stdout: json!({"streams": [
                        {"codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080, "pix_fmt": "yuv420p", "avg_frame_rate": "30/1", "nb_frames": "30", "duration": "1.0"},
                        {"codec_type": "audio", "codec_name": "aac", "sample_rate": "48000", "duration": "1.0"}
                    ]}).to_string(),
                    stderr: String::new(),
                });
            }
            if prog == "ffmpeg" {
                if args.iter().any(|a| a.contains("print_format=json")) {
                    return Ok(RunOutput {
                        stdout: String::new(),
                        stderr: r#"{"input_i":"-18.0","input_tp":"-3.0","input_lra":"4.0","input_thresh":"-28.0","target_offset":"0.5"}"#.into(),
                    });
                }
                if args.iter().any(|a| a.contains("ebur128")) {
                    return Ok(RunOutput {
                        stdout: String::new(),
                        stderr: "Summary:\n  I: -16.0 LUFS\n  Peak: -2.5 dBFS\n".into(),
                    });
                }
                let out_path = Path::new(args.last().unwrap());
                fs::write(out_path, b"ENCODED").unwrap();
                return Ok(RunOutput::default());
            }
            Ok(RunOutput::default())
        });
        let mut zip_log = Vec::new();
        let finished = run_file_shortcut_in(
            &pkt,
            None,
            Platform::Linux,
            None,
            &finish_runner,
            &mut zip_log,
        )
        .unwrap();
        assert_eq!(finished, tmp.path().join("trial finished"));
        assert!(finished.join("final.mp4").is_file());
        let zip_log_s = String::from_utf8(zip_log).unwrap();
        assert!(zip_log_s.contains("Creating"));
        assert!(zip_log_s.contains("final.mp4"));

        // Re-running on same .zip refuses because `trial finished` exists.
        assert!(matches!(
            run_file_shortcut_in(
                &pkt,
                None,
                Platform::Linux,
                None,
                &finish_runner,
                &mut Vec::new()
            ),
            Err(DropError::OutputExists)
        ));

        // Unsupported extension or missing file refused.
        let txt = tmp.path().join("notes.txt");
        fs::write(&txt, b"hi").unwrap();
        assert!(matches!(
            run_file_shortcut_in(
                &txt,
                None,
                Platform::Linux,
                None,
                &finish_runner,
                &mut Vec::new()
            ),
            Err(DropError::UnsupportedInput)
        ));
        for (name, message) in [
            ("nofile.json", "Could not find nofile.json."),
            ("nofile.zip", "Could not find nofile.zip."),
            (
                "finsh",
                "finsh is neither a command nor a file here. See brief-studio --help.",
            ),
        ] {
            let refused = run_file_shortcut_in(
                Path::new(name),
                None,
                Platform::Linux,
                None,
                &finish_runner,
                &mut Vec::new(),
            );
            assert_eq!(refused.unwrap_err().to_string(), message);
        }
    }

    #[test]
    fn windows_drop_pause_detection_distinguishes_explorer_from_shells_and_pipes() {
        let none = |_: &str| false;
        assert!(should_pause_after_drop(true, true, true, none));
        assert!(!should_pause_after_drop(false, true, true, none));
        assert!(!should_pause_after_drop(true, false, true, none));
        assert!(!should_pause_after_drop(true, true, false, none));

        for shell_var in [
            "PROMPT",
            "WT_SESSION",
            "TERM",
            "TERM_PROGRAM",
            "ConEmuPID",
            "MSYSTEM",
            "SHLVL",
            "CI",
        ] {
            assert!(
                !should_pause_after_drop(true, true, true, |k| k == shell_var),
                "must not pause when {shell_var} is set"
            );
        }
    }

    #[test]
    fn narrator_json_discovers_optional_espeak_and_honors_explicit_overrides() {
        let data_dir = TempDir::new().unwrap();
        let tools = data_dir.path().join("tools");
        fs::create_dir_all(&tools).unwrap();
        let weights = tools.join("model.onnx");
        let voices = tools.join("voices.bin");
        let runtime = tools.join("libonnxruntime.so");
        fs::write(&weights, b"w").unwrap();
        fs::write(&voices, b"v").unwrap();
        fs::write(&runtime, b"r").unwrap();

        fs::write(
            tools.join("narrator.json"),
            json!({
                "weights": weights.to_str().unwrap(),
                "voices": voices.to_str().unwrap(),
                "runtime": runtime.to_str().unwrap(),
                "speakers": [{"name": "Voice", "model": "am_michael"}],
                "speed": 1.0
            })
            .to_string(),
        )
        .unwrap();

        // Empty fake root -> KokoroIncomplete explaining per-system install and settings.
        let fake_sys = TempDir::new().unwrap();
        match narrator_status_for_dir_in(data_dir.path(), Platform::Linux, Some(fake_sys.path())) {
            NarratorStatus::KokoroIncomplete { message, .. } => {
                assert!(message.contains("espeak-ng"), "msg={message}");
                assert!(message.contains("narrator.json"), "msg={message}");
                assert!(message.contains("Linux"), "msg={message}");
                assert!(message.contains("macOS"), "msg={message}");
                assert!(message.contains("Windows"), "msg={message}");
            }
            other => panic!("expected KokoroIncomplete, got {other:?}"),
        }

        // Populate fake Linux ARM64 tree -> Ready with discovered paths.
        let lib = fake_sys
            .path()
            .join("usr/lib/aarch64-linux-gnu/libespeak-ng.so.1");
        let data = fake_sys
            .path()
            .join("usr/lib/aarch64-linux-gnu/espeak-ng-data");
        fs::create_dir_all(&data).unwrap();
        fs::write(&lib, b"so").unwrap();
        fs::write(data.join("phontab"), b"ph").unwrap();

        match narrator_status_for_dir_in(data_dir.path(), Platform::Linux, Some(fake_sys.path())) {
            NarratorStatus::Ready(cfg) => match cfg.voice {
                NarratorVoice::Kokoro(paths) => {
                    assert_eq!(paths.espeak, lib);
                    assert_eq!(paths.espeak_data, Some(data));
                }
                other => panic!("expected Kokoro voice, got {other:?}"),
            },
            other => panic!("expected Ready, got {other:?}"),
        }

        // Explicit missing espeak path must NOT be replaced by discovered system lib.
        fs::write(
            tools.join("narrator.json"),
            json!({
                "weights": weights.to_str().unwrap(),
                "voices": voices.to_str().unwrap(),
                "runtime": runtime.to_str().unwrap(),
                "espeak": tools.join("nonexistent-espeak.so").to_str().unwrap(),
                "speakers": [{"name": "Voice", "model": "am_michael"}],
                "speed": 1.0
            })
            .to_string(),
        )
        .unwrap();
        assert!(matches!(
            narrator_status_for_dir_in(data_dir.path(), Platform::Linux, Some(fake_sys.path())),
            NarratorStatus::KokoroIncomplete { .. }
        ));
    }

    fn split_shell_words(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut cur = String::new();
        let mut quote: Option<char> = None;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match quote {
                Some(q) if ch == q => quote = None,
                Some(q) => {
                    if ch == '\\'
                        && q == '"'
                        && let Some(&next) = chars.peek()
                    {
                        cur.push(next);
                        chars.next();
                    } else {
                        cur.push(ch);
                    }
                }
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch.is_whitespace() => {
                    if !cur.is_empty() {
                        words.push(std::mem::take(&mut cur));
                    }
                }
                None => cur.push(ch),
            }
        }
        assert!(quote.is_none(), "unclosed quote in command: {line}");
        if !cur.is_empty() {
            words.push(cur);
        }
        words
    }

    #[test]
    fn every_indented_or_fenced_brief_studio_command_in_docs_parses_with_clap() {
        let root = repo_root();
        let docs = [
            "README.md",
            "GUIDE.md",
            "WRITING.md",
            "MAINTAINING.md",
            "Start here.txt",
        ];

        let mut parsed_count = 0usize;
        for doc in docs {
            let content = fs::read_to_string(root.join(doc)).unwrap();
            let mut in_fence = false;
            for (idx, raw_line) in content.lines().enumerate() {
                let trimmed = raw_line.trim();
                if trimmed.starts_with("```") {
                    in_fence = !in_fence;
                    continue;
                }
                let indented = raw_line.starts_with("    ") || raw_line.starts_with('\t');
                if !in_fence && !indented {
                    continue;
                }
                if trimmed == "brief-studio" || trimmed.starts_with("brief-studio ") {
                    let tokens = split_shell_words(trimmed);
                    let cli = Cli::try_parse_from(&tokens).unwrap_or_else(|e| {
                        panic!("{doc}:{} failed to parse `{trimmed}`: {e}", idx + 1)
                    });
                    if cli.command.is_none() {
                        let file = cli.file.expect("file arg when no subcommand");
                        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
                        assert!(
                            ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("zip"),
                            "{doc}:{} file shortcut must be .json or .zip: `{trimmed}`",
                            idx + 1
                        );
                    }
                    parsed_count += 1;
                }
            }
        }
        assert!(
            parsed_count >= 12,
            "expected at least 12 brief-studio commands in docs, found {parsed_count}"
        );
    }
}
