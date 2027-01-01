#[cfg(test)]
mod kit_tests {
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};

    use kit::error::KitError;
    use kit::{build, release, verify_release_zip};
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .expect("workspace root")
            .to_path_buf()
    }

    fn sha256_file(path: &Path) -> String {
        hex::encode(Sha256::digest(fs::read(path).unwrap()))
    }

    fn copy_rel(src_root: &Path, dst_root: &Path, rel: &str) {
        let dst = dst_root.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::copy(src_root.join(rel), dst).unwrap();
    }

    fn write_rel(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    fn make_synthetic_checkout() -> TempDir {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        write_rel(
        root,
        "index.html",
        b"<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; connect-src 'none'\"><style>/* CSS */</style></head><body><script id=\"example\" type=\"application/json\"><!-- EXAMPLE --></script><!-- JS --><!-- LIBRARY --></body></html>",
    );
        write_rel(root, "style.css", b"body { color: #111; }");
        write_rel(
            root,
            "sample.json",
            r#"{
  "version": 1,
  "title": "Ferry <pilot> caf\u00e9",
  "scenes": [
    {
      "id": "intro",
      "layout": "cover",
      "title": "Harbor <check>",
      "say": "First beat at caf\u00e9."
    },
    {
      "id": "close",
      "layout": "decision",
      "title": "Decide",
      "say": "Approve the trial."
    }
  ]
}"#
            .as_bytes(),
        );
        write_rel(
            root,
            "example/timing.json",
            r#"{
  "intro": {
    "provider": "Synthetic",
    "text": "First beat at caf\u00e9.",
    "seconds": 3.5,
    "cues": [0.22, 1.9699583333333335]
  },
  "close": {
    "provider": "Synthetic",
    "text": "Approve the trial.",
    "seconds": 2.0,
    "cues": [0.22]
  }
}"#
            .as_bytes(),
        );
        write_rel(root, "dock.jpg", b"\xff\xd8\xff\xe0FAKEJPEG");
        write_rel(root, "example/intro.mp3", b"ID3INTRO");
        write_rel(root, "example/close.mp3", b"ID3CLOSE");

        for (rel, body) in [
            (
                "node_modules/pptxgenjs/dist/pptxgen.bundle.js",
                "var pptx = '</script>';",
            ),
            (
                "node_modules/mp4-muxer/build/mp4-muxer.js",
                "var muxer = 1;",
            ),
            ("project.js", "var p = 1;"),
            ("layout.js", "var l = 2;"),
            ("evidence.js", "var ev = 3;"),
            ("outputs.js", "var o = 4;"),
            ("video.js", "var v = 5;"),
            ("feedback.js", "var f = 6;"),
            ("compare.js", "var c = 7;"),
            ("editor.js", "var ed = 8;"),
        ] {
            write_rel(root, rel, body.as_bytes());
        }

        for (rel, body) in [
            ("node_modules/pptxgenjs/LICENSE", "MIT -- pptxgenjs"),
            ("node_modules/jszip/LICENSE.markdown", "MIT jszip"),
            ("node_modules/pako/LICENSE", "MIT pako"),
            ("node_modules/mp4-muxer/LICENSE", "MIT mp4-muxer"),
        ] {
            write_rel(root, rel, body.as_bytes());
        }

        write_rel(
            root,
            "Start here.txt",
            b"Extract the ZIP and open Brief Studio.html. See Guide.md.\n",
        );
        write_rel(
            root,
            "GUIDE.md",
            b"# Guide\n\nOpen Brief Studio.html in a desktop browser.\n",
        );

        tmp
    }

    /// Copy what the kit is made of, so that the tests never write into the real `dist`.
    /// The packages come from `npm ci`. Without them this fails and says so: skipping
    /// would let a broken editor pass.
    fn copy_of_this_checkout() -> TempDir {
        let checkout = repo_root();
        let tmp = TempDir::new().unwrap();
        for rel in [
            "index.html",
            "style.css",
            "sample.json",
            "dock.jpg",
            "Start here.txt",
            "GUIDE.md",
            "example/timing.json",
            "example/opening.mp3",
            "example/baseline.mp3",
            "example/trial.mp3",
            "example/threshold.mp3",
            "example/decision.mp3",
            "project.js",
            "layout.js",
            "evidence.js",
            "outputs.js",
            "video.js",
            "feedback.js",
            "compare.js",
            "editor.js",
            "node_modules/pptxgenjs/dist/pptxgen.bundle.js",
            "node_modules/mp4-muxer/build/mp4-muxer.js",
            "node_modules/pptxgenjs/LICENSE",
            "node_modules/jszip/LICENSE.markdown",
            "node_modules/pako/LICENSE",
            "node_modules/mp4-muxer/LICENSE",
        ] {
            assert!(
                checkout.join(rel).is_file(),
                "{rel} is missing. Run `npm ci --ignore-scripts` in the checkout, then test again."
            );
            copy_rel(&checkout, tmp.path(), rel);
        }
        tmp
    }

    #[test]
    fn editor_of_this_checkout_has_the_recorded_checksum() {
        let tmp = copy_of_this_checkout();
        let built = build(tmp.path()).unwrap();
        let actual = format!(
            "{}  Brief Studio.html\n{}  Notices.txt\n",
            sha256_file(&built.html_path),
            sha256_file(&built.notices_path)
        );
        let recorded = include_str!("editor.sha256").replace("\r\n", "\n");
        assert_eq!(
            actual, recorded,
            "The built editor changed. If that is intended, put the new lines into \
             rust/crates/kit/tests/editor.sha256."
        );
    }

    #[test]
    fn release_of_this_checkout_passes_its_own_checks_twice_with_the_same_bytes() {
        let tmp = copy_of_this_checkout();
        let first = release(tmp.path(), None).unwrap();
        let first_bytes = fs::read(&first.zip_path).unwrap();
        let second = release(tmp.path(), None).unwrap();
        assert_eq!(first.sha256, second.sha256);
        assert_eq!(first_bytes, fs::read(&second.zip_path).unwrap());
    }

    /// The digests are what the former Python build made of the same files, so the rules
    /// stay fixed however the real editor changes.
    #[test]
    fn build_of_a_fixed_example_equals_the_former_build_byte_for_byte() {
        let tmp = make_synthetic_checkout();
        write_rel(
            tmp.path(),
            "project.js",
            "var p = 'caf\u{e9}';\r\nvar q = 2;\rvar r = '</script>';\n".as_bytes(),
        );
        write_rel(
            tmp.path(),
            "sample.json",
            r#"{"version": 1, "title": "A \ud834\udd1e <b>\u007f \"q\" \\ \/ tab\t", "ratio": 0.30000000000000004,
                "scenes": [
                  {"id": "intro", "say": "First beat at café.", "open": true, "none": null, "list": [], "map": {}},
                  {"id": "close", "say": "Approve the trial.", "count": 12345678901234567890}
                ]}"#
            .as_bytes(),
        );
        let built = build(tmp.path()).unwrap();
        assert_eq!(
            sha256_file(&built.html_path),
            "5ceee60349d6b82ef6a83e5f98e6d9cffc6c43b94c42ef83c84a2b279b329018"
        );
        assert_eq!(
            sha256_file(&built.notices_path),
            "eb88fc2dc4d0e632c29631c728c5e195ea2cd6f12b994d502a7265dd5f58e3af"
        );
    }

    /// Product files are passed on to other people, unlike the private library files.
    #[cfg(unix)]
    #[test]
    fn products_get_normal_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = make_synthetic_checkout();
        write_rel(tmp.path(), "plain.txt", b"x");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let normal = mode(&tmp.path().join("plain.txt"));
        let rel = release(tmp.path(), None).unwrap();
        assert_eq!(mode(&rel.zip_path), normal);
        assert_eq!(mode(&tmp.path().join("dist/Brief Studio.html")), normal);
        assert_eq!(mode(&tmp.path().join("dist/Notices.txt")), normal);
    }

    #[test]
    fn build_escapes_script_tags_json_and_notices_and_preserves_python_json_format() {
        let tmp = make_synthetic_checkout();
        let built = build(tmp.path()).unwrap();
        let html = fs::read_to_string(&built.html_path).unwrap();
        let notices = fs::read_to_string(&built.notices_path).unwrap();

        assert!(html.contains(r"var pptx = '<\/script>';"));
        assert!(!html.contains("var pptx = '</script>';"));
        assert!(html.contains(r"\u003cpilot> caf\u00e9"));
        assert!(html.contains(r#""seconds": 3.5, "cues": [0.22, 1.9699583333333335]"#));
        assert!(html.contains("<!--\nMIT - - pptxgenjs\n\nMIT jszip"));
        assert!(notices.starts_with("MIT -- pptxgenjs\n\nMIT jszip"));

        let pos_pptx = html.find("var pptx").unwrap();
        let pos_muxer = html.find("var muxer").unwrap();
        let pos_editor = html.find("var ed = 8").unwrap();
        assert!(pos_pptx < pos_muxer && pos_muxer < pos_editor);
    }

    #[test]
    fn build_refuses_mismatched_demo_voice_and_keeps_last_good_build() {
        let tmp = make_synthetic_checkout();
        let built = build(tmp.path()).unwrap();
        let good_html = fs::read(&built.html_path).unwrap();
        let good_notices = fs::read(&built.notices_path).unwrap();

        let broken = fs::read_to_string(tmp.path().join("sample.json"))
            .unwrap()
            .replace("Approve the trial.", "Approve a changed trial.");
        fs::write(tmp.path().join("sample.json"), broken).unwrap();

        let err = build(tmp.path()).unwrap_err();
        assert!(matches!(err, KitError::DemoVoiceMismatch { ref scene } if scene == "close"));
        assert_eq!(err.to_string(), "Update demo voice for close");
        assert_eq!(fs::read(&built.html_path).unwrap(), good_html);
        assert_eq!(fs::read(&built.notices_path).unwrap(), good_notices);
    }

    #[test]
    fn build_refuses_missing_file_with_name_and_npm_ci_hint_for_node_modules() {
        let tmp = make_synthetic_checkout();
        fs::remove_file(
            tmp.path()
                .join("node_modules/pptxgenjs/dist/pptxgen.bundle.js"),
        )
        .unwrap();
        let msg = build(tmp.path()).unwrap_err().to_string();
        assert!(
            msg.contains("node_modules/pptxgenjs/dist/pptxgen.bundle.js"),
            "msg={msg}"
        );
        assert!(msg.contains("npm ci --ignore-scripts"), "msg={msg}");

        let tmp2 = make_synthetic_checkout();
        fs::remove_file(tmp2.path().join("example/close.mp3")).unwrap();
        let msg2 = build(tmp2.path()).unwrap_err().to_string();
        assert!(msg2.contains("example/close.mp3"), "msg2={msg2}");
        assert!(!msg2.contains("npm ci"), "msg2={msg2}");

        let tmp3 = make_synthetic_checkout();
        fs::write(tmp3.path().join("style.css"), b"\xff\xfe").unwrap();
        let err3 = build(tmp3.path()).unwrap_err();
        assert!(matches!(err3, KitError::InvalidUtf8 { ref path } if path == "style.css"));
    }

    #[test]
    fn build_refuses_symlinks_and_unsafe_scene_ids() {
        let tmp = make_synthetic_checkout();
        let bad_sample = fs::read_to_string(tmp.path().join("sample.json"))
            .unwrap()
            .replace("\"close\"", "\"../escape\"");
        fs::write(tmp.path().join("sample.json"), bad_sample).unwrap();
        assert!(matches!(build(tmp.path()), Err(KitError::InvalidSceneId)));

        let empty_scenes = make_synthetic_checkout();
        fs::write(
            empty_scenes.path().join("sample.json"),
            r#"{"version": 1, "scenes": []}"#,
        )
        .unwrap();
        assert!(matches!(
            build(empty_scenes.path()),
            Err(KitError::InvalidJson {
                path: "sample.json"
            })
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let tmp2 = make_synthetic_checkout();
            let outside = TempDir::new().unwrap();
            let target = outside.path().join("external.js");
            fs::write(&target, b"var x = 1;").unwrap();
            fs::remove_file(tmp2.path().join("project.js")).unwrap();
            symlink(&target, tmp2.path().join("project.js")).unwrap();
            assert!(matches!(
                build(tmp2.path()),
                Err(KitError::UnsafePath { ref path }) if path == "project.js"
            ));
        }
    }

    #[test]
    fn release_is_reproducible_byte_for_byte_with_fixed_date_order_and_modes() {
        let tmp1 = make_synthetic_checkout();
        let tmp2 = make_synthetic_checkout();

        let rel1 = release(tmp1.path(), None).unwrap();
        let rel2 = release(tmp2.path(), None).unwrap();

        let bytes1 = fs::read(&rel1.zip_path).unwrap();
        let bytes2 = fs::read(&rel2.zip_path).unwrap();
        assert_eq!(bytes1, bytes2);
        assert_eq!(rel1.sha256, rel2.sha256);
        assert_eq!(rel1.sha256, sha256_file(&rel1.zip_path));

        let mut archive = ZipArchive::new(File::open(&rel1.zip_path).unwrap()).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let entry = archive.by_index(i).unwrap();
            names.push(entry.name().unwrap().into_owned());
            assert_eq!(
                entry.last_modified(),
                Some(DateTime::from_date_and_time(2026, 1, 1, 0, 0, 0).unwrap())
            );
            assert_eq!(entry.unix_mode().map(|m| m & 0o777), Some(0o644));
        }
        assert_eq!(
            names,
            vec![
                "Brief Studio/Brief Studio.html",
                "Brief Studio/Guide.md",
                "Brief Studio/Notices.txt",
                "Brief Studio/Start here.txt",
            ]
        );
    }

    #[test]
    fn release_with_tools_bundles_sorted_files_under_tools_and_rejects_symlinks() {
        let tmp = make_synthetic_checkout();
        let tools = TempDir::new().unwrap();
        write_rel(tools.path(), "bin/helper", b"#!/bin/sh\necho hi\n");
        write_rel(tools.path(), "README.txt", b"Local tools\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                tools.path().join("bin/helper"),
                fs::Permissions::from_mode(0o750),
            )
            .unwrap();
        }

        let rel = release(tmp.path(), Some(tools.path())).unwrap();
        let mut archive = ZipArchive::new(File::open(&rel.zip_path).unwrap()).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            let entry = archive.by_index(i).unwrap();
            names.push(entry.name().unwrap().into_owned());
            #[cfg(unix)]
            if entry.name().unwrap() == "Brief Studio/Tools/bin/helper" {
                assert_eq!(entry.unix_mode().map(|m| m & 0o777), Some(0o755));
            } else {
                assert_eq!(entry.unix_mode().map(|m| m & 0o777), Some(0o644));
            }
        }
        assert_eq!(
            names,
            vec![
                "Brief Studio/Brief Studio.html",
                "Brief Studio/Guide.md",
                "Brief Studio/Notices.txt",
                "Brief Studio/Start here.txt",
                "Brief Studio/Tools/README.txt",
                "Brief Studio/Tools/bin/helper",
            ]
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(
                tools.path().join("README.txt"),
                tools.path().join("link.txt"),
            )
            .unwrap();
            assert!(matches!(
                release(tmp.path(), Some(tools.path())),
                Err(KitError::UnsafePath { .. })
            ));
        }
    }

    /// The review files made by the editor quote the same policy, further down in its scripts.
    #[test]
    fn release_checks_the_policy_of_the_page_itself() {
        let tmp = make_synthetic_checkout();
        write_rel(
            tmp.path(),
            "feedback.js",
            br#"var page = `<meta http-equiv="Content-Security-Policy" content="connect-src 'none'">`;"#,
        );
        release(tmp.path(), None).unwrap();

        let index = fs::read_to_string(tmp.path().join("index.html")).unwrap();
        for open in [
            index.replace("connect-src 'none'", "connect-src *"),
            index.replace(
                "Content-Security-Policy",
                "Content-Security-Policy-Report-Only",
            ),
        ] {
            write_rel(tmp.path(), "index.html", open.as_bytes());
            let msg = release(tmp.path(), None).unwrap_err().to_string();
            assert!(msg.contains("connect-src 'none'"), "msg={msg}");
            assert!(!tmp.path().join("dist/Brief Studio.zip").exists());
        }
    }

    /// A program holds addresses and system paths. Only the builder's own folder is private.
    #[test]
    fn release_takes_a_program_that_does_not_name_its_builder() {
        let tmp = make_synthetic_checkout();
        let tools = TempDir::new().unwrap();
        let system_words = b"\x7fELF\0/home/\0http://127.0.0.1:\0v2 review\0";
        write_rel(tools.path(), "brief-studio", system_words);
        release(tmp.path(), Some(tools.path())).unwrap();

        let home = std::env::home_dir().unwrap();
        let built_at_home = [system_words, home.to_str().unwrap().as_bytes(), b"/x.rs\0"].concat();
        write_rel(tools.path(), "brief-studio", &built_at_home);
        let msg = release(tmp.path(), Some(tools.path()))
            .unwrap_err()
            .to_string();
        assert!(msg.contains("Tools/brief-studio"), "msg={msg}");
        assert!(msg.contains("names your home folder"), "msg={msg}");
        assert!(!msg.contains(home.to_str().unwrap()), "msg={msg}");
        assert!(!tmp.path().join("dist/Brief Studio.zip").exists());

        // In a text file the general words still count.
        write_rel(tools.path(), "brief-studio", b"see 127.0.0.1:8000");
        assert!(release(tmp.path(), Some(tools.path())).is_err());
    }

    #[test]
    fn release_verification_deletes_zip_and_names_file_and_mark_on_findings() {
        for mark in [
            "/home/",
            "/Users/",
            "127.0.0.1:",
            "v2 push",
            "v2 publish",
            "v2 login",
            "v2 review",
        ] {
            let tmp = make_synthetic_checkout();
            write_rel(
                tmp.path(),
                "GUIDE.md",
                format!("# Guide\n\nDo not leak {mark} here.\n").as_bytes(),
            );
            let err = release(tmp.path(), None).unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("Brief Studio/Guide.md"), "msg={msg}");
            assert!(msg.contains(mark), "msg={msg}");
            assert!(
                !tmp.path().join("dist/Brief Studio.zip").exists(),
                "ZIP must be deleted on finding for {mark}"
            );
        }

        // Without --tools, pointing to Tools/ in Start here.txt fails and deletes ZIP.
        let tmp = make_synthetic_checkout();
        write_rel(
            tmp.path(),
            "Start here.txt",
            b"See Tools/README.md for optional scripts.\n",
        );
        let err = release(tmp.path(), None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Brief Studio/Start here.txt"), "msg={msg}");
        assert!(msg.contains("Tools/"), "msg={msg}");
        assert!(!tmp.path().join("dist/Brief Studio.zip").exists());

        // The same goes for the words inside the editor.
        let tmp = make_synthetic_checkout();
        write_rel(
            tmp.path(),
            "editor.js",
            b"var hint = 'Finish locally with Tools/finish.py.';",
        );
        let msg = release(tmp.path(), None).unwrap_err().to_string();
        assert!(msg.contains("Brief Studio/Brief Studio.html"), "msg={msg}");
        assert!(!tmp.path().join("dist/Brief Studio.zip").exists());

        // Direct verify_release_zip checks for HTML mismatch, missing connect-src 'none', placeholder, wrong names.
        let tmp_bad = TempDir::new().unwrap();
        let built_html = tmp_bad.path().join("built.html");
        fs::write(&built_html, b"<html><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\"></html>").unwrap();

        let make_zip = |name: &str, entries: &[(&str, &[u8])]| -> PathBuf {
            let p = tmp_bad.path().join(name);
            let f = File::create(&p).unwrap();
            let mut w = ZipWriter::new(f);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for &(k, v) in entries {
                w.start_file(k, opts).unwrap();
                w.write_all(v).unwrap();
            }
            w.finish().unwrap();
            p
        };

        let expected = vec!["Brief Studio/Brief Studio.html".to_owned()];

        let z_extra = make_zip(
            "extra.zip",
            &[
                (
                    "Brief Studio/Brief Studio.html",
                    b"<html><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\"></html>",
                ),
                ("Brief Studio/extra.txt", b"oops"),
            ],
        );
        let msg = verify_release_zip(&z_extra, &built_html, &expected, false)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("Brief Studio/extra.txt"), "msg={msg}");

        let z_diff = make_zip(
            "diff.zip",
            &[(
                "Brief Studio/Brief Studio.html",
                b"<html><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\"> altered</html>",
            )],
        );
        assert!(
            verify_release_zip(&z_diff, &built_html, &expected, false)
                .unwrap_err()
                .to_string()
                .contains("HTML differs")
        );

        let no_csp = tmp_bad.path().join("no_csp.html");
        fs::write(&no_csp, b"<html>missing csp</html>").unwrap();
        let z_nocsp = make_zip(
            "nocsp.zip",
            &[(
                "Brief Studio/Brief Studio.html",
                b"<html>missing csp</html>",
            )],
        );
        assert!(
            verify_release_zip(&z_nocsp, &no_csp, &expected, false)
                .unwrap_err()
                .to_string()
                .contains("connect-src 'none'")
        );

        let leftover = tmp_bad.path().join("leftover.html");
        fs::write(
            &leftover,
            b"<html><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\"> <!-- EXAMPLE --></html>",
        )
        .unwrap();
        let z_leftover = make_zip(
            "leftover.zip",
            &[(
                "Brief Studio/Brief Studio.html",
                b"<html><meta http-equiv=\"Content-Security-Policy\" content=\"connect-src 'none'\"> <!-- EXAMPLE --></html>",
            )],
        );
        assert!(
            verify_release_zip(&z_leftover, &leftover, &expected, false)
                .unwrap_err()
                .to_string()
                .contains("<!-- EXAMPLE -->")
        );
    }
}
