use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use zip::ZipArchive;

use crate::KokoroError;

pub const STYLE_DIM: usize = 256;
pub const MAX_VOICE_BYTES: usize = 16 * 1024 * 1024;
const MAX_NPY_HEADER_LEN: usize = 4096;
const NPY_MAGIC: &[u8; 6] = b"\x93NUMPY";

#[derive(Debug, Clone)]
pub struct VoiceStyle {
    rows: usize,
    data: Vec<f32>,
}

impl VoiceStyle {
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Style row for a batch of `token_count` tokens (`voice[min(n, rows) - 1]`).
    pub fn row_for_tokens(&self, token_count: usize) -> Option<&[f32]> {
        if token_count == 0 || self.rows == 0 {
            return None;
        }
        let row = token_count.min(self.rows) - 1;
        let start = row.checked_mul(STYLE_DIM)?;
        let end = start.checked_add(STYLE_DIM)?;
        self.data.get(start..end)
    }
}

/// Read one named voice from a Kokoro `.bin` (`.npz` ZIP) file.
pub fn load_voice(path: &Path, voice_name: &str) -> Result<VoiceStyle, KokoroError> {
    let file = File::open(path)?;
    load_voice_from_reader(file, voice_name)
}

/// Read one named voice from any seekable ZIP stream.
pub fn load_voice_from_reader<R: Read + Seek>(
    reader: R,
    voice_name: &str,
) -> Result<VoiceStyle, KokoroError> {
    if voice_name.is_empty()
        || voice_name.contains('/')
        || voice_name.contains('\\')
        || voice_name.contains("..")
    {
        return Err(KokoroError::VoiceNotFound);
    }

    let mut archive = ZipArchive::new(reader).map_err(|_| KokoroError::VoicesArchive)?;
    let with_ext = format!("{voice_name}.npy");
    let entry_name = if archive.index_for_name(&with_ext).is_some() {
        with_ext
    } else if archive.index_for_name(voice_name).is_some() {
        voice_name.to_owned()
    } else {
        return Err(KokoroError::VoiceNotFound);
    };

    let entry = archive
        .by_name(&entry_name)
        .map_err(|_| KokoroError::VoicesArchive)?;
    if entry.size() > MAX_VOICE_BYTES as u64 {
        return Err(KokoroError::VoiceTooLarge);
    }

    // Cap actual decompressed bytes even if the ZIP header lies about entry size.
    let mut raw = Vec::new();
    let cap = (MAX_VOICE_BYTES as u64).saturating_add(1);
    entry
        .take(cap)
        .read_to_end(&mut raw)
        .map_err(|_| KokoroError::VoicesArchive)?;
    if raw.len() > MAX_VOICE_BYTES {
        return Err(KokoroError::VoiceTooLarge);
    }

    parse_npy(&raw)
}

