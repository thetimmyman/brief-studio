use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};

use crate::config::MAX_BRAND_BYTES;
use crate::db::{self, Database};
use crate::error::LibraryError;

pub fn read_style(content: &[u8]) -> Result<Value, LibraryError> {
    if content.len() > MAX_BRAND_BYTES {
        return Err(LibraryError::InvalidStyle("Style too large"));
    }
    let data: Value =
        serde_json::from_slice(content).map_err(|_| LibraryError::InvalidStyle("Invalid JSON"))?;
    let obj = data
        .as_object()
        .ok_or(LibraryError::InvalidStyle("Expected style version 1"))?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(LibraryError::InvalidStyle("Expected style version 1"));
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| (1..=100).contains(&s.chars().count()))
        .ok_or(LibraryError::InvalidStyle("Missing style name"))?;
    let accent = obj
        .get("accent")
        .and_then(Value::as_str)
        .filter(|s| valid_hex_color(s))
        .ok_or(LibraryError::InvalidStyle("Choose a valid accent color"))?;

    let mut result = Map::new();
    result.insert("name".into(), Value::String(name.to_owned()));
    result.insert("version".into(), Value::from(1));
    result.insert("accent".into(), Value::String(accent.to_owned()));

    for key in ["logo", "background"] {
        let image = match obj.get(key) {
            None => "",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err(LibraryError::InvalidStyle("Invalid image")),
        };
        if !image.is_empty() {
            let (header, raw) = image.split_once(',').ok_or(LibraryError::InvalidStyle(
                "Use embedded JPEG or PNG images",
            ))?;
            let sig: &[u8] = match header {
                "data:image/png;base64" => b"\x89PNG\r\n\x1a\n",
                "data:image/jpeg;base64" => b"\xff\xd8\xff",
                _ => {
                    return Err(LibraryError::InvalidStyle(
                        "Use embedded JPEG or PNG images",
                    ));
                }
            };
            let decoded = STANDARD
                .decode(raw)
                .map_err(|_| LibraryError::InvalidStyle("Use embedded JPEG or PNG images"))?;
            if !decoded.starts_with(sig) {
                return Err(LibraryError::InvalidStyle(
                    "Use embedded JPEG or PNG images",
                ));
            }
        }
        result.insert(key.into(), Value::String(image.to_owned()));
    }
    Ok(Value::Object(result))
}

fn valid_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7
        && bytes.first() == Some(&b'#')
        && bytes
            .get(1..)
            .is_some_and(|rest| rest.iter().all(u8::is_ascii_hexdigit))
}

pub fn set_brand_cli(db: &Database, file: &Path, username: &str) -> Result<(), LibraryError> {
    let mut bytes = Vec::new();
    File::open(file)
        .map_err(LibraryError::file(file))?
        .take((MAX_BRAND_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let style = read_style(&bytes)?;
    db.run_sync(|conn| {
        let owner = db::get_user_by_username(conn, username)?
            .filter(|u| u.is_active)
            .ok_or(LibraryError::UserNotFound)?;
        if let Some(existing) = db::get_brand_style(conn, owner.id)? {
            if existing != style {
                return Err(LibraryError::DifferentBrandPresent);
            }
        } else {
            db::set_brand_style(conn, owner.id, &style)?;
        }
        Ok(())
    })?;
    println!("Profile style verified.");
    Ok(())
}
