use std::io::{Cursor, Read};

use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use zip::ZipArchive;

use crate::{PacketError, Project, normalized, read_central_directory_names};

pub(crate) const MAX_DECK_XML_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn check_deck(
    pptx_bytes: &[u8],
    project: &Project,
    max_xml_bytes: u64,
    too_large: fn() -> PacketError,
) -> Result<(), PacketError> {
    let mut deck = ZipArchive::new(Cursor::new(pptx_bytes)).map_err(|_| PacketError::BadDeck)?;
    let names =
        read_central_directory_names(&mut Cursor::new(pptx_bytes), deck.central_directory_start())
            .map_err(|_| PacketError::BadDeck)?;
    if names.iter().filter(|n| is_slide_xml(n)).count() != project.scenes.len() {
        return Err(PacketError::SlideCount);
    }

    let mut remaining = max_xml_bytes;
    for (idx, scene) in project.scenes.iter().enumerate() {
        let num = idx + 1;
        let slide_xml = read_xml(
            &mut deck,
            &format!("ppt/slides/slide{num}.xml"),
            &mut remaining,
            too_large,
            PacketError::SlideTitle(num),
        )?;
        let (titles, has_chart) =
            parse_slide(&slide_xml).map_err(|_| PacketError::SlideTitle(num))?;
        if titles.len() != 1
            || titles
                .first()
                .is_none_or(|t| normalized(t) != normalized(&scene.title))
        {
            return Err(PacketError::SlideTitle(num));
        }

        let notes_xml = read_xml(
            &mut deck,
            &format!("ppt/notesSlides/notesSlide{num}.xml"),
            &mut remaining,
            too_large,
            PacketError::SlideNotes(num),
        )?;
        let cues = parse_notes(&notes_xml).map_err(|_| PacketError::SlideNotes(num))?;
        let expected: Vec<String> = [scene.say.as_str(), scene.source.as_str()]
            .into_iter()
            .flat_map(str::lines)
            .filter(|line| !line.trim().is_empty())
            .map(normalized)
            .collect();
        if cues != expected {
            return Err(PacketError::SlideNotes(num));
        }

        if scene.layout == "chart" && !has_chart {
            return Err(PacketError::SlideChart(num));
        }
    }
    Ok(())
}

fn read_xml(
    deck: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    remaining: &mut u64,
    too_large: fn() -> PacketError,
    missing_err: PacketError,
) -> Result<Vec<u8>, PacketError> {
    let mut entry = deck.by_name(name).map_err(|_| missing_err)?;
    let mut buf = Vec::new();
    let n = entry
        .by_ref()
        .take(remaining.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| PacketError::BadDeck)? as u64;
    if n > *remaining {
        return Err(too_large());
    }
    *remaining -= n;
    Ok(buf)
}