/// Strictly parse a NumPy `.npy` buffer into a `[rows, 1, 256]` float32 `VoiceStyle`.
pub fn parse_npy(bytes: &[u8]) -> Result<VoiceStyle, KokoroError> {
    if bytes.len() > MAX_VOICE_BYTES {
        return Err(KokoroError::VoiceTooLarge);
    }
    if bytes.get(..6) != Some(NPY_MAGIC.as_slice()) {
        return Err(KokoroError::InvalidNpy("missing NPY magic"));
    }
    let Some(&major) = bytes.get(6) else {
        return Err(KokoroError::InvalidNpy("truncated version"));
    };
    let Some(&minor) = bytes.get(7) else {
        return Err(KokoroError::InvalidNpy("truncated version"));
    };
    if minor != 0 || !matches!(major, 1..=3) {
        return Err(KokoroError::InvalidNpy("unsupported NPY version"));
    }

    let (header_start, header_len) = if major == 1 {
        let Some(len_bytes) = bytes.get(8..10) else {
            return Err(KokoroError::InvalidNpy("truncated v1 header length"));
        };
        let arr: [u8; 2] = len_bytes
            .try_into()
            .map_err(|_| KokoroError::InvalidNpy("truncated v1 header length"))?;
        (10usize, usize::from(u16::from_le_bytes(arr)))
    } else {
        let Some(len_bytes) = bytes.get(8..12) else {
            return Err(KokoroError::InvalidNpy("truncated v2 header length"));
        };
        let arr: [u8; 4] = len_bytes
            .try_into()
            .map_err(|_| KokoroError::InvalidNpy("truncated v2 header length"))?;
        let len = usize::try_from(u32::from_le_bytes(arr))
            .map_err(|_| KokoroError::InvalidNpy("header length overflow"))?;
        (12usize, len)
    };

    if header_len == 0 || header_len > MAX_NPY_HEADER_LEN {
        return Err(KokoroError::InvalidNpy("header length out of range"));
    }
    let data_start = header_start
        .checked_add(header_len)
        .ok_or(KokoroError::InvalidNpy("header offset overflow"))?;
    let Some(header_bytes) = bytes.get(header_start..data_start) else {
        return Err(KokoroError::InvalidNpy("truncated header"));
    };
    if !header_bytes.ends_with(b"\n") {
        return Err(KokoroError::InvalidNpy("header must end with newline"));
    }
    if major <= 2 && !header_bytes.is_ascii() {
        return Err(KokoroError::InvalidNpy("non-ASCII header in NPY v1/v2"));
    }
    let header = std::str::from_utf8(header_bytes)
        .map_err(|_| KokoroError::InvalidNpy("invalid UTF-8 in header"))?;

    let (little_endian, rows) = parse_header_dict(header)?;
    let elem_count = rows
        .checked_mul(STYLE_DIM)
        .ok_or(KokoroError::InvalidNpy("shape element count overflow"))?;
    let expected_bytes = elem_count
        .checked_mul(4)
        .ok_or(KokoroError::InvalidNpy("byte length overflow"))?;

    let Some(payload) = bytes.get(data_start..) else {
        return Err(KokoroError::InvalidNpy("missing payload"));
    };
    if payload.len() != expected_bytes {
        return Err(KokoroError::InvalidNpy(
            "payload length does not match shape",
        ));
    }

    let (chunks, remainder) = payload.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(KokoroError::InvalidNpy("unaligned float payload"));
    }
    let mut data = Vec::with_capacity(elem_count);
    for &arr in chunks {
        let val = if little_endian {
            f32::from_le_bytes(arr)
        } else {
            f32::from_be_bytes(arr)
        };
        if !val.is_finite() {
            return Err(KokoroError::InvalidNpy("non-finite float in voice data"));
        }
        data.push(val);
    }

    Ok(VoiceStyle { rows, data })
}

#[derive(Clone, Copy)]
struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or("")
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_ascii_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn eat(&mut self, expected: char) -> bool {
        self.skip_ws();
        if self.rest().starts_with(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn parse_quoted_str(&mut self) -> Result<&'a str, KokoroError> {
        self.skip_ws();
        let rest = self.rest();
        let quote = match rest.chars().next() {
            Some('\'') => '\'',
            Some('"') => '"',
            _ => return Err(KokoroError::InvalidNpy("expected quoted string in header")),
        };
        self.pos += 1;
        let start = self.pos;
        let tail = self.rest();
        let Some(end_rel) = tail.find(quote) else {
            return Err(KokoroError::InvalidNpy("unterminated string in header"));
        };
        let value = tail
            .get(..end_rel)
            .ok_or(KokoroError::InvalidNpy("invalid string slice"))?;
        if value.contains('\\') {
            return Err(KokoroError::InvalidNpy(
                "unexpected escape in header string",
            ));
        }
        self.pos = start + end_rel + 1;
        Ok(value)
    }

    fn parse_ident(&mut self) -> Result<&'a str, KokoroError> {
        self.skip_ws();
        let rest = self.rest();
        let len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if len == 0 {
            return Err(KokoroError::InvalidNpy("expected identifier in header"));
        }
        let ident = rest
            .get(..len)
            .ok_or(KokoroError::InvalidNpy("invalid identifier slice"))?;
        self.pos += len;
        Ok(ident)
    }

    fn parse_shape(&mut self) -> Result<Vec<usize>, KokoroError> {
        if !self.eat('(') {
            return Err(KokoroError::InvalidNpy("shape must be a tuple"));
        }
        let mut dims = Vec::new();
        loop {
            if self.eat(')') {
                break;
            }
            self.skip_ws();
            let rest = self.rest();
            let len = rest.bytes().take_while(u8::is_ascii_digit).count();
            if len == 0 {
                return Err(KokoroError::InvalidNpy("expected integer dimension"));
            }
            let digits = rest
                .get(..len)
                .ok_or(KokoroError::InvalidNpy("invalid dimension slice"))?;
            let dim = digits
                .parse::<usize>()
                .map_err(|_| KokoroError::InvalidNpy("dimension integer overflow"))?;
            self.pos += len;
            dims.push(dim);
            if self.eat(',') {
                continue;
            }
            if self.eat(')') {
                break;
            }
            return Err(KokoroError::InvalidNpy("malformed shape tuple"));
        }
        Ok(dims)
    }
}

