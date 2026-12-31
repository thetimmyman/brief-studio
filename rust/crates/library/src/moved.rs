//! Finds films and files that were moved to another folder since the library recorded them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use packet::Limits;
use sha2::{Digest, Sha256};

use crate::config::hex_encode;
use crate::db::{self, Database, RecordedFile, RecordedKind};
use crate::error::LibraryError;
use crate::media::{FileProblem, identify, open_recorded, project_hash};

/// Finds the recorded files that no longer open and saves where they are now. A file
/// counts only if its content is the recorded one.
pub fn find_moved_cli(
    db: &Database,
    folders: &[PathBuf],
    dry_run: bool,
    out: &mut impl Write,
) -> Result<(), LibraryError> {
    let folders = open_folders(folders)?;
    let lost: Vec<(RecordedFile, FileProblem)> = db
        .run_sync(|conn| db::list_recorded_files(conn))?
        .into_iter()
        .filter_map(|file| {
            let problem = open_recorded(&file.path, &file.fingerprint).err()?;
            Some((file, problem))
        })
        .collect();
    if lost.is_empty() {
        writeln!(out, "Every film and file is in its place.")?;
        return Ok(());
    }

    let mut search = Search::new(folders, &lost);
    let mut found = Vec::new();
    let mut film = "";
    for (file, problem) in &lost {
        if film != file.film_id {
            film = &file.film_id;
            writeln!(out, "{}", file.film)?;
        }
        let name = match file.kind {
            RecordedKind::Cut => format!("Cut \"{}\"", file.label),
            RecordedKind::File => format!("File \"{}\"", file.label),
            RecordedKind::Production => format!("Production ZIP of {}", file.label),
        };
        let place = search.find(file);
        match &place {
            Some((path, _)) if *path == file.path => writeln!(out, "  {name}: still at {path}")?,
            Some((path, _)) => writeln!(out, "  {name}: found at {path}")?,
            None if *problem == FileProblem::Changed => writeln!(
                out,
                "  {name}: not found. The file at {} has other content now",
                file.path
            )?,
            None => writeln!(out, "  {name}: not found. It was at {}", file.path)?,
        }
        found.extend(place.map(|place| (file, place)));
    }

    writeln!(out, "\n{}", summary(&lost, &found))?;
    if let Some(first) = search.unreadable.first() {
        let count = search.unreadable.len();
        writeln!(
            out,
            "{count} {} could not be read, for example {}",
            plural(count, "file or folder", "files or folders"),
            first.display()
        )?;
    }
    if found.is_empty() {
        writeln!(out, "Nothing was changed.")?;
    } else if dry_run {
        writeln!(
            out,
            "This was a trial. Run the command without --dry-run to save this."
        )?;
        return Ok(());
    } else {
        db.run_sync(|conn| db::save_new_places(conn, &found))?;
        writeln!(out, "Saved. Reload the library page if it is open.")?;
    }
    if found.len() < lost.len() {
        writeln!(
            out,
            "For the rest, run this again with the folder they are in now."
        )?;
    }
    Ok(())
}

fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

/// "Found 12 of 14 cuts and 1 of 2 files."
fn summary(
    lost: &[(RecordedFile, FileProblem)],
    found: &[(&RecordedFile, (String, String))],
) -> String {
    let kinds = [
        (RecordedKind::Cut, "cut", "cuts"),
        (RecordedKind::File, "file", "files"),
        (
            RecordedKind::Production,
            "production ZIP",
            "production ZIPs",
        ),
    ];
    let mut parts = Vec::new();
    for (kind, one, many) in kinds {
        let total = lost.iter().filter(|(file, _)| file.kind == kind).count();
        let done = found.iter().filter(|(file, _)| file.kind == kind).count();
        if total > 0 {
            parts.push(format!("{done} of {total} {}", plural(total, one, many)));
        }
    }
    let last = parts.pop().unwrap_or_default();
    if parts.is_empty() {
        format!("Found {last}.")
    } else {
        format!("Found {} and {last}.", parts.join(", "))
    }
}

/// The real places of the given folders. A wrong name stops the search before it starts.
fn open_folders(folders: &[PathBuf]) -> Result<Vec<PathBuf>, LibraryError> {
    folders
        .iter()
        .map(|folder| {
            let place = fs::canonicalize(folder).map_err(LibraryError::file(folder))?;
            if !place.is_dir() {
                return Err(LibraryError::NotAFolder(folder.clone()));
            }
            fs::read_dir(&place).map_err(LibraryError::file(folder))?;
            Ok(place)
        })
        .collect()
}

