//! The real program, run the way a person runs it.

#[cfg(test)]
mod program {
    use std::fs;
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use tempfile::TempDir;

    /// A home folder that holds a copy of the program, away from this checkout.
    struct Home {
        folder: TempDir,
        program: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let folder = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
            let built = env!("CARGO_BIN_EXE_brief-studio");
            let bin = folder.path().join("a/b/c/bin");
            fs::create_dir_all(&bin).unwrap();
            let program = bin.join(PathBuf::from(built).file_name().unwrap());
            fs::hard_link(built, &program)
                .or_else(|_| fs::copy(built, &program).map(|_| ()))
                .unwrap();
            Self { folder, program }
        }

        fn command(&self, words: &[&str]) -> Command {
            let mut command = Command::new(&self.program);
            command
                .args(words)
                .current_dir(self.folder.path())
                .env("HOME", self.folder.path())
                .env_remove("BRIEF_STUDIO_HOME")
                .env_remove("BRIEF_STUDIO_ROOT");
            command
        }

        fn run(&self, words: &[&str]) -> Output {
            self.command(words).output().unwrap()
        }
    }

    fn said(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim().to_owned()
    }

    #[test]
    fn library_commands_work_in_the_home_folder() {
        let home = Home::new();
        let data = home.folder.path().join(".local/share/brief-studio");

        let init = home.run(&["library", "init"]);
        assert!(init.status.success(), "{}", said(&init.stderr));
        let saved = fs::canonicalize(data.join("library.sqlite3")).unwrap();
        assert_eq!(said(&init.stdout), format!("Saved {}", saved.display()));

        let reset = ["library", "password", "--user", "owner", "--yes"];
        let reset = home.run(&[&reset[..], &["--no-browser"]].concat());
        assert!(reset.status.success(), "{}", said(&reset.stderr));
        assert!(said(&reset.stdout).starts_with("Choose a new password for owner"));

        let find = |folder| home.run(&["library", "find-moved", "--dry-run", folder]);
        let all = "Every film and file is in its place.";
        assert_eq!(said(&find(".").stdout), all);
        assert_eq!(said(&find("films").stderr), "Could not find films.");
        assert!(!find("films").status.success());

        // Nothing listens on this port.
        let open = home.run(&["library", "open", "--no-browser", "--port", "1024"]);
        assert_eq!(
            said(&open.stderr),
            "No matching local library. Run brief-studio library serve."
        );
    }

    #[test]
    fn serve_says_where_to_run_it_or_what_to_build() {
        let home = Home::new();
        let serve = home.run(&["library", "serve", "--no-browser"]);
        assert!(!serve.status.success());
        assert_eq!(
            said(&serve.stderr),
            "Run this in the Brief Studio folder, or name that folder with --root."
        );

        let checkout = home.folder.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        let named = home.run(&["library", "serve", "--no-browser", "--root", "checkout"]);
        assert_eq!(
            said(&named.stderr),
            "Build the editor first: run brief-studio kit build in checkout."
        );

        // Private data never goes into a folder that is shared as source.
        let inside = home
            .command(&["library", "init", "--root", "checkout"])
            .env("BRIEF_STUDIO_HOME", checkout.join("data"))
            .output()
            .unwrap();
        assert_eq!(
            said(&inside.stderr),
            "Choose a private data folder outside the source tree."
        );
        assert!(!checkout.join("data").exists());
    }

    #[cfg(unix)]
    mod stopping {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        use std::process::{Child, Stdio};
        use std::thread::sleep;
        use std::time::{Duration, Instant};

        use super::*;

        fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
            let end = Instant::now() + Duration::from_secs(30);
            while !ready() {
                assert!(Instant::now() < end, "{what} took too long");
                sleep(Duration::from_millis(20));
            }
        }

        fn interrupt(child: &Child) {
            let pid = child.id().to_string();
            let sent = Command::new("kill").args(["-INT", &pid]).status();
            assert!(sent.unwrap().success());
        }

        fn ended(mut child: Child) -> (Option<i32>, String) {
            wait_until("the end", || child.try_wait().unwrap().is_some());
            let mut errors = String::new();
            let mut pipe = child.stderr.take().unwrap();
            pipe.read_to_string(&mut errors).unwrap();
            (child.wait().unwrap().code(), errors)
        }

        fn write_program(path: &Path, text: &str) {
            fs::write(path, text).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }

        /// v2 reports any other file in the project folder as unsaved work.
        #[test]
        fn a_stopped_rebuild_leaves_nothing_behind() {
            let home = Home::new();
            let project = home.folder.path().join("project");
            let out = project.join("out");
            for dir in [".v2", "src", "out/kept", "out/.brief-studio-cut-off"] {
                fs::create_dir_all(project.join(dir)).unwrap();
            }
            fs::write(out.join(".brief-studio-cut-off/master.mp4"), b"half").unwrap();
            fs::write(project.join("src/studio-files.json"), b"{}").unwrap();
            fs::write(
                project.join("src/timeline.json"),
                br#"{"fps": 30, "frames": 30, "total": 1.0, "scenes": []}"#,
            )
            .unwrap();

            let tools = home.folder.path().join("tools");
            fs::create_dir(&tools).unwrap();
            write_program(
                &tools.join("ffprobe"),
                r#"#!/bin/sh
echo '{"streams":[{"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"nb_frames":"30"}]}'
"#,
            );
            write_program(
                &tools.join("ffmpeg"),
                r#"#!/bin/sh
case "$*" in
*libx264*) for target; do :; done; echo half > "$target"; exec sleep 300 ;;
*print_format=json*) echo '{"input_i":"-18","input_tp":"-3","input_lra":"6","input_thresh":"-29","target_offset":"0"}' >&2 ;;
*) printf 'Summary:\n  I: -16.0 LUFS\n' >&2 ;;
esac
"#,
            );

            let path = format!(
                "{}:{}",
                tools.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let child = home
                .command(&["rebuild"])
                .current_dir(&project)
                .env("PATH", path)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let names = || -> Vec<String> {
                let mut names: Vec<String> = fs::read_dir(&out)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect();
                names.sort();
                names
            };
            wait_until("the encoder", || {
                names().first().is_some_and(|first| {
                    first.starts_with(".brief-studio-")
                        && out.join(first).join("master.mp4").exists()
                }) && names().len() == 2
                    && !out.join(".brief-studio-cut-off").exists()
            });
            interrupt(&child);
            let (code, errors) = ended(child);
            assert_eq!(code, Some(130), "{errors}");
            assert_eq!(
                errors,
                "Stopping. Press Ctrl+C again to stop now.\nStopped.\n"
            );
            assert_eq!(names(), ["kept"]);
        }

        #[test]
        fn the_library_stops_while_a_request_is_open() {
            let home = Home::new();
            let checkout = home.folder.path().join("checkout");
            fs::create_dir_all(checkout.join("dist")).unwrap();
            fs::write(checkout.join("dist/Brief Studio.html"), b"<html></html>").unwrap();
            let port = {
                let free = TcpListener::bind("127.0.0.1:0").unwrap();
                free.local_addr().unwrap().port()
            };
            let child = home
                .command(&["library", "serve", "--no-browser", "--root", "checkout"])
                .args(["--port", &port.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();

            let mut open = None;
            wait_until("the library", || {
                open = TcpStream::connect(("127.0.0.1", port)).ok();
                open.is_some()
            });
            // The page waits for the rest of this form.
            let mut open = open.unwrap();
            write!(
                open,
                "POST /login/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 100\r\n\r\nusername="
            )
            .unwrap();
            sleep(Duration::from_millis(300));

            let asked = Instant::now();
            interrupt(&child);
            let (code, errors) = ended(child);
            assert_eq!(code, Some(0), "{errors}");
            assert!(errors.contains("Stopping."), "{errors}");
            assert!(
                asked.elapsed() > Duration::from_secs(4),
                "the open request got no time"
            );
        }
    }
}
