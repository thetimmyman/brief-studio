use std::collections::HashMap;

use serde::Deserialize;

use crate::KokoroError;

pub const MAX_PHONEME_LENGTH: usize = 510;
pub const SENTENCE_MARKS: &str = ".!?…";
pub const CLAUSE_MARKS: &str = ",;:";

// Compiled-in vocabulary from kokoro-onnx's config.json (token 0 is padding).
const DEFAULT_VOCAB: &[(char, i64)] = &[
    (';', 1),
    (':', 2),
    (',', 3),
    ('.', 4),
    ('!', 5),
    ('?', 6),
    ('—', 9),
    ('…', 10),
    ('"', 11),
    ('(', 12),
    (')', 13),
    ('“', 14),
    ('”', 15),
    (' ', 16),
    ('\u{0303}', 17),
    ('ʣ', 18),
    ('ʥ', 19),
    ('ʦ', 20),
    ('ʨ', 21),
    ('ᵝ', 22),
    ('\u{AB67}', 23),
    ('A', 24),
    ('I', 25),
    ('O', 31),
    ('Q', 33),
    ('S', 35),
    ('T', 36),
    ('W', 39),
    ('Y', 41),
    ('ᵊ', 42),
    ('a', 43),
    ('b', 44),
    ('c', 45),
    ('d', 46),
    ('e', 47),
    ('f', 48),
    ('h', 50),
    ('i', 51),
    ('j', 52),
    ('k', 53),
    ('l', 54),
    ('m', 55),
    ('n', 56),
    ('o', 57),
    ('p', 58),
    ('q', 59),
    ('r', 60),
    ('s', 61),
    ('t', 62),
    ('u', 63),
    ('v', 64),
    ('w', 65),
    ('x', 66),
    ('y', 67),
    ('z', 68),
    ('ɑ', 69),
    ('ɐ', 70),
    ('ɒ', 71),
    ('æ', 72),
    ('β', 75),
    ('ɔ', 76),
    ('ɕ', 77),
    ('ç', 78),
    ('ɖ', 80),
    ('ð', 81),
    ('ʤ', 82),
    ('ə', 83),
    ('ɚ', 85),
    ('ɛ', 86),
    ('ɜ', 87),
    ('ɟ', 90),
    ('ɡ', 92),
    ('ɥ', 99),
    ('ɨ', 101),
    ('ɪ', 102),
    ('ʝ', 103),
    ('ɯ', 110),
    ('ɰ', 111),
    ('ŋ', 112),
    ('ɳ', 113),
    ('ɲ', 114),
    ('ɴ', 115),
    ('ø', 116),
    ('ɸ', 118),
    ('θ', 119),
    ('œ', 120),
    ('ɹ', 123),
    ('ɾ', 125),
    ('ɻ', 126),
    ('ʁ', 128),
    ('ɽ', 129),
    ('ʂ', 130),
    ('ʃ', 131),
    ('ʈ', 132),
    ('ʧ', 133),
    ('ʊ', 135),
    ('ʋ', 136),
    ('ʌ', 138),
    ('ɣ', 139),
    ('ɤ', 140),
    ('χ', 142),
    ('ʎ', 143),
    ('ʒ', 147),
    ('ʔ', 148),
    ('ˈ', 156),
    ('ˌ', 157),
    ('ː', 158),
    ('ʰ', 162),
    ('ʲ', 164),
    ('↓', 169),
    ('→', 171),
    ('↗', 172),
    ('↘', 173),
    ('ᵻ', 177),
];

#[derive(Debug, Clone)]
pub struct Vocab {
    map: HashMap<char, i64>,
}

#[derive(Deserialize)]
struct ConfigFile {
    vocab: HashMap<String, i64>,
}

impl Default for Vocab {
    fn default() -> Self {
        Self {
            map: DEFAULT_VOCAB.iter().copied().collect(),
        }
    }
}

