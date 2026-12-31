//! Keeps the punctuation of a text around the phonemes espeak-ng gives for it.
//!
//! espeak-ng drops punctuation, but the speech model needs it for pauses and tone.
//! So each line is cut into stretches of speech and the marks between them. Only the
//! speech goes to the engine, and the marks are put back exactly as written.
//! Stretches parted only by quotes or brackets are asked for once more together,
//! because words sound different inside a sentence than on their own.
//!
//! Written from a description of the wanted behavior and the recorded examples in
//! `punctuation_examples.jsonl`, without reference to any other implementation.

use crate::KokoroError;

/// Marks that surround words without pausing the sentence.
const ENCLOSING: &str = "\"«»“”()[]{}";
/// Marks that pause or end a sentence. `,` and `.` inside a number are not marks.
const PAUSING: &str = ",.;:!?¡¿—…";

/// Turn `text` into phonemes, asking `raw_espeak` to pronounce pieces of it.
pub(crate) fn phonemize_with<F>(text: &str, mut raw_espeak: F) -> Result<String, KokoroError>
where
    F: FnMut(&str) -> Result<String, KokoroError>,
{
    let mut lines: Vec<Line> = text
        .split('\n')
        .map(|line| line.trim_matches('\r'))
        .filter(|line| !line.chars().all(is_space))
        .map(Line::parse)
        .collect();

    for stretch in lines.iter_mut().flat_map(|line| &mut line.stretches) {
        stretch.sound = clean(&raw_espeak(stretch.text)?);
    }
    for line in &mut lines {
        let runs = line
            .stretches
            .chunk_by_mut(|stretch, _| only_encloses(stretch.marks));
        for run in runs.filter(|run| run.len() > 1) {
            let together: Vec<&str> = run.iter().map(|stretch| stretch.text).collect();
            use_sound_in_context(run, &clean(&raw_espeak(&together.join(" "))?));
        }
    }

    let spoken: Vec<String> = lines.iter().map(Line::join).collect();
    Ok(spoken.join("\n"))
}

/// One line: marks before any speech, then stretches of speech.
struct Line<'t> {
    lead: &'t str,
    stretches: Vec<Stretch<'t>>,
}

/// Words the engine hears in one go, and the marks up to the next stretch. The marks
/// include the whitespace around them and are empty only at the end of a line.
struct Stretch<'t> {
    text: &'t str,
    marks: &'t str,
    /// Cleaned phonemes: empty, or ending in a space.
    sound: String,
}

impl<'t> Line<'t> {
    fn parse(line: &'t str) -> Self {
        // The first cut may leave no speech before it. Later ones always do, because
        // marks run on to the next character that is neither a mark nor whitespace.
        let (text, marks, mut rest) = cut_at_marks(line);
        let mut parsed = Line {
            lead: "",
            stretches: Vec::new(),
        };
        if text.is_empty() {
            parsed.lead = marks;
        } else {
            parsed.stretches.push(Stretch::new(text, marks));
        }
        while !rest.is_empty() {
            let (text, marks, after) = cut_at_marks(rest);
            parsed.stretches.push(Stretch::new(text, marks));
            rest = after;
        }
        parsed
    }

    fn join(&self) -> String {
        let mut out = self.lead.to_owned();
        for stretch in &self.stretches {
            out.push_str(&stretch.sound);
            if !stretch.marks.is_empty() {
                if out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(stretch.marks);
            }
        }
        // Speech already ends in a space, so this only follows a closing mark.
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out
    }
}

impl<'t> Stretch<'t> {
    fn new(text: &'t str, marks: &'t str) -> Self {
        Stretch {
            text,
            marks,
            sound: String::new(),
        }
    }
}

/// Split into the speech before the first marks, those marks, and everything after.
fn cut_at_marks(text: &str) -> (&str, &str, &str) {
    let Some(mark) = first_mark(text) else {
        return (text, "", "");
    };
    let speech = text[..mark].trim_end_matches(is_space);
    let after = text[mark..].trim_start_matches(|c| is_space(c) || is_mark(c));
    let marks = &text[speech.len()..text.len() - after.len()];
    (speech, marks, after)
}

fn first_mark(text: &str) -> Option<usize> {
    let is_digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let mut before = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let after = chars.peek().map(|&(_, next)| next);
        let in_number = matches!(c, ',' | '.') && is_digit(before) && is_digit(after);
        if is_mark(c) && !in_number {
            return Some(at);
        }
        before = Some(c);
    }
    None
}

