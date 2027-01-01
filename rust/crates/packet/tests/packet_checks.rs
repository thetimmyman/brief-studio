#[cfg(test)]
mod packet_checks {
    use std::io::{Cursor, Write};

    use packet::{FILES, Limits, PacketError, normalized, read, valid_scene_id};
    use serde_json::{Value, json};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    struct SceneSpec {
        id: String,
        layout: String,
        title: String,
        say: String,
        source: String,
        seconds: f64,
    }

    struct Fixture {
        project: Value,
        timeline: Value,
        script: Value,
        wav: Vec<u8>,
        pptx: Vec<u8>,
        brief_html: Vec<u8>,
        brief_md: Vec<u8>,
        narration_txt: Vec<u8>,
        review_md: Vec<u8>,
        preview_mp4: Vec<u8>,
        extra: Vec<(String, Vec<u8>)>,
        omit: Vec<String>,
        duplicate: Vec<String>,
    }

    fn make_wav(channels: u16, bits: u16, sample_rate: u32, samples: usize) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: bits,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for _ in 0..(samples * usize::from(channels)) {
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        cursor.into_inner()
    }

    fn escape_xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    fn build_pptx(scenes: &[SceneSpec]) -> Vec<u8> {
        let mut entries = Vec::new();
        for (idx, scene) in scenes.iter().enumerate() {
            let num = idx + 1;
            let chart_xml = if scene.layout == "chart" {
                r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#
            } else {
                ""
            };
            let slide = format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                    r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" "#,
                    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">"#,
                    r#"<p:cSld><p:spTree>"#,
                    r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
                    r#"<p:txBody><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>"#,
                    r#"{}</p:spTree></p:cSld></p:sld>"#,
                ),
                escape_xml(&scene.title),
                chart_xml
            );
            entries.push((format!("ppt/slides/slide{num}.xml"), slide.into_bytes()));