impl Vocab {
    /// Parse the `"vocab"` table from a Kokoro `config.json` payload.
    pub fn from_config_json(json_str: &str) -> Result<Self, KokoroError> {
        let parsed: ConfigFile =
            serde_json::from_str(json_str).map_err(|_| KokoroError::InvalidVocab)?;
        if parsed.vocab.is_empty() {
            return Err(KokoroError::InvalidVocab);
        }
        let mut map = HashMap::with_capacity(parsed.vocab.len());
        for (sym, id) in parsed.vocab {
            let mut chars = sym.chars();
            let Some(ch) = chars.next() else {
                return Err(KokoroError::InvalidVocab);
            };
            if chars.next().is_some() {
                return Err(KokoroError::InvalidVocab);
            }
            map.insert(ch, id);
        }
        Ok(Self { map })
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, ch: char) -> Option<i64> {
        self.map.get(&ch).copied()
    }

    pub fn contains(&self, ch: char) -> bool {
        self.map.contains_key(&ch)
    }

    /// Keep only characters in the vocabulary, then trim outer whitespace.
    pub fn filter_phonemes(&self, phonemes: &str) -> String {
        let filtered: String = phonemes.chars().filter(|ch| self.contains(*ch)).collect();
        filtered.trim().to_owned()
    }

    /// Keep only characters in the vocabulary, aligned 1-to-1 with `tokenize`.
    pub fn known(&self, phonemes: &str) -> String {
        phonemes.chars().filter(|ch| self.contains(*ch)).collect()
    }

    /// Map phonemes to token IDs, rejecting phoneme strings longer than `limit` Unicode scalars.
    pub fn tokenize(&self, phonemes: &str, limit: Option<usize>) -> Result<Vec<i64>, KokoroError> {
        if let Some(max) = limit {
            let len = phonemes.chars().count();
            if len > max {
                return Err(KokoroError::PhonemesTooLong { len, limit: max });
            }
        }
        Ok(phonemes.chars().filter_map(|ch| self.get(ch)).collect())
    }
}

/// Normalize raw input text before phonemization (`Tokenizer.normalize_text`).
pub fn normalize_text(text: &str) -> &str {
    text.trim()
}

/// Collapse runs of whitespace (including newlines) into single spaces (`" ".join(phonemes.split())`).
pub fn collapse_whitespace(phonemes: &str) -> String {
    phonemes.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Split `phonemes` into balanced batches of at most `max_length` Unicode scalars.
pub fn split_phonemes(phonemes: &str, max_length: usize) -> Vec<String> {
    if max_length == 0 {
        return Vec::new();
    }
    let mut atoms = Vec::new();
    collect_atoms(phonemes.trim(), max_length, 0, &mut atoms);
    if atoms.is_empty() {
        return Vec::new();
    }

    let lengths: Vec<usize> = atoms.iter().map(|a| a.chars().count()).collect();
    let fewest = pack(&lengths, max_length).len();

    let mut low = lengths.iter().copied().max().unwrap_or(0);
    let mut high = max_length;
    while low < high {
        let middle = low + (high - low) / 2;
        if pack(&lengths, middle).len() <= fewest {
            high = middle;
        } else {
            low = middle + 1;
        }
    }

    pack(&lengths, low)
        .into_iter()
        .filter_map(|(start, end)| atoms.get(start..end).map(|slice| slice.join(" ")))
        .collect()
}

/// Seconds of silence to append after a trimmed batch ending with this text.
pub fn pause_after(phonemes: &str, sentence: f32, clause: f32) -> f32 {
    match phonemes.trim_end().chars().next_back() {
        Some(ch) if SENTENCE_MARKS.contains(ch) => sentence,
        Some(ch) if CLAUSE_MARKS.contains(ch) => clause,
        _ => 0.0,
    }
}

fn collect_atoms<'a>(phonemes: &'a str, max_length: usize, level: usize, out: &mut Vec<&'a str>) {
    if phonemes.chars().count() <= max_length {
        if !phonemes.is_empty() {
            out.push(phonemes);
        }
        return;
    }

    for index in level..3 {
        let pieces = split_boundary(phonemes, index);
        if pieces.len() > 1 {
            for piece in pieces {
                collect_atoms(piece.trim(), max_length, index + 1, out);
            }
            return;
        }
    }

    // Single unbroken run longer than max_length: cut on char boundaries.
    let mut chars = phonemes.char_indices().peekable();
    while let Some(&(start, _)) = chars.peek() {
        let mut count = 0;
        let mut end = phonemes.len();
        while count < max_length {
            if chars.next().is_some() {
                count += 1;
            } else {
                break;
            }
        }
        if let Some(&(next_start, _)) = chars.peek() {
            end = next_start;
        }
        if let Some(chunk) = phonemes.get(start..end) {
            out.push(chunk);
        }
    }
}

