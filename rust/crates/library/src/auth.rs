use std::collections::HashSet;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::{
    ACTIVATION_TIMEOUT_SECONDS, Config, hex_encode, percent_encode, random_alnum, random_urlsafe,
    sha256_hex,
};
use crate::db::User;

const TOKEN_EPOCH_UNIX: i64 = 978_307_200; // 2001-01-01T00:00:00Z
const TOKEN_KEY_SALT: &str = "django.contrib.auth.tokens.PasswordResetTokenGenerator";
const MAX_VERIFY_ROUNDS: u32 = 10_000_000;

// Compact list of the most frequent passwords and base roots, checked exact,
// after stripping edge digits/symbols, and after leetspeak folding.
const COMMON_ROOTS: &str = "\
access admin administrator alejandro alexander amanda america andrew angel angels anthony \
anything apple april arsenal ashley august austin autumn babygirl banana baseball basketball \
batman beautiful brandon brief briefstudio buster butterfly carlos champion changeme charles \
charlie cheese chelsea chicken chocolate chris christian christopher coffee computer cookie \
cowboys cricket crystal dangerous daniel darkness david december default diamond dolphin \
donald dragon eagle elephant elizabeth eminem everyone example facebook falcon family \
february ferrari flower football forever freedom friday friends gabriel george ginger google \
guest guitar hannah happiness harley hello hockey hunter iloveyou important internet jackson \
james january jasmine jennifer jessica jesus jordan joseph joshua justin kevin killer lakers \
letmein liverpool login london love lovely loving madison maggie manchester march martin \
master matrix matthew melissa member mercedes metallica michael michelle midnight monday \
monkey monster morgan mountain mustang naruto nathan nicole nirvana nothing november october \
oliver orange owner panther paris pass passwd password patrick peanut pepper phoenix pokemon \
prince princess private purple qazwsx qwerty qwertyuiop rachel rainbow ranger rebecca \
remember richard robert rockstar root samantha samurai saturday scooter secret september \
shadow silver simple slipknot soccer someone sophie spartan spiderman spring starwars \
steelers stephanie studio summer sunday sunshine super superman support sweetie system \
taylor temp tennis test testing thomas thunder thursday tigers tigger trustno trustno1 \
tuesday turtle united user username victoria viking warrior wednesday welcome whatever \
william windows winner winter wizard wonderful yankees yellow zxcvbn zxcvbnm";

const KEYBOARD_SEQUENCES: &[&str] = &[
    "01234567890",
    "abcdefghijklmnopqrstuvwxyz",
    "1234567890-=",
    "qwertyuiop[]",
    "asdfghjkl;'",
    "zxcvbnm,./",
    "1qaz2wsx3edc4rfv5tgb6yhn7ujm8ik,9ol.0p;/",
    "qazwsxedcrfvtgbyhnujmikolp",
];

pub fn hash_password(password: &str, rounds: u32) -> String {
    let salt = random_alnum(22);
    hash_password_with_salt(password, &salt, rounds)
}

pub fn hash_password_with_salt(password: &str, salt: &str, rounds: u32) -> String {
    let mut dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), rounds, &mut dk);
    format!("pbkdf2_sha256${rounds}${salt}${}", STANDARD.encode(dk))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let mut parts = encoded.split('$');
    let (Some("pbkdf2_sha256"), Some(rounds_str), Some(salt), Some(expected_b64), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let Ok(rounds) = rounds_str.parse::<u32>() else {
        return false;
    };
    if rounds == 0 || rounds > MAX_VERIFY_ROUNDS || salt.is_empty() || !salt.is_ascii() {
        return false;
    }
    let Ok(expected) = STANDARD.decode(expected_b64) else {
        return false;
    };
    if expected.len() != 32 {
        return false;
    }
    let mut actual = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), rounds, &mut actual);
    bool::from(actual.ct_eq(&expected))
}

pub fn dummy_password_work(password: &str, rounds: u32) {
    let mut dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(
        password.as_bytes(),
        b"dummysalt0000000000000",
        rounds,
        &mut dk,
    );
}

pub fn make_unusable_password() -> String {
    format!("!{}", random_alnum(40))
}

pub fn password_auth_hash(encoded_password: &str) -> String {
    sha256_hex(encoded_password.as_bytes())
}

pub fn validate_password(password: &str, user: &User) -> Vec<&'static str> {
    let mut errors = Vec::new();
    let len = password.chars().count();
    if len < 8 {
        errors.push("This password is too short. It must contain at least 8 characters.");
    }
    if is_similar_to_user(password, user) {
        errors.push("The password is too similar to the username.");
    }
    let is_numeric = !password.is_empty() && password.chars().all(char::is_numeric);
    if is_numeric {
        errors.push("This password is entirely numeric.");
    }
    if len >= 8 && !is_numeric && is_common_or_weak(password, len) {
        errors.push(
            "This password is too common or predictable. Use at least 12 characters with mixed types, or 8+ characters combining three of uppercase, lowercase, numbers and symbols.",
        );
    }
    errors
}