            let mut bullets = String::new();
            bullets.push_str("<a:p><a:r><a:t>Notes</a:t></a:r></a:p>");
            for field in [&scene.say, &scene.source] {
                for line in field.lines().filter(|l| !l.trim().is_empty()) {
                    bullets.push_str(&format!(
                        r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>{}</a:t></a:r></a:p>"#,
                        escape_xml(line)
                    ));
                }
            }
            let notes = format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                    r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" "#,
                    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">{}</p:notes>"#,
                ),
                bullets
            );
            entries.push((
                format!("ppt/notesSlides/notesSlide{num}.xml"),
                notes.into_bytes(),
            ));
        }
        zip_entries(&entries)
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

    /// Raw stored ZIP writer allowing duplicate filenames (unlike `ZipWriter`) to test duplicate detection.
    fn zip_entries_raw(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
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

    fn zip_entries(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
        let unique: std::collections::HashSet<&str> =
            entries.iter().map(|(n, _)| n.as_str()).collect();
        if unique.len() != entries.len() {
            return zip_entries_raw(entries);
        }
        let mut cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(name, opts).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        cursor.into_inner()
    }

    fn sample_scenes() -> Vec<SceneSpec> {
        vec![
            SceneSpec {
                id: "intro".into(),
                layout: "cover".into(),
                title: "North Harbor & Pier Plan".into(),
                say: "First line.\nSecond line.".into(),
                source: "[1] Dock log 2027-04-12.".into(),
                seconds: 2.0,
            },
            SceneSpec {
                id: "bars_1".into(),
                layout: "chart".into(),
                title: "Throughput Comparison".into(),
                say: "Capacity rose after retraining.".into(),
                source: "".into(),
                seconds: 1.5,
            },
        ]
    }

    fn build_fixture(scenes: &[SceneSpec]) -> Fixture {
        let mut project_scenes = Vec::new();
        let mut timeline_scenes = Vec::new();
        let mut script_scenes = Vec::new();
        let mut frame = 0u64;

        for s in scenes {
            let beats: Vec<&str> = s
                .say
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let scene_frames = ((s.seconds + 0.4) * 30.0).ceil() as u64;
            project_scenes.push(json!({
                "id": s.id,
                "layout": s.layout,
                "title": s.title,
                "say": s.say,
                "source": s.source,
                "custom_note": 42.50,
                "audio": {
                    "text": s.say,
                    "seconds": s.seconds,
                    "provider": "fixture/test/000000000000"
                }
            }));
            timeline_scenes.push(json!({
                "id": s.id,
                "frame": frame,
                "start": frame as f64 / 30.0,
                "frames": scene_frames,
                "dur": scene_frames as f64 / 30.0,
                "estimated": false,
                "beats": beats.iter().map(|b| json!({"text": b})).collect::<Vec<_>>()
            }));
            script_scenes.push(json!({
                "id": s.id,
                "beats": beats.iter().map(|b| json!({"say": b, "gap": 0.38})).collect::<Vec<_>>()
            }));
            frame += scene_frames;
        }

        Fixture {
            project: json!({
                "version": 1,
                "title": "North Harbor Operations",
                "theme": "Harbor",
                "unknown_keep": { "z": 1, "a": 2 },
                "scenes": project_scenes,
            }),
            timeline: json!({
                "title": "North Harbor Operations",
                "fps": 30,
                "frames": frame,
                "total": frame as f64 / 30.0,
                "scenes": timeline_scenes,
            }),
            script: json!({
                "title": "North Harbor Operations",
                "scenes": script_scenes,
            }),
            wav: make_wav(1, 16, 48_000, (frame * 1600) as usize),
            pptx: build_pptx(scenes),
            brief_html: b"<!doctype html><title>Brief</title>".to_vec(),
            brief_md: b"# North Harbor Operations\n".to_vec(),
            narration_txt: b"First line.\n".to_vec(),
            review_md: b"# Review\n".to_vec(),
            preview_mp4: b"synthetic-mp4-bytes".to_vec(),
            extra: Vec::new(),
            omit: Vec::new(),
            duplicate: Vec::new(),
        }
    }

    impl Fixture {
        fn to_zip(&self) -> Vec<u8> {
            let project_bytes = serde_json::to_vec(&self.project).unwrap();
            let timeline_bytes = serde_json::to_vec(&self.timeline).unwrap();
            let script_bytes = serde_json::to_vec(&self.script).unwrap();
            let base: Vec<(&str, &[u8])> = vec![
                ("project.brief.json", &project_bytes),
                ("slides.pptx", &self.pptx),
                ("brief.html", &self.brief_html),
                ("brief.md", &self.brief_md),
                ("narration.txt", &self.narration_txt),
                ("review.md", &self.review_md),
                ("script.json", &script_bytes),
                ("build/timeline.json", &timeline_bytes),
                ("build/narration.wav", &self.wav),
                ("preview.mp4", &self.preview_mp4),
            ];
            let mut entries = Vec::new();
            for (name, bytes) in base {
                if self.omit.iter().any(|o| o == name) {
                    continue;
                }
                entries.push((name.to_owned(), bytes.to_vec()));
                if self.duplicate.iter().any(|d| d == name) {
                    entries.push((name.to_owned(), bytes.to_vec()));
                }
            }
            for (name, bytes) in &self.extra {
                entries.push((name.clone(), bytes.clone()));
            }
            zip_entries(&entries)
        }

        fn total_uncompressed_bytes(&self) -> u64 {
            let project_len = serde_json::to_vec(&self.project).unwrap().len() as u64;
            let timeline_len = serde_json::to_vec(&self.timeline).unwrap().len() as u64;
            let script_len = serde_json::to_vec(&self.script).unwrap().len() as u64;
            project_len
                + timeline_len
                + script_len
                + self.pptx.len() as u64
                + self.brief_html.len() as u64
                + self.brief_md.len() as u64
                + self.narration_txt.len() as u64
                + self.review_md.len() as u64
                + self.wav.len() as u64
                + self.preview_mp4.len() as u64
        }
    }

    #[test]
    fn valid_packet_accepted_for_local_and_library_and_preserves_unknown_fields() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture
            .extra
            .push(("format.txt".into(), b"brief-studio-v1\n".to_vec()));
        let zip = fixture.to_zip();

        let pkt_local = read(Cursor::new(&zip), Limits::LOCAL).unwrap();
        assert_eq!(pkt_local.project.scenes.len(), 2);
        assert_eq!(pkt_local.timeline.frames, 129);
        assert_eq!(pkt_local.project_json["unknown_keep"]["z"], json!(1));
        assert_eq!(pkt_local.project_json["unknown_keep"]["a"], json!(2));

        let pkt_lib = read(Cursor::new(&zip), Limits::LIBRARY).unwrap();
        assert_eq!(pkt_lib.project.title, "North Harbor Operations");
    }

    #[test]
    fn invalid_zip_bytes_rejected() {
        let err = read(Cursor::new(b"not a zip archive"), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InvalidPacket));
        assert_eq!(
            err.to_string(),
            "Select the Production ZIP exported by Brief Studio."
        );
    }

    #[test]
    fn missing_required_file_rejected() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.omit.push("review.md".into());
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InvalidPacket));
    }

    #[test]
    fn duplicate_required_file_rejected() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.duplicate.push("brief.md".into());
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InvalidPacket));
    }

    #[test]
    fn extra_file_rejected_in_library_but_ignored_in_local() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture
            .extra
            .push(("unexpected.txt".into(), b"hello".to_vec()));
        let zip = fixture.to_zip();

        assert!(read(Cursor::new(&zip), Limits::LOCAL).is_ok());
        let err = read(Cursor::new(&zip), Limits::LIBRARY).err().unwrap();
        assert!(matches!(err, PacketError::UnsupportedContents));
        assert_eq!(err.to_string(), "Unsupported contents");
    }

    #[test]
    fn duplicate_format_txt_rejected_in_library() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.extra.push(("format.txt".into(), b"1".to_vec()));
        fixture.extra.push(("format.txt".into(), b"1".to_vec()));
        let err = read(Cursor::new(fixture.to_zip()), Limits::LIBRARY)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::LibraryTooLarge));
        assert_eq!(err.to_string(), "Split a large project before saving it");
    }

    #[test]
    fn total_size_limit_exact_and_limit_plus_one() {
        let fixture = build_fixture(&sample_scenes());
        let exact = fixture.total_uncompressed_bytes();
        let zip = fixture.to_zip();

        let ok_limits = Limits {
            max_total_bytes: exact,
            ..Limits::LOCAL
        };
        assert!(read(Cursor::new(&zip), ok_limits).is_ok());

        let fail_limits = Limits {
            max_total_bytes: exact - 1,
            ..Limits::LOCAL
        };
        let err = read(Cursor::new(&zip), fail_limits).err().unwrap();
        assert!(matches!(err, PacketError::TooLarge));
        assert_eq!(err.to_string(), "Split this large project into sections.");
    }

    #[test]
    fn forged_zip_header_size_is_refused_whatever_the_limit() {
        let mut fixture = build_fixture(&sample_scenes());
        // Highly compressible payload: 200 KiB of zeros compresses to ~250 bytes.
        fixture.preview_mp4 = vec![0u8; 200 * 1024];
        let mut zip = fixture.to_zip();

        // Corrupt declared uncompressed size fields in local & central headers for preview.mp4 to 1 byte
        // so any check trusting ZIP metadata would see 1 byte instead of 200 KiB.
        let needle = b"preview.mp4";
        let mut pos = 0;
        let mut patched = 0;
        while let Some(rel) = zip[pos..].windows(needle.len()).position(|w| w == needle) {
            let name_start = pos + rel;
            // Local header signature PK\x03\x04 is 30 bytes before name; uncompressed size at +22..+26.
            if name_start >= 30 && &zip[name_start - 30..name_start - 26] == b"PK\x03\x04" {
                let off = name_start - 30 + 22;
                zip[off..off + 4].copy_from_slice(&1u32.to_le_bytes());
                patched += 1;
            }
            // Central directory signature PK\x01\x02 is 46 bytes before name; uncompressed size at +24..+28.
            if name_start >= 46 && &zip[name_start - 46..name_start - 42] == b"PK\x01\x02" {
                let off = name_start - 46 + 24;
                zip[off..off + 4].copy_from_slice(&1u32.to_le_bytes());
                patched += 1;
            }
            pos = name_start + needle.len();
        }
        assert_eq!(patched, 2);

        // Reading stops as soon as the real data passes the declared size, so the file is
        // broken and not merely too large: both for a limit below and far above the real size.
        let small = Limits {
            max_total_bytes: fixture.total_uncompressed_bytes() - 100 * 1024,
            ..Limits::LOCAL
        };
        for limits in [small, Limits::LOCAL] {
            let err = read(Cursor::new(&zip), limits).err().unwrap();
            assert!(matches!(err, PacketError::InvalidPacket), "{err:?}");
        }
    }

    #[test]
    fn library_project_size_limit_exact_and_limit_plus_one() {
        let fixture = build_fixture(&sample_scenes());
        let project_len = serde_json::to_vec(&fixture.project).unwrap().len() as u64;
        let zip = fixture.to_zip();

        let ok_limits = Limits {
            max_project_bytes: Some(project_len),
            ..Limits::LIBRARY
        };
        assert!(read(Cursor::new(&zip), ok_limits).is_ok());

        let fail_limits = Limits {
            max_project_bytes: Some(project_len - 1),
            ..Limits::LIBRARY
        };
        let err = read(Cursor::new(&zip), fail_limits).err().unwrap();
        assert!(matches!(err, PacketError::ProjectTooLarge));
        assert_eq!(err.to_string(), "The project exceeds the revision limit");
    }

    #[test]
    fn inner_pptx_xml_bomb_stopped_at_limit() {
        let fixture = build_fixture(&sample_scenes());
        let zip = fixture.to_zip();
        let limits = Limits {
            max_deck_xml_bytes: 50,
            ..Limits::LOCAL
        };
        let err = read(Cursor::new(&zip), limits).err().unwrap();
        assert!(matches!(err, PacketError::TooLarge));
    }

    #[test]
    fn unsupported_version_and_fps_rejected() {
        for bad_version in [json!(0), json!(2), json!(true), json!(1.0), json!("1")] {
            let mut fixture = build_fixture(&sample_scenes());
            fixture.project["version"] = bad_version;
            let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
                .err()
                .unwrap();
            assert!(matches!(err, PacketError::UnsupportedFormat));
            assert_eq!(err.to_string(), "Unsupported project format");
        }

        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["fps"] = json!(60);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::UnsupportedFormat));
    }

    #[test]
    fn future_version_with_different_schema_still_reports_unsupported_format() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.project = json!({ "version": 2, "chapters": [] });
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::UnsupportedFormat));
    }

    #[test]
    fn bad_utf8_in_json_rejected_without_leaking_bytes() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.omit.push("script.json".into());
        fixture
            .extra
            .push(("script.json".into(), vec![0xff, 0xfe, b'{', b'}']));
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::MalformedJson("script.json")));
    }

    #[test]
    fn scene_id_validation_edges() {
        assert!(valid_scene_id("a"));
        assert!(valid_scene_id(&format!("a{}", "b".repeat(63))));
        assert!(!valid_scene_id(""));
        assert!(!valid_scene_id("1abc"));
        assert!(!valid_scene_id("_abc"));
        assert!(!valid_scene_id(&format!("a{}", "b".repeat(64))));
        assert!(!valid_scene_id("bad.id"));
    }

    #[test]
    fn duplicate_invalid_or_mismatched_scene_ids_rejected() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.project["scenes"][1]["id"] = json!("intro");
        fixture.timeline["scenes"][1]["id"] = json!("intro");
        fixture.script["scenes"][1]["id"] = json!("intro");
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentSceneIds));

        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["scenes"][0]["id"] = json!("other");
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentSceneIds));

        let mut fixture = build_fixture(&sample_scenes());
        fixture.script["scenes"].as_array_mut().unwrap().pop();
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentSceneIds));
    }

    #[test]
    fn narration_and_beat_mismatches_rejected() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["scenes"][0]["estimated"] = json!(true);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Regenerate narration for intro");

        let mut fixture = build_fixture(&sample_scenes());
        fixture.project["scenes"][0]["audio"]["text"] = json!("Old text");
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Regenerate narration for intro");

        // Wrong beat order in timeline.
        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["scenes"][0]["beats"]
            .as_array_mut()
            .unwrap()
            .reverse();
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Regenerate narration for intro");

        // Missing audio object.
        let mut fixture = build_fixture(&sample_scenes());
        fixture.project["scenes"][1]
            .as_object_mut()
            .unwrap()
            .remove("audio");
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Regenerate narration for bars_1");
    }

    #[test]
    fn timing_and_duration_mismatches_rejected() {
        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["scenes"][1]["start"] = json!(9.9);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Timing mismatch in bars_1");

        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["scenes"][0]["frames"] = json!(73);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Timing mismatch in intro");

        let mut fixture = build_fixture(&sample_scenes());
        fixture.timeline["total"] = json!(99.0);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentDuration));
    }

    #[test]
    fn empty_scenes_and_duration_over_18000_frames_rejected() {
        let fixture = build_fixture(&[]);
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentDuration));

        // 18001 frames exceeds 600s limit.
        let long_scene = vec![SceneSpec {
            id: "long".into(),
            layout: "cover".into(),
            title: "Long".into(),
            say: "Line.".into(),
            source: "".into(),
            seconds: 599.61, // ceil((599.61 + 0.4) * 30) = 18001
        }];
        let mut fixture = build_fixture(&long_scene);
        fixture.wav = Vec::new(); // rejected before wav check
        let err = read(Cursor::new(fixture.to_zip()), Limits::LOCAL)
            .err()
            .unwrap();
        assert!(matches!(err, PacketError::InconsistentDuration));
    }

    #[test]
    fn library_scene_count_and_title_length_limits() {
        let mut scenes = Vec::new();
        for i in 1..=60 {
            scenes.push(SceneSpec {
                id: format!("s{i}"),
                layout: "cover".into(),
                title: format!("Slide {i}"),
                say: "Short.".into(),
                source: "".into(),
                seconds: 0.1,
            });
        }
        let mut ok_fixture = build_fixture(&scenes);
        ok_fixture.project["title"] = json!("a".repeat(180));
        assert!(read(Cursor::new(ok_fixture.to_zip()), Limits::LIBRARY).is_ok());

        let mut bad_title = build_fixture(&sample_scenes());
        bad_title.project["title"] = json!("a".repeat(181));
        assert!(matches!(
            read(Cursor::new(bad_title.to_zip()), Limits::LIBRARY),
            Err(PacketError::TitleOrSceneCount)
        ));

        let mut blank_title = build_fixture(&sample_scenes());
        blank_title.project["title"] = json!("   ");
        assert!(matches!(
            read(Cursor::new(blank_title.to_zip()), Limits::LIBRARY),
            Err(PacketError::TitleOrSceneCount)
        ));

        scenes.push(SceneSpec {
            id: "s61".into(),
            layout: "cover".into(),
            title: "Slide 61".into(),
            say: "Short.".into(),
            source: "".into(),
            seconds: 0.1,
        });
        let over_scenes = build_fixture(&scenes);
        assert!(matches!(
            read(Cursor::new(over_scenes.to_zip()), Limits::LIBRARY),
            Err(PacketError::TitleOrSceneCount)
        ));
    }

    #[test]
    fn voice_track_format_length_and_truncation_checked() {
        let mut stereo = build_fixture(&sample_scenes());
        stereo.wav = make_wav(2, 16, 48_000, 129 * 1600);
        assert!(matches!(
            read(Cursor::new(stereo.to_zip()), Limits::LOCAL),
            Err(PacketError::VoiceTrack)
        ));

        let mut wrong_rate = build_fixture(&sample_scenes());
        wrong_rate.wav = make_wav(1, 16, 24_000, 129 * 1600);
        assert!(matches!(
            read(Cursor::new(wrong_rate.to_zip()), Limits::LOCAL),
            Err(PacketError::VoiceTrack)
        ));

        let mut wrong_len = build_fixture(&sample_scenes());
        wrong_len.wav = make_wav(1, 16, 48_000, 129 * 1600 - 1);
        assert!(matches!(
            read(Cursor::new(wrong_len.to_zip()), Limits::LOCAL),
            Err(PacketError::VoiceTrack)
        ));

        let mut truncated = build_fixture(&sample_scenes());
        truncated.wav.truncate(100);
        assert!(matches!(
            read(Cursor::new(truncated.to_zip()), Limits::LOCAL),
            Err(PacketError::VoiceTrack)
        ));
    }

    #[test]
    fn deck_title_notes_chart_entities_and_bad_utf8_checked() {
        // Mismatched slide count.
        let mut bad_count = build_fixture(&sample_scenes());
        bad_count.pptx = build_pptx(&sample_scenes()[..1]);
        assert!(matches!(
            read(Cursor::new(bad_count.to_zip()), Limits::LOCAL),
            Err(PacketError::SlideCount)
        ));

        // Title mismatch.
        let mut wrong_title_scenes = sample_scenes();
        wrong_title_scenes[0].title = "Wrong Title".into();
        let mut bad_title = build_fixture(&sample_scenes());
        bad_title.pptx = build_pptx(&wrong_title_scenes);
        assert_eq!(
            read(Cursor::new(bad_title.to_zip()), Limits::LOCAL)
                .err()
                .unwrap()
                .to_string(),
            "Check the editable title on slide 1"
        );

        // Notes mismatch.
        let mut wrong_notes_scenes = sample_scenes();
        wrong_notes_scenes[0].say = "Different line.".into();
        let mut bad_notes = build_fixture(&sample_scenes());
        bad_notes.pptx = build_pptx(&wrong_notes_scenes);
        assert_eq!(
            read(Cursor::new(bad_notes.to_zip()), Limits::LOCAL)
                .err()
                .unwrap()
                .to_string(),
            "Check the narration and sources on slide 1"
        );

        // Chart missing on layout == "chart".
        let mut no_chart_scenes = sample_scenes();
        no_chart_scenes[1].layout = "cover".into();
        let mut bad_chart = build_fixture(&sample_scenes());
        bad_chart.pptx = build_pptx(&no_chart_scenes);
        assert_eq!(
            read(Cursor::new(bad_chart.to_zip()), Limits::LOCAL)
                .err()
                .unwrap()
                .to_string(),
            "Check the editable chart on slide 2"
        );

        // Shape without <cNvPr> does not crash; bad UTF-8 in XML is rejected.
        let mut custom_pptx = build_fixture(&sample_scenes());
        let slide1 = concat!(
            r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>"#,
            r#"<p:sp><p:txBody><a:p><a:r><a:t>Ignored</a:t></a:r></a:p></p:txBody></p:sp>"#,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
            r#"<p:txBody><a:p><a:r><a:t>North Harbor &amp; Pier Plan</a:t></a:r></a:p></p:txBody></p:sp>"#,
            r#"</p:spTree></p:cSld></p:sld>"#,
        );
        let slide2 = concat!(
            r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a" xmlns:c="urn:c"><p:cSld><p:spTree>"#,
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>"#,
            r#"<p:txBody><a:p><a:r><a:t>Throughput</a:t></a:r><a:r><a:t>Comparison</a:t></a:r></a:p></p:txBody></p:sp>"#,
            r#"<c:chart/></p:spTree></p:cSld></p:sld>"#,
        );
        let notes1 = concat!(
            r#"<p:notes xmlns:p="urn:p" xmlns:a="urn:a">"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>First line.</a:t></a:r></a:p>"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Second line.</a:t></a:r></a:p>"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>[1] Dock log 2027-04-12.</a:t></a:r></a:p>"#,
            r#"</p:notes>"#,
        );
        let notes2 = concat!(
            r#"<p:notes xmlns:p="urn:p" xmlns:a="urn:a">"#,
            r#"<a:p><a:pPr><a:buChar char="."/></a:pPr><a:r><a:t>Capacity rose after retraining.</a:t></a:r></a:p>"#,
            r#"</p:notes>"#,
        );
        custom_pptx.pptx = zip_entries(&[
            ("ppt/slides/slide1.xml".into(), slide1.as_bytes().to_vec()),
            ("ppt/slides/slide2.xml".into(), slide2.as_bytes().to_vec()),
            (
                "ppt/notesSlides/notesSlide1.xml".into(),
                notes1.as_bytes().to_vec(),
            ),
            (
                "ppt/notesSlides/notesSlide2.xml".into(),
                notes2.as_bytes().to_vec(),
            ),
        ]);
        assert!(read(Cursor::new(custom_pptx.to_zip()), Limits::LOCAL).is_ok());

        let mut bad_utf8_deck = build_fixture(&sample_scenes());
        bad_utf8_deck.pptx = zip_entries(&[
            (
                "ppt/slides/slide1.xml".into(),
                vec![b'<', b's', b'>', 0xff, 0xfe, b'<', b'/', b's', b'>'],
            ),
            ("ppt/slides/slide2.xml".into(), slide2.as_bytes().to_vec()),
        ]);
        assert!(matches!(
            read(Cursor::new(bad_utf8_deck.to_zip()), Limits::LOCAL),
            Err(PacketError::SlideTitle(1))
        ));
    }

    #[test]
    fn extract_all_and_extract_file_work_and_normalize_spaces() {
        assert_eq!(normalized("  alpha \t\n  beta  "), "alpha beta");

        let fixture = build_fixture(&sample_scenes());
        let mut pkt = read(Cursor::new(fixture.to_zip()), Limits::LOCAL).unwrap();
        let mut preview = Vec::new();
        let written = pkt.extract_file("preview.mp4", &mut preview).unwrap();
        assert_eq!(written, b"synthetic-mp4-bytes".len() as u64);
        assert_eq!(preview, b"synthetic-mp4-bytes");

        assert!(matches!(
            pkt.extract_file("format.txt", &mut Vec::new()),
            Err(PacketError::UnsupportedContents)
        ));

        let dir = std::env::temp_dir().join(format!("packet-extract-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        pkt.extract_all(&dir).unwrap();
        for file in FILES {
            assert!(dir.join(file).is_file(), "missing extracted file {file}");
        }
        // Extracting again into the same directory must not overwrite existing files.
        assert!(matches!(pkt.extract_all(&dir), Err(PacketError::Io(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