// Level 0: `(?<=[.!?…])\s+`, Level 1: `(?<=[,;:])\s+`, Level 2: `\s+`.
fn split_boundary(text: &str, level: usize) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut seg_start = 0usize;
    let mut prev_char: Option<char> = None;
    let mut iter = text.char_indices().peekable();

    while let Some((idx, ch)) = iter.next() {
        let is_trigger = is_py_whitespace(ch)
            && match level {
                0 => prev_char.is_some_and(|p| SENTENCE_MARKS.contains(p)),
                1 => prev_char.is_some_and(|p| CLAUSE_MARKS.contains(p)),
                _ => true,
            };
        if is_trigger {
            if let Some(seg) = text.get(seg_start..idx) {
                pieces.push(seg);
            }
            let mut ws_end = idx + ch.len_utf8();
            let mut last_ws = ch;
            while let Some(&(next_idx, next_ch)) = iter.peek() {
                if is_py_whitespace(next_ch) {
                    ws_end = next_idx + next_ch.len_utf8();
                    last_ws = next_ch;
                    iter.next();
                } else {
                    break;
                }
            }
            seg_start = ws_end;
            prev_char = Some(last_ws);
        } else {
            prev_char = Some(ch);
        }
    }
    if let Some(tail) = text.get(seg_start..) {
        pieces.push(tail);
    }
    pieces
}

fn pack(lengths: &[usize], limit: usize) -> Vec<(usize, usize)> {
    let mut batches = Vec::new();
    let mut start = 0usize;
    let mut size = 0usize;

    for (index, &length) in lengths.iter().enumerate() {
        let candidate = if index == start {
            length
        } else {
            size.saturating_add(1).saturating_add(length)
        };
        if candidate > limit && index > start {
            batches.push((start, index));
            start = index;
            size = length;
        } else {
            size = candidate;
        }
    }

    if !lengths.is_empty() {
        batches.push((start, lengths.len()));
    }
    batches
}