fn is_slide_xml(name: &str) -> bool {
    name.strip_prefix("ppt/slides/slide")
        .and_then(|s| s.strip_suffix(".xml"))
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

struct Scope {
    depth: usize,
    flag: Option<bool>,
    text: String,
}

fn parse_slide(xml: &[u8]) -> Result<(Vec<String>, bool), ()> {
    let mut reader = Reader::from_reader(xml);
    let (mut buf, mut depth, mut node) = (Vec::new(), 0usize, String::new());
    let (mut scopes, mut titles, mut has_chart) = (Vec::<Scope>::new(), Vec::new(), false);

    loop {
        match reader.read_event_into(&mut buf).map_err(|_| ())? {
            Event::Start(e) => {
                flush(&mut node, &mut scopes);
                depth += 1;
                match e.name().local_name().as_ref() {
                    b"sp" => scopes.push(Scope {
                        depth,
                        flag: None,
                        text: String::new(),
                    }),
                    b"cNvPr" => check_title_attr(&e, &reader, &mut scopes)?,
                    b"chart" => has_chart = true,
                    _ => {}
                }
            }
            Event::Empty(e) => {
                flush(&mut node, &mut scopes);
                match e.name().local_name().as_ref() {
                    b"cNvPr" => check_title_attr(&e, &reader, &mut scopes)?,
                    b"chart" => has_chart = true,
                    _ => {}
                }
            }
            Event::End(_) => {
                flush(&mut node, &mut scopes);
                if scopes.last().is_some_and(|s| s.depth == depth)
                    && let Some(scope) = scopes.pop()
                    && scope.flag == Some(true)
                {
                    titles.push(scope.text);
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(e) if !scopes.is_empty() => node.push_str(&e.decode().map_err(|_| ())?),
            Event::CData(e) if !scopes.is_empty() => node.push_str(&e.decode().map_err(|_| ())?),
            Event::GeneralRef(e) if !scopes.is_empty() => push_ref(&e, &mut node)?,
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok((titles, has_chart))
}

fn parse_notes(xml: &[u8]) -> Result<Vec<String>, ()> {
    let mut reader = Reader::from_reader(xml);
    let (mut buf, mut depth, mut node) = (Vec::new(), 0usize, String::new());
    let (mut scopes, mut cues) = (Vec::<Scope>::new(), Vec::new());

    loop {
        match reader.read_event_into(&mut buf).map_err(|_| ())? {
            Event::Start(e) => {
                flush(&mut node, &mut scopes);
                depth += 1;
                match e.name().local_name().as_ref() {
                    b"p" => scopes.push(Scope {
                        depth,
                        flag: Some(false),
                        text: String::new(),
                    }),
                    b"buChar" => scopes.iter_mut().for_each(|s| s.flag = Some(true)),
                    _ => {}
                }
            }
            Event::Empty(e) => {
                flush(&mut node, &mut scopes);
                if e.name().local_name().as_ref() == b"buChar" {
                    scopes.iter_mut().for_each(|s| s.flag = Some(true));
                }
            }
            Event::End(_) => {
                flush(&mut node, &mut scopes);
                if scopes.last().is_some_and(|s| s.depth == depth)
                    && let Some(scope) = scopes.pop()
                    && scope.flag == Some(true)
                {
                    cues.push(normalized(&scope.text));
                }
                depth = depth.saturating_sub(1);
            }
            Event::Text(e) if !scopes.is_empty() => node.push_str(&e.decode().map_err(|_| ())?),
            Event::CData(e) if !scopes.is_empty() => node.push_str(&e.decode().map_err(|_| ())?),
            Event::GeneralRef(e) if !scopes.is_empty() => push_ref(&e, &mut node)?,
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(cues)
}

fn check_title_attr(
    e: &BytesStart<'_>,
    reader: &Reader<&[u8]>,
    scopes: &mut [Scope],
) -> Result<(), ()> {
    if !scopes.iter().any(|s| s.flag.is_none()) {
        return Ok(());
    }
    let mut is_title = false;
    for attr in e.attributes() {
        let attr = attr.map_err(|_| ())?;
        if attr.key.as_ref() == b"name" {
            let val = attr
                .decode_and_unescape_value(reader.decoder())
                .map_err(|_| ())?;
            is_title = val.as_ref() == "Title";
            break;
        }
    }
    for scope in scopes {
        if scope.flag.is_none() {
            scope.flag = Some(is_title);
        }
    }
    Ok(())
}

fn push_ref(e: &BytesRef<'_>, out: &mut String) -> Result<(), ()> {
    if let Some(ch) = e.resolve_char_ref().map_err(|_| ())? {
        out.push(ch);
        return Ok(());
    }
    let decoded = e.decode().map_err(|_| ())?;
    out.push_str(resolve_predefined_entity(&decoded).ok_or(())?);
    Ok(())
}

// ElementTree's `" ".join(elem.itertext())` separates distinct XML text nodes with a space.
fn flush(node: &mut String, scopes: &mut [Scope]) {
    if node.is_empty() {
        return;
    }
    for scope in scopes {
        if !scope.text.is_empty() {
            scope.text.push(' ');
        }
        scope.text.push_str(node);
    }
    node.clear();
}