fn is_common_or_weak(password: &str, len: usize) -> bool {
    let lower = password.trim().to_lowercase();
    let trimmed = lower.trim_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, '!' | '?' | '.' | '_' | '-' | '#' | '*')
    });
    if matches_common_root(&lower) || matches_common_root(trimmed) {
        return true;
    }
    for candidate in [lower.as_str(), trimmed] {
        for one in ['i', 'l'] {
            if matches_common_root(&fold_leetspeak(candidate, one)) {
                return true;
            }
        }
    }

    let chars: Vec<char> = lower.chars().collect();
    let unique: HashSet<char> = chars.iter().copied().collect();
    if unique.len() < 5 || is_periodic(&chars) || is_keyboard_walk(&chars) {
        return true;
    }

    // NIST SP 800-63B inspired length + character-class rule covering the space of
    // Django's 20,000 common passwords without shipping a 20k dictionary.
    let classes = usize::from(password.chars().any(char::is_lowercase))
        + usize::from(password.chars().any(char::is_uppercase))
        + usize::from(password.chars().any(char::is_numeric))
        + usize::from(password.chars().any(|c| !c.is_alphanumeric()));
    if len < 12 {
        classes < 3
    } else if len < 16 {
        classes < 2
    } else {
        false
    }
}

fn matches_common_root(lower: &str) -> bool {
    let stripped = lower.trim_matches(|c: char| !c.is_alphabetic());
    COMMON_ROOTS
        .split_ascii_whitespace()
        .any(|w| w == lower || (!stripped.is_empty() && w == stripped))
}

fn fold_leetspeak(lower: &str, one: char) -> String {
    lower
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' | '!' => one,
            '3' => 'e',
            '4' | '@' => 'a',
            '5' | '$' => 's',
            '7' => 't',
            '8' => 'b',
            other => other,
        })
        .collect()
}

fn is_periodic(chars: &[char]) -> bool {
    (1..=4.min(chars.len() / 2)).any(|p| {
        chars
            .iter()
            .enumerate()
            .all(|(i, c)| chars.get(i % p) == Some(c))
    })
}

fn is_keyboard_walk(chars: &[char]) -> bool {
    if chars.len() < 4 {
        return false;
    }
    let sequential = chars
        .windows(2)
        .filter(|w| match w {
            [a, b] => a == b || adjacent_on_keyboard(*a, *b),
            _ => false,
        })
        .count();
    sequential * 100 >= (chars.len() - 1) * 65
}

fn adjacent_on_keyboard(a: char, b: char) -> bool {
    if !a.is_ascii() || !b.is_ascii() {
        return false;
    }
    let (ab, ba) = ([a as u8, b as u8], [b as u8, a as u8]);
    KEYBOARD_SEQUENCES
        .iter()
        .any(|seq| seq.as_bytes().windows(2).any(|w| w == ab || w == ba))
}

fn is_similar_to_user(password: &str, user: &User) -> bool {
    let pw = password.to_lowercase();
    if pw.is_empty() {
        return false;
    }
    for attr in [
        &user.username,
        &user.first_name,
        &user.last_name,
        &user.email,
    ] {
        let lower = attr.to_lowercase();
        if lower.is_empty() {
            continue;
        }
        let mut parts: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .collect();
        parts.push(lower.as_str());
        if parts
            .into_iter()
            .any(|p| sequence_similarity(&pw, p) >= 0.7)
        {
            return true;
        }
    }
    false
}