pub(crate) fn is_py_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f')
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PHONEME_LENGTH, Vocab, collapse_whitespace, normalize_text, pause_after, split_phonemes,
    };
    use crate::KokoroError;

    #[test]
    fn default_vocab_matches_compiled_table_and_drops_unknown_chars() {
        let vocab = Vocab::default();
        assert_eq!(vocab.len(), 114);
        assert_eq!(vocab.get(';'), Some(1));
        assert_eq!(vocab.get(' '), Some(16));
        assert_eq!(vocab.get('a'), Some(43));
        assert_eq!(vocab.get('ˈ'), Some(156));
        assert_eq!(vocab.get('ᵻ'), Some(177));
        assert_eq!(vocab.get('g'), None); // ASCII g is absent; IPA ɡ (92) is present.
        assert_eq!(vocab.get('ɡ'), Some(92));

        assert_eq!(vocab.filter_phonemes("  həˈloʊ! #9 "), "həˈloʊ!");
        assert_eq!(vocab.known("ɡoʊ#"), "ɡoʊ");
        assert_eq!(
            vocab.tokenize("ɡoʊ#", Some(MAX_PHONEME_LENGTH)).unwrap(),
            vec![92, 57, 135]
        );
    }

    #[test]
    fn vocab_from_config_json_validates_entries() {
        let ok = Vocab::from_config_json(r#"{"vocab": {"a": 1, "ə": 2}}"#).unwrap();
        assert_eq!(ok.get('a'), Some(1));
        assert_eq!(ok.get('ə'), Some(2));

        assert!(matches!(
            Vocab::from_config_json(r#"{"vocab": {}}"#),
            Err(KokoroError::InvalidVocab)
        ));
        assert!(matches!(
            Vocab::from_config_json(r#"{"vocab": {"ab": 1}}"#),
            Err(KokoroError::InvalidVocab)
        ));
        assert!(matches!(
            Vocab::from_config_json("not json"),
            Err(KokoroError::InvalidVocab)
        ));
    }

    #[test]
    fn tokenize_enforces_exact_limit_and_rejects_limit_plus_one() {
        let vocab = Vocab::default();
        // Use multi-byte IPA characters to verify counting by Unicode scalar, not UTF-8 bytes.
        let at_limit: String = "ə".repeat(MAX_PHONEME_LENGTH);
        assert!(at_limit.len() > MAX_PHONEME_LENGTH);
        assert_eq!(
            vocab
                .tokenize(&at_limit, Some(MAX_PHONEME_LENGTH))
                .unwrap()
                .len(),
            MAX_PHONEME_LENGTH
        );

        let over_limit: String = "ə".repeat(MAX_PHONEME_LENGTH + 1);
        assert!(matches!(
            vocab.tokenize(&over_limit, Some(MAX_PHONEME_LENGTH)),
            Err(KokoroError::PhonemesTooLong {
                len: 511,
                limit: 510
            })
        ));
    }

    #[test]
    fn split_phonemes_keeps_at_limit_intact_and_splits_limit_plus_one() {
        let at_limit = "a".repeat(MAX_PHONEME_LENGTH);
        assert_eq!(
            split_phonemes(&at_limit, MAX_PHONEME_LENGTH),
            vec![at_limit]
        );

        // 511 chars with a sentence stop in the middle splits cleanly at the stop.
        let left = format!("{}.", "a".repeat(254));
        let right = format!("{}.", "b".repeat(254));
        let over = format!("{left} {right}");
        assert_eq!(over.chars().count(), MAX_PHONEME_LENGTH + 1);
        assert_eq!(split_phonemes(&over, MAX_PHONEME_LENGTH), vec![left, right]);

        // Unbroken multi-byte run of 511 IPA scalars slices into 2 balanced parts or 510 + 1?
        // The chunker yields [510, 1], then `low = max(lengths) = 510`, producing [510, 1].
        let unbroken = "ə".repeat(MAX_PHONEME_LENGTH + 1);
        let parts = split_phonemes(&unbroken, MAX_PHONEME_LENGTH);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].chars().count(), MAX_PHONEME_LENGTH);
        assert_eq!(parts[1].chars().count(), 1);
    }

    #[test]
    fn split_phonemes_balances_clauses_and_computes_pauses() {
        let text = "one, two, three, four, five.";
        let parts = split_phonemes(text, 16);
        assert_eq!(parts, vec!["one, two, three,", "four, five."]);
        assert!((pause_after(&parts[0], 0.25, 0.1) - 0.1).abs() < 1e-6);
        assert!((pause_after(&parts[1], 0.25, 0.1) - 0.25).abs() < 1e-6);
        assert_eq!(pause_after("plain words", 0.25, 0.1), 0.0);
    }

    #[test]
    fn empty_text_normalization_and_splitting() {
        assert_eq!(normalize_text("   \n\t "), "");
        assert_eq!(collapse_whitespace("  a\n\nb \t c  "), "a b c");
        assert!(split_phonemes("", MAX_PHONEME_LENGTH).is_empty());
        assert!(split_phonemes("   \n\t ", MAX_PHONEME_LENGTH).is_empty());
    }
}