fn is_mark(c: char) -> bool {
    PAUSING.contains(c) || ENCLOSING.contains(c)
}

fn only_encloses(marks: &str) -> bool {
    marks.chars().all(|c| is_space(c) || ENCLOSING.contains(c))
}

/// Unicode whitespace and the four ASCII separators U+001C to U+001F.
fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// Reduce a raw reply to words of phonemes, each followed by a space.
fn clean(reply: &str) -> String {
    let mut text = reply
        .trim_matches(is_space)
        .replace('\n', " ")
        .replace("  ", " ");
    while text.contains("__") {
        text = text.replace("__", "_");
    }
    let text = without_language_flags(&text.replace("_ ", " "));
    if text.is_empty() {
        return text;
    }
    let mut words = String::with_capacity(text.len() + 1);
    for word in text.split(' ') {
        words.extend(word.trim_matches(is_space).chars().filter(|&c| c != '_'));
        words.push(' ');
    }
    words
}

/// Remove groups such as `(en-us)`. An empty `()` and an unclosed `(` stay.
fn without_language_flags(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, group)) = rest.find('(').map(|open| rest.split_at(open)) {
        let Some(close) = group.find(')') else {
            break;
        };
        kept.push_str(before);
        let (flag, after) = group.split_at(close + 1);
        if flag == "()" {
            kept.push_str(flag);
        }
        rest = after;
    }
    kept + rest
}

/// Share the words of `reply` out over `run`, if there are as many as the stretches
/// had on their own. Otherwise it is unclear which belong where, and nothing changes.
fn use_sound_in_context(run: &mut [Stretch], reply: &str) {
    let counts: Vec<usize> = run.iter().map(|part| word_count(&part.sound)).collect();
    if counts.contains(&0) || counts.iter().sum::<usize>() != word_count(reply) {
        return;
    }
    let mut rest = reply;
    for (stretch, count) in run.iter_mut().zip(counts) {
        let (words, after) = split_after_words(rest, count);
        stretch.sound = format!("{words} ");
        rest = after;
    }
}

fn word_count(sound: &str) -> usize {
    sound.split(' ').filter(|word| !word.is_empty()).count()
}