/// The files of the given folders that have the size of a lost one.
struct Search {
    by_size: HashMap<u64, Vec<PathBuf>>,
    /// Path, fingerprint and digest of each file that was read.
    read: HashMap<PathBuf, Option<(String, String, String)>>,
    unreadable: Vec<PathBuf>,
}

impl Search {
    fn new(folders: Vec<PathBuf>, lost: &[(RecordedFile, FileProblem)]) -> Self {
        let mut search = Self {
            by_size: lost
                .iter()
                .filter_map(|(file, _)| Some((recorded_size(file)?, Vec::new())))
                .collect(),
            read: HashMap::new(),
            unreadable: Vec::new(),
        };
        let mut seen = HashSet::new();
        for folder in folders {
            let mut open = VecDeque::from([folder]);
            while let Some(folder) = open.pop_front() {
                if seen.insert(folder.clone()) {
                    search.look_in(folder, &mut open);
                }
            }
        }
        search
    }

    /// Notes the files of one folder and adds its folders to `open`. Links are left out,
    /// so the search stays inside the folders that were given.
    fn look_in(&mut self, folder: PathBuf, open: &mut VecDeque<PathBuf>) {
        let entries = fs::read_dir(&folder).and_then(Iterator::collect);
        let Ok(mut entries): io::Result<Vec<fs::DirEntry>> = entries else {
            self.unreadable.push(folder);
            return;
        };
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            // This describes a link itself, not its target.
            let Ok(meta) = entry.metadata() else {
                self.unreadable.push(entry.path());
                continue;
            };
            if meta.is_dir() {
                open.push_back(entry.path());
            } else if meta.is_file()
                && let Some(files) = self.by_size.get_mut(&meta.len())
            {
                files.push(entry.path());
            }
        }
    }

    /// The path and fingerprint of a file with the recorded content. The old place comes
    /// first, then files with the old name, then the folders as they were given.
    fn find(&mut self, file: &RecordedFile) -> Option<(String, String)> {
        let old = PathBuf::from(&file.path);
        let size = recorded_size(file)?;
        let mut places = self.by_size.get(&size)?.clone();
        places.sort_by_key(|place| place.file_name() != old.file_name());
        if fs::symlink_metadata(&old).is_ok_and(|meta| meta.is_file() && meta.len() == size) {
            places.insert(0, old.clone());
        }
        places.into_iter().find_map(|place| {
            // The library offers a file by its ending.
            if file.kind == RecordedKind::File && ending(&place) != ending(&old) {
                return None;
            }
            let (path, fingerprint, digest) = self.identify(&place)?;
            let same = match file.kind {
                RecordedKind::Cut | RecordedKind::File => digest == file.digest,
                RecordedKind::Production => is_production(&place, file),
            };
            same.then_some((path, fingerprint))
        })
    }

    fn identify(&mut self, place: &Path) -> Option<(String, String, String)> {
        if let Some(known) = self.read.get(place) {
            return known.clone();
        }
        let known = identify(place)
            .ok()
            .and_then(|(path, fingerprint, digest)| {
                Some((path.to_str()?.to_owned(), fingerprint, digest))
            });
        if known.is_none() {
            self.unreadable.push(place.to_path_buf());
        }
        self.read.insert(place.to_path_buf(), known.clone());
        known
    }
}

/// The third part of a fingerprint.
fn recorded_size(file: &RecordedFile) -> Option<u64> {
    file.fingerprint.split(':').nth(2)?.parse().ok()
}

fn ending(path: &Path) -> (String, bool) {
    let name = path.to_string_lossy().to_lowercase();
    let suffix = Path::new(&name).extension().unwrap_or_default();
    (
        suffix.to_string_lossy().into_owned(),
        name.ends_with(".brief.json"),
    )
}

/// The library keeps no checksum of a production ZIP, but knows its project and its movie.
fn is_production(place: &Path, file: &RecordedFile) -> bool {
    let read = || -> Result<bool, LibraryError> {
        let mut packet = packet::read(File::open(place)?, Limits::LIBRARY)?;
        if project_hash(&packet.project_json)? != file.digest {
            return Ok(false);
        }
        let mut movie = Sha256::new();
        packet.extract_file("preview.mp4", &mut movie)?;
        Ok(hex_encode(&movie.finalize()) == file.movie_digest)
    };
    read().unwrap_or(false)
}