/// Ratcliff/Obershelp similarity matching Python's `difflib.SequenceMatcher.ratio()`.
fn sequence_similarity(a: &str, b: &str) -> f64 {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let total = ac.len() + bc.len();
    if total == 0 {
        return 1.0;
    }
    let mut stack = vec![(0usize, ac.len(), 0usize, bc.len())];
    let mut matched = 0usize;
    while let Some((alo, ahi, blo, bhi)) = stack.pop() {
        let (mut best_i, mut best_j, mut best_size) = (alo, blo, 0usize);
        let a_slice = ac.get(alo..ahi).unwrap_or(&[]);
        let b_slice = bc.get(blo..bhi).unwrap_or(&[]);
        let (mut prev, mut curr) = (
            vec![0usize; b_slice.len() + 1],
            vec![0usize; b_slice.len() + 1],
        );
        for (i, &ch_a) in a_slice.iter().enumerate() {
            curr.fill(0);
            for (j, &ch_b) in b_slice.iter().enumerate() {
                if ch_a == ch_b {
                    let len = prev.get(j).copied().unwrap_or(0) + 1;
                    if let Some(slot) = curr.get_mut(j + 1) {
                        *slot = len;
                    }
                    if len > best_size {
                        best_size = len;
                        best_i = alo + i + 1 - len;
                        best_j = blo + j + 1 - len;
                    }
                }
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        if best_size > 0 {
            matched += best_size;
            if alo < best_i && blo < best_j {
                stack.push((alo, best_i, blo, best_j));
            }
            if best_i + best_size < ahi && best_j + best_size < bhi {
                stack.push((best_i + best_size, ahi, best_j + best_size, bhi));
            }
        }
    }
    (2.0 * matched as f64) / (total as f64)
}

pub fn make_activation_token(signing_key: &str, user: &User, now: DateTime<Utc>) -> String {
    let ts = (now.timestamp() - TOKEN_EPOCH_UNIX).max(0) as u64;
    format!("{}-{}", to_base36(ts), token_hash(signing_key, user, ts))
}

pub fn check_activation_token(
    signing_key: &str,
    user: &User,
    token: &str,
    now: DateTime<Utc>,
) -> bool {
    let Some((ts_b36, _)) = token.split_once('-') else {
        return false;
    };
    if ts_b36.is_empty()
        || ts_b36.len() > 13
        || !ts_b36
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    {
        return false;
    }
    let Ok(ts) = u64::from_str_radix(ts_b36, 36) else {
        return false;
    };
    if to_base36(ts) != ts_b36 {
        return false;
    }
    let expected = format!("{ts_b36}-{}", token_hash(signing_key, user, ts));
    if !bool::from(expected.as_bytes().ct_eq(token.as_bytes())) {
        return false;
    }
    let now_ts = now.timestamp() - TOKEN_EPOCH_UNIX;
    if now_ts < 0 {
        return false;
    }
    i64::try_from(ts)
        .is_ok_and(|ts_i64| (0..=ACTIVATION_TIMEOUT_SECONDS).contains(&(now_ts - ts_i64)))
}

fn token_hash(signing_key: &str, user: &User, timestamp: u64) -> String {
    let login_ts = user
        .last_login
        .map_or_else(String::new, |dt| dt.format("%Y-%m-%d %H:%M:%S").to_string());
    let value = format!(
        "{}{}{}{}{}",
        user.id, user.password, login_ts, timestamp, user.email
    );
    let mut key_hasher = Sha256::new();
    key_hasher.update(TOKEN_KEY_SALT.as_bytes());
    key_hasher.update(signing_key.as_bytes());
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&key_hasher.finalize()) else {
        return String::new();
    };
    mac.update(value.as_bytes());
    hex_encode(&mac.finalize().into_bytes())
        .chars()
        .step_by(2)
        .collect()
}

fn to_base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        if let Some(&ch) = DIGITS.get((value % 36) as usize) {
            out.push(ch as char);
        }
        value /= 36;
    }
    out.into_iter().rev().collect()
}

pub fn setup_file_path(data_dir: &std::path::Path, user: &User) -> std::path::PathBuf {
    if user.is_staff {
        data_dir.join("Set up Brief Studio.html")
    } else {
        let safe: String = user
            .username
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        data_dir.join(format!("Set up Brief Studio - {safe}.html"))
    }
}

pub fn activation_page(
    signing_key: &str,
    user: &User,
    base_url: &str,
    now: DateTime<Utc>,
) -> Vec<u8> {
    let secret = make_activation_token(signing_key, user, now);
    let prefix = base_url.strip_suffix('/').unwrap_or(base_url);
    let target = html_escape(&format!("{prefix}/activate/{}/#{secret}", user.id));
    format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Open Brief Studio</title>\
         <meta name=\"referrer\" content=\"no-referrer\"><meta http-equiv=\"refresh\" content=\"0;url={target}\">\
         <a href=\"{target}\">Choose a password for Brief Studio</a></html>"
    )
    .into_bytes()
}

pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn generate_session_token() -> (String, String) {
    let raw = random_urlsafe(32);
    let hash = sha256_hex(raw.as_bytes());
    (raw, hash)
}

/// Session cookie ends when the browser closes (matches Django `SESSION_EXPIRE_AT_BROWSER_CLOSE`).
/// The 12-hour lifetime is enforced server-side via `django_session.expire_date`.
pub fn session_set_cookie_header(config: &Config, raw_token: &str) -> String {
    format!(
        "{}={raw_token}; HttpOnly; SameSite=Strict; Path=/",
        config.session_cookie_name()
    )
}

pub fn clear_session_cookie_header(config: &Config) -> String {
    format!(
        "{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
        config.session_cookie_name()
    )
}

pub fn valid_username(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 40
        && first.is_ascii_alphanumeric()
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn safe_next_url(raw: &str) -> &str {
    if raw.starts_with('/')
        && !raw.starts_with("//")
        && raw
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'\\')
    {
        raw
    } else {
        "/"
    }
}

pub fn encode_next_param(path_and_query: &str) -> String {
    percent_encode(path_and_query, true)
}
