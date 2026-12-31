use std::sync::LazyLock;

use regex::Regex;

static RANGE_LEFT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"([$€£]\d[\d,.]*)[-–]").ok());

static RANGE_RIGHT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[$€£]\d").ok());

static MONEY_CORE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?P<sign>[-−]?)(?P<unit>[$€£])[ \t]*(?P<amount>(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)(?P<scale>[ \t]*(?:thousand|million|billion|[kmb]))?",
    )
    .ok()
});

static BEFORE_FORBIDDEN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\w$€£]$").ok());

static AFTER_FORBIDDEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(?:\w|[.,]\d)").ok());

/// Pronounce standard English money amounts for speech synthesis. Leave other conventions intact.
pub fn speech_line(text: &str) -> String {
    let ranged = expand_ranges(text);
    expand_money_all(&ranged)
}

fn expand_ranges(text: &str) -> String {
    let (Some(left_re), Some(right_re)) = (RANGE_LEFT.as_ref(), RANGE_RIGHT.as_ref()) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    let mut emitted = 0usize;
    for caps in left_re.captures_iter(text) {
        let Some(full) = caps.get(0) else { continue };
        let Some(left) = caps.get(1) else { continue };
        let Some(rest) = text.get(full.end()..) else {
            continue;
        };
        if right_re.is_match(rest) {
            if let Some(prefix) = text.get(emitted..full.start()) {
                out.push_str(prefix);
            }
            out.push_str(left.as_str());
            out.push_str(" to ");
            emitted = full.end();
        }
    }
    if let Some(tail) = text.get(emitted..) {
        out.push_str(tail);
    }
    out
}

fn expand_money_all(text: &str) -> String {
    let (Some(money_re), Some(before_re), Some(after_re)) = (
        MONEY_CORE.as_ref(),
        BEFORE_FORBIDDEN.as_ref(),
        AFTER_FORBIDDEN.as_ref(),
    ) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    let mut emitted = 0usize;
    let mut search = 0usize;

    while let Some(caps) = money_re.captures_at(text, search) {
        let Some(full) = caps.get(0) else { break };
        let Some(unit_m) = caps.name("unit") else {
            break;
        };
        let Some(amount_m) = caps.name("amount") else {
            break;
        };
        let sign = caps.name("sign").map_or("", |m| m.as_str());

        let before = text.get(..full.start()).unwrap_or("");
        if before_re.is_match(before) {
            // If a leading sign failed lookbehind (e.g. "A-$85"), retry at the currency symbol.
            search = if !sign.is_empty() {
                unit_m.start()
            } else {
                unit_m.end()
            };
            continue;
        }

        // Emulate Python regex backtracking for optional scale against the negative lookahead.
        let chosen = match caps.name("scale") {
            Some(scale_m) if !after_re.is_match(text.get(scale_m.end()..).unwrap_or("")) => {
                Some((scale_m.end(), Some(scale_m.as_str())))
            }
            _ if !after_re.is_match(text.get(amount_m.end()..).unwrap_or("")) => {
                Some((amount_m.end(), None))
            }
            _ => None,
        };

        let Some((end_pos, scale)) = chosen else {
            search = amount_m.end();
            continue;
        };

        if let Some(prefix) = text.get(emitted..full.start()) {
            out.push_str(prefix);
        }
        let raw_match = text.get(full.start()..end_pos).unwrap_or("");
        out.push_str(&expand_match(
            raw_match,
            !sign.is_empty(),
            unit_m.as_str(),
            amount_m.as_str(),
            scale,
        ));
        emitted = end_pos;
        search = end_pos;
    }

    if let Some(tail) = text.get(emitted..) {
        out.push_str(tail);
    }
    out
}