/// The first `count` words with the spaces between them, and what follows them.
fn split_after_words(sound: &str, count: usize) -> (&str, &str) {
    let sound = sound.trim_start_matches(' ');
    let mut end = 0;
    for _ in 0..count {
        let word = sound[end..].trim_start_matches(' ');
        end = sound.len() - word.len() + word.find(' ').unwrap_or(word.len());
    }
    sound.split_at(end)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{is_mark, is_space, phonemize_with};
    use crate::KokoroError;

    /// Phonemize with an engine that replies with exactly what it was sent.
    fn echo(text: &str) -> (String, Vec<String>) {
        let mut calls = Vec::new();
        let out = phonemize_with(text, |piece| {
            calls.push(piece.to_owned());
            Ok(piece.to_owned())
        });
        (out.unwrap(), calls)
    }

    /// Phonemize with an engine that gives `replies` in order.
    fn scripted(text: &str, replies: &[&str]) -> String {
        let mut replies = replies.iter();
        let out = phonemize_with(text, |_| Ok((*replies.next().unwrap()).to_owned()));
        assert!(replies.next().is_none(), "missing call for {text:?}");
        out.unwrap()
    }

    #[test]
    fn matches_every_recorded_example() {
        for line in include_str!("punctuation_examples.jsonl").lines() {
            let case: Value = serde_json::from_str(line).unwrap();
            let input = case["in"].as_str().unwrap();
            let mut calls = case["calls"].as_array().unwrap().iter();
            let out = phonemize_with(input, |piece| {
                let call = calls.next().unwrap();
                assert_eq!(piece, call[0].as_str().unwrap(), "input {input:?}");
                Ok(call[1].as_str().unwrap().to_owned())
            })
            .unwrap();
            assert_eq!(out, case["out"].as_str().unwrap(), "input {input:?}");
            assert!(calls.next().is_none(), "missing call for {input:?}");
        }
    }

    #[test]
    fn silent_text_never_reaches_the_engine() {
        for blank in ["", " ", "\n", "\r\n\r\n", " \t\u{a0}\n\u{1c}\u{1f} \n"] {
            assert_eq!(echo(blank), (String::new(), vec![]), "input {blank:?}");
        }
        assert_eq!(echo("?!").0, "?! ");
        assert_eq!(echo(" ( ) ").0, " ( ) ");
        assert_eq!(echo("...\n,").0, "... \n, ");
        assert!(echo("... ,\n“ ”\n—").1.is_empty());
    }

    #[test]
    fn marks_keep_their_place_and_the_whitespace_around_them() {
        assert_eq!(echo("...so?").0, "...so? ");
        assert_eq!(echo("«a»").0, "«a» ");
        assert_eq!(
            echo("one ,  two !!  ?! three").0,
            "one ,  two !!  ?! three "
        );
        assert_eq!(echo("end.\t").0, "end.\t ");
        assert_eq!(echo("  as is  ").1, ["  as is  "]);
        assert_eq!(echo("  outer kept, then").1, ["  outer kept", "then"]);
    }

    #[test]
    fn commas_and_dots_inside_numbers_are_spoken() {
        assert_eq!(echo("1,234.5, 6").1, ["1,234.5", "6"]);
        assert_eq!(echo("1..2 3.,4").1, ["1", "2 3", "4"]);
        assert_eq!(echo("5.\n5").1, ["5", "5"]);
    }

    #[test]
    fn line_breaks_survive_but_blank_lines_do_not() {
        let (out, calls) = echo("\r\n one\r\n\n \t\r\ntwo.\n");
        assert_eq!(out, "one \ntwo. ");
        assert_eq!(calls, [" one", "two"]);
        // A line keeps its place even when the engine has nothing to say for it.
        assert_eq!(scripted("a\nb", &["", "x"]), "\nx ");
    }

    #[test]
    fn context_is_asked_for_last_and_only_across_quotes_and_brackets() {
        let calls = echo("a \"b\" c, (d) [e]\n{f} g: h\",i").1;
        let alone = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        assert_eq!(calls[..9], alone);
        assert_eq!(calls[9..], ["a b c", "d e", "f g"]);
    }

    #[test]
    fn context_words_keep_their_own_spacing_but_not_at_the_edges() {
        let replies = ["a b", "c", "(en) x (fr) y (de) z (en)"];
        assert_eq!(scripted("a b \"c\"", &replies), "x  y \"z\" ");
    }

    #[test]
    fn context_is_ignored_when_a_stretch_is_silent() {
        assert_eq!(scripted("a (b) c", &["1", "", "3", "8 9"]), "1 () 3 ");
    }

    #[test]
    fn language_flags_are_removed_one_by_one() {
        assert_eq!(scripted("x", &["(fr)a_b(en) () c (d"]), "ab () c (d ");
    }

    #[test]
    fn first_engine_error_ends_the_work() {
        for failing in 1..=3 {
            let mut calls = 0;
            let result = phonemize_with("a \"b\"", |piece| {
                calls += 1;
                if calls == failing {
                    return Err(KokoroError::InvalidInputText);
                }
                Ok(piece.to_owned())
            });
            assert!(matches!(result, Err(KokoroError::InvalidInputText)));
            assert_eq!(calls, failing);
        }
    }

    /// With an engine that echoes, nothing but whitespace and `_` may change, so every
    /// mark and every word is still there and in order.
    fn assert_echo_keeps_everything(text: &str) {
        let visible =
            |s: &str| -> String { s.chars().filter(|&c| !is_space(c) && c != '_').collect() };
        let (out, calls) = echo(text);
        assert_eq!(visible(&out), visible(text), "input {text:?}");
        for call in calls {
            assert!(!call.chars().all(is_space), "blank call for {text:?}");
            let has_mark = call.chars().any(|c| is_mark(c) && !",.".contains(c));
            assert!(!has_mark, "sent {call:?} for {text:?}");
        }
    }

    #[test]
    fn any_text_keeps_its_marks_in_order() {
        // Every Unicode character once, between a digit and a mark.
        let all: Vec<char> = ('\0'..=char::MAX).collect();
        for some in all.chunks(64) {
            let text: String = some.iter().flat_map(|&c| ['1', c, ',']).collect();
            assert_echo_keeps_everything(&text);
        }

        // Random mixes of the characters that matter, with a few others.
        let common: Vec<char> = "ab é日1٣ \t\r\n\u{1f}\u{a0}_-'‘’„‹›\"«»“”()[]{}(),.,.;:!?¡¿—…"
            .chars()
            .collect();
        let mut state = 0x9e37_79b9_u32;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as usize % below
        };
        for _ in 0..10_000 {
            let text: String = (0..random(24))
                .map(|_| match random(8) {
                    0 => all[random(all.len())],
                    _ => common[random(common.len())],
                })
                .collect();
            assert_echo_keeps_everything(&text);
        }
    }
}