fn parse_header_dict(header: &str) -> Result<(bool, usize), KokoroError> {
    let mut p = Parser {
        src: header,
        pos: 0,
    };
    if !p.eat('{') {
        return Err(KokoroError::InvalidNpy("header must be a dict"));
    }

    let mut descr: Option<&str> = None;
    let mut fortran: Option<bool> = None;
    let mut shape: Option<Vec<usize>> = None;

    loop {
        if p.eat('}') {
            break;
        }
        let key = p.parse_quoted_str()?;
        if !p.eat(':') {
            return Err(KokoroError::InvalidNpy("expected ':' in header dict"));
        }
        match key {
            "descr" => {
                if descr.is_some() {
                    return Err(KokoroError::InvalidNpy("duplicate 'descr' key"));
                }
                descr = Some(p.parse_quoted_str()?);
            }
            "fortran_order" => {
                if fortran.is_some() {
                    return Err(KokoroError::InvalidNpy("duplicate 'fortran_order' key"));
                }
                let val = p.parse_ident()?;
                fortran = Some(match val {
                    "False" => false,
                    "True" => true,
                    _ => return Err(KokoroError::InvalidNpy("invalid 'fortran_order' value")),
                });
            }
            "shape" => {
                if shape.is_some() {
                    return Err(KokoroError::InvalidNpy("duplicate 'shape' key"));
                }
                shape = Some(p.parse_shape()?);
            }
            _ => return Err(KokoroError::InvalidNpy("unknown key in header dict")),
        }

        if p.eat(',') {
            continue;
        }
        if p.eat('}') {
            break;
        }
        return Err(KokoroError::InvalidNpy("expected ',' or '}' in header"));
    }

    p.skip_ws();
    if !p.rest().is_empty() {
        return Err(KokoroError::InvalidNpy("trailing data in header"));
    }

    let little_endian = match descr {
        Some("<f4") => true,
        Some(">f4") => false,
        Some(_) => return Err(KokoroError::InvalidNpy("expected float32 dtype")),
        None => return Err(KokoroError::InvalidNpy("missing 'descr' key")),
    };
    match fortran {
        Some(false) => {}
        Some(true) => return Err(KokoroError::InvalidNpy("fortran_order must be False")),
        None => return Err(KokoroError::InvalidNpy("missing 'fortran_order' key")),
    }
    let dims = shape.ok_or(KokoroError::InvalidNpy("missing 'shape' key"))?;
    let rows = match dims.as_slice() {
        [rows, 1, STYLE_DIM] if *rows >= 1 => *rows,
        _ => {
            return Err(KokoroError::InvalidNpy(
                "voice shape must be (rows, 1, 256) with rows >= 1",
            ));
        }
    };

    Ok((little_endian, rows))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::{MAX_VOICE_BYTES, STYLE_DIM, load_voice_from_reader, parse_npy};
    use crate::KokoroError;

    fn make_npy(version: (u8, u8), header: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x93NUMPY");
        out.push(version.0);
        out.push(version.1);
        if version.0 == 1 {
            out.extend_from_slice(&(header.len() as u16).to_le_bytes());
        } else {
            out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn make_valid_voice_npy(rows: usize, big_endian: bool) -> Vec<u8> {
        let descr = if big_endian { ">f4" } else { "<f4" };
        let header = format!(
            "{{'descr': '{descr}', 'fortran_order': False, 'shape': ({rows}, 1, {STYLE_DIM}), }}\n"
        );
        let mut payload = Vec::with_capacity(rows * STYLE_DIM * 4);
        for row in 0..rows {
            for col in 0..STYLE_DIM {
                let val = (row * STYLE_DIM + col) as f32 * 0.01;
                if big_endian {
                    payload.extend_from_slice(&val.to_be_bytes());
                } else {
                    payload.extend_from_slice(&val.to_le_bytes());
                }
            }
        }
        make_npy((1, 0), &header, &payload)
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn valid_zip_and_npy_selects_style_row_by_token_count() {
        let npy = make_valid_voice_npy(3, false);
        let zip = make_zip(&[("harbor_voice.npy", &npy)]);
        let style = load_voice_from_reader(Cursor::new(zip), "harbor_voice").unwrap();
        assert_eq!(style.rows(), 3);
        assert!(style.row_for_tokens(0).is_none());
        assert_eq!(style.row_for_tokens(1).unwrap()[0], 0.0);
        assert!((style.row_for_tokens(2).unwrap()[0] - 2.56).abs() < 1e-5);
        // Token counts beyond available rows clamp to the last row.
        assert_eq!(style.row_for_tokens(999), style.row_for_tokens(3));

        let be_npy = make_valid_voice_npy(2, true);
        let be_style = parse_npy(&be_npy).unwrap();
        assert!((be_style.row_for_tokens(2).unwrap()[0] - 2.56).abs() < 1e-5);
    }

    #[test]
    fn broken_zip_missing_voice_and_bad_names_return_errors() {
        assert!(matches!(
            load_voice_from_reader(Cursor::new(b"not a zip".as_slice()), "af_heart"),
            Err(KokoroError::VoicesArchive)
        ));

        let npy = make_valid_voice_npy(1, false);
        let zip = make_zip(&[("af_heart.npy", &npy)]);
        // Truncated zip must not panic.
        let cut_zip = &zip[..zip.len() / 2];
        assert!(matches!(
            load_voice_from_reader(Cursor::new(cut_zip), "af_heart"),
            Err(KokoroError::VoicesArchive)
        ));

        assert!(matches!(
            load_voice_from_reader(Cursor::new(&zip), "unknown_voice"),
            Err(KokoroError::VoiceNotFound)
        ));
        assert!(matches!(
            load_voice_from_reader(Cursor::new(&zip), "../af_heart"),
            Err(KokoroError::VoiceNotFound)
        ));
        assert!(matches!(
            load_voice_from_reader(Cursor::new(&zip), ""),
            Err(KokoroError::VoiceNotFound)
        ));
    }

    #[test]
    fn broken_and_truncated_npy_never_panics_and_checks_header_strictly() {
        let valid = make_valid_voice_npy(1, false);
        // Every prefix truncation of a valid file must fail cleanly without panicking.
        for cut in [0, 1, 5, 6, 7, 8, 9, 10, 20, valid.len() - 1] {
            assert!(
                matches!(parse_npy(&valid[..cut]), Err(KokoroError::InvalidNpy(_))),
                "cut at {cut} should fail"
            );
        }

        // Extra trailing byte rejected.
        let mut extra = valid.clone();
        extra.push(0);
        assert!(matches!(parse_npy(&extra), Err(KokoroError::InvalidNpy(_))));

        // Bad version, wrong dtype, fortran_order=True, wrong shape, bad UTF-8 in v3 header, NaN.
        let payload = vec![0u8; STYLE_DIM * 4];
        let good_hdr = "{'descr': '<f4', 'fortran_order': False, 'shape': (1, 1, 256)}\n";
        assert!(matches!(
            parse_npy(&make_npy((4, 0), good_hdr, &payload)),
            Err(KokoroError::InvalidNpy(_))
        ));
        assert!(matches!(
            parse_npy(&make_npy(
                (1, 0),
                "{'descr': '<f8', 'fortran_order': False, 'shape': (1, 1, 256)}\n",
                &vec![0u8; STYLE_DIM * 8]
            )),
            Err(KokoroError::InvalidNpy(_))
        ));
        assert!(matches!(
            parse_npy(&make_npy(
                (1, 0),
                "{'descr': '<f4', 'fortran_order': True, 'shape': (1, 1, 256)}\n",
                &payload
            )),
            Err(KokoroError::InvalidNpy(_))
        ));
        assert!(matches!(
            parse_npy(&make_npy(
                (1, 0),
                "{'descr': '<f4', 'fortran_order': False, 'shape': (1, 256)}\n",
                &payload
            )),
            Err(KokoroError::InvalidNpy(_))
        ));
        assert!(matches!(
            parse_npy(&make_npy(
                (1, 0),
                "{'descr': '<f4', 'fortran_order': False, 'shape': (0, 1, 256)}\n",
                &[]
            )),
            Err(KokoroError::InvalidNpy(_))
        ));

        let mut bad_utf8 = b"\x93NUMPY\x03\x00".to_vec();
        bad_utf8.extend_from_slice(&4u32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe, b'}', b'\n']);
        assert!(matches!(
            parse_npy(&bad_utf8),
            Err(KokoroError::InvalidNpy(_))
        ));

        let mut nan_payload = vec![0u8; STYLE_DIM * 4];
        nan_payload[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(matches!(
            parse_npy(&make_npy((1, 0), good_hdr, &nan_payload)),
            Err(KokoroError::InvalidNpy(_))
        ));
    }

    #[test]
    fn voice_size_limit_is_enforced() {
        let oversized = vec![0u8; MAX_VOICE_BYTES + 1];
        assert!(matches!(
            parse_npy(&oversized),
            Err(KokoroError::VoiceTooLarge)
        ));

        let zip = make_zip(&[("huge.npy", &oversized)]);
        assert!(matches!(
            load_voice_from_reader(Cursor::new(zip), "huge"),
            Err(KokoroError::VoiceTooLarge)
        ));
    }
}