fn expand_match(
    original: &str,
    negative: bool,
    unit: &str,
    amount: &str,
    scale: Option<&str>,
) -> String {
    let (one, many, minor, minors) = match unit {
        "$" => ("dollar", "dollars", "cent", "cents"),
        "€" => ("euro", "euros", "cent", "cents"),
        "£" => ("pound", "pounds", "penny", "pence"),
        _ => return original.to_owned(),
    };
    let sign = if negative { "minus " } else { "" };

    if let Some(raw_scale) = scale {
        let lower = raw_scale.trim().to_ascii_lowercase();
        let word = match lower.as_str() {
            "k" => "thousand",
            "m" => "million",
            "b" => "billion",
            other => other,
        };
        return format!("{sign}{amount} {word} {many}");
    }

    let (whole, digits) = match amount.split_once('.') {
        Some((w, d)) => (w, d),
        None => (amount, ""),
    };
    if digits.len() > 2 || whole.len() > 24 {
        return original.to_owned();
    }

    let Ok(number) = whole.replace(',', "").parse::<u128>() else {
        return original.to_owned();
    };
    let cents: u8 = match digits.as_bytes() {
        [] => 0,
        [a] if a.is_ascii_digit() => (a - b'0') * 10,
        [a, b] if a.is_ascii_digit() && b.is_ascii_digit() => (a - b'0') * 10 + (b - b'0'),
        _ => return original.to_owned(),
    };

    let mut parts = Vec::with_capacity(2);
    if number != 0 || cents == 0 {
        let label = if number == 1 { one } else { many };
        parts.push(format!("{} {label}", format_commas(number)));
    }
    if cents != 0 {
        let label = if cents == 1 { minor } else { minors };
        parts.push(format!("{cents} {label}"));
    }
    format!("{sign}{}", parts.join(" and "))
}

fn format_commas(n: u128) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::speech_line;

    #[test]
    fn english_currency_cases_from_test_voice() {
        for (original, expected) in [
            ("About $61,000.", "About 61,000 dollars."),
            ("€1 or £2?", "1 euro or 2 pounds?"),
            (
                "$0.05, $1.01 and $45.50",
                "5 cents, 1 dollar and 1 cent and 45 dollars and 50 cents",
            ),
            ("A £1.10 charge", "A 1 pound and 10 pence charge"),
            ("$1.2 million in June", "1.2 million dollars in June"),
            ("$4k or $3.7M", "4 thousand dollars or 3.7 million dollars"),
            ("€1.20 per unit", "1 euro and 20 cents per unit"),
            ("-$85 at 6.2%", "minus 85 dollars at 6.2%"),
            ("$55.00 plus $1", "55 dollars plus 1 dollar"),
            ("USD 2.7 and CAD 3.00", "USD 2.7 and CAD 3.00"),
            ("$1,5 or €5.420,90", "$1,5 or €5.420,90"),
            ("$7.555 and C$220", "$7.555 and C$220"),
            ("£1.2m. $15.", "1.2 million pounds. 15 dollars."),
            ("$12-$15", "12 dollars to 15 dollars"),
        ] {
            assert_eq!(speech_line(original), expected, "input: {original}");
        }
    }

    #[test]
    fn english_currency_edges_and_backtracking() {
        assert_eq!(speech_line(""), "");
        assert_eq!(speech_line("$0"), "0 dollars");
        assert_eq!(speech_line("$0.00"), "0 dollars");
        assert_eq!(speech_line("$0.01"), "1 cent");
        assert_eq!(speech_line("£0.01"), "1 penny");
        assert_eq!(speech_line("−$85"), "minus 85 dollars");
        assert_eq!(speech_line("$1000"), "1,000 dollars");
        assert_eq!(speech_line("$100 miles"), "100 dollars miles");
        assert_eq!(speech_line("$100meters"), "$100meters");
        assert_eq!(
            speech_line("$10–$20-$30"),
            "10 dollars to 20 dollars to 30 dollars"
        );
        assert_eq!(speech_line("A-$85"), "A-85 dollars");
        let huge = format!("${}", "9".repeat(25));
        assert_eq!(speech_line(&huge), huge);
        let max_whole = format!("${}", "9".repeat(24));
        assert!(speech_line(&max_whole).ends_with(" dollars"));
    }
}
