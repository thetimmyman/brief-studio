use std::env;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::KokoroError;
use crate::punctuation::phonemize_with;

pub const ESPEAK_INSTALL_HELP: &str = "Could not find espeak-ng. Install it \
(Linux: sudo apt install espeak-ng, dnf install espeak-ng, or pacman -S espeak-ng; \
macOS: brew install espeak-ng; Windows: eSpeak NG installer), or set \"espeak\" \
(and optionally \"espeak_data\") in tools/narrator.json, --espeak / --espeak-data, \
or KOKORO_ESPEAK / KOKORO_ESPEAK_DATA.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EspeakPaths {
    pub lib: PathBuf,
    pub data: Option<PathBuf>,
}

/// Find `espeak-ng` using explicit overrides first, then usual system paths.
/// A given path always wins and is never replaced by a discovered path.
pub fn discover_espeak(
    explicit_lib: Option<&Path>,
    explicit_data: Option<&Path>,
) -> Result<EspeakPaths, KokoroError> {
    discover_espeak_in(Platform::current(), None, explicit_lib, explicit_data)
}

/// Like [`discover_espeak`], parameterized by platform and an optional fake root directory
/// so discovery can be tested against synthetic file trees without a real installation.
pub fn discover_espeak_in(
    platform: Platform,
    root: Option<&Path>,
    explicit_lib: Option<&Path>,
    explicit_data: Option<&Path>,
) -> Result<EspeakPaths, KokoroError> {
    let (lib_candidates, data_candidates) = candidate_paths(platform, root);

    let lib = match explicit_lib {
        Some(given) => {
            if !given.is_file() {
                return Err(KokoroError::EspeakExplicitLibNotFound);
            }
            given.to_path_buf()
        }
        None => lib_candidates
            .into_iter()
            .find(|p| p.is_file())
            .ok_or(KokoroError::EspeakNotFound)?,
    };

    let data = match explicit_data {
        Some(given) => {
            if !given.is_dir() {
                return Err(KokoroError::EspeakExplicitDataNotFound);
            }
            Some(given.to_path_buf())
        }
        None => {
            let fallback = if explicit_lib.is_some() {
                &[][..]
            } else {
                &data_candidates[..]
            };
            find_data_dir(&lib, fallback)
        }
    };

    Ok(EspeakPaths { lib, data })
}

fn find_data_dir(lib: &Path, platform_candidates: &[PathBuf]) -> Option<PathBuf> {
    if let Some(lib_dir) = lib.parent() {
        let mut sibling_candidates = vec![lib_dir.join("espeak-ng-data")];
        if let Some(parent) = lib_dir.parent() {
            sibling_candidates.push(parent.join("share").join("espeak-ng-data"));
            if let Some(grand) = parent.parent() {
                sibling_candidates.push(grand.join("share").join("espeak-ng-data"));
            }
        }
        if let Some(found) = sibling_candidates
            .into_iter()
            .find(|dir| dir.join("phontab").is_file())
        {
            return Some(found);
        }
    }
    platform_candidates
        .iter()
        .find(|dir| dir.join("phontab").is_file())
        .cloned()
}

fn candidate_paths(platform: Platform, root: Option<&Path>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    match platform {
        Platform::Linux => {
            let prefix = root.unwrap_or_else(|| Path::new("/"));
            let lib_dirs = [
                "usr/lib/x86_64-linux-gnu",
                "usr/lib/aarch64-linux-gnu",
                "usr/lib/arm-linux-gnueabihf",
                "usr/lib64",
                "usr/lib",
                "usr/local/lib",
                "usr/local/lib64",
            ];
            let mut libs = Vec::with_capacity(lib_dirs.len() * 2);
            for dir in lib_dirs {
                let base = prefix.join(dir);
                libs.push(base.join("libespeak-ng.so.1"));
                libs.push(base.join("libespeak-ng.so"));
            }
            let data = [
                "usr/lib/x86_64-linux-gnu/espeak-ng-data",
                "usr/lib/aarch64-linux-gnu/espeak-ng-data",
                "usr/lib/arm-linux-gnueabihf/espeak-ng-data",
                "usr/share/espeak-ng-data",
                "usr/local/share/espeak-ng-data",
                "usr/lib64/espeak-ng-data",
                "usr/lib/espeak-ng-data",
            ]
            .into_iter()
            .map(|rel| prefix.join(rel))
            .collect();
            (libs, data)
        }
        Platform::MacOs => {
            let prefix = root.unwrap_or_else(|| Path::new("/"));
            let lib_dirs = [
                "opt/homebrew/opt/espeak-ng/lib",
                "opt/homebrew/lib",
                "usr/local/opt/espeak-ng/lib",
                "usr/local/lib",
            ];
            let mut libs = Vec::with_capacity(lib_dirs.len() * 2);
            for dir in lib_dirs {
                let base = prefix.join(dir);
                libs.push(base.join("libespeak-ng.1.dylib"));
                libs.push(base.join("libespeak-ng.dylib"));
            }
            let data = [
                "opt/homebrew/opt/espeak-ng/share/espeak-ng-data",
                "opt/homebrew/share/espeak-ng-data",
                "usr/local/opt/espeak-ng/share/espeak-ng-data",
                "usr/local/share/espeak-ng-data",
            ]
            .into_iter()
            .map(|rel| prefix.join(rel))
            .collect();
            (libs, data)
        }
        Platform::Windows => {
            let bases: Vec<PathBuf> = match root {
                Some(prefix) => vec![
                    prefix.join("Program Files"),
                    prefix.join("Program Files (x86)"),
                ],
                None => {
                    let mut out = Vec::new();
                    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
                        if let Some(val) = env::var_os(key).filter(|v| !v.is_empty()) {
                            let p = PathBuf::from(val);
                            if !out.contains(&p) {
                                out.push(p);
                            }
                        }
                    }
                    for fallback in [r"C:\Program Files", r"C:\Program Files (x86)"] {
                        let p = PathBuf::from(fallback);
                        if !out.contains(&p) {
                            out.push(p);
                        }
                    }
                    out
                }
            };
            let libs = bases
                .iter()
                .map(|b| b.join("eSpeak NG").join("libespeak-ng.dll"))
                .collect();
            let data = bases
                .iter()
                .map(|b| b.join("eSpeak NG").join("espeak-ng-data"))
                .collect();
            (libs, data)
        }
    }
}

/// Single-owner handle to the process-global espeak-ng shared library.
pub struct Espeak {
    inner: Mutex<ffi::RawEspeak>,
}

impl Espeak {
    /// Load `lib_path` and initialize espeak-ng with `data_path` (or the library's own
    /// default data directory when `data_path` is `None`).
    /// Fails with `KokoroError::EspeakAlreadyActive` if another instance is alive.
    pub fn new(lib_path: &Path, data_path: Option<&Path>) -> Result<Self, KokoroError> {
        let raw = ffi::RawEspeak::open(lib_path, data_path)?;
        Ok(Self {
            inner: Mutex::new(raw),
        })
    }

    /// Convert text to IPA phonemes with stress, preserved punctuation, and
    /// espeak language-switch flags removed.
    pub fn phonemize(&self, text: &str, language: &str) -> Result<String, KokoroError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| KokoroError::EspeakLockPoisoned)?;
        guard.select_language(language)?;
        phonemize_with(text, |chunk| guard.raw_text_to_phonemes(chunk))
    }
}

pub(crate) fn resolve_voice<'a>(
    voices: &'a [(String, String)],
    language: &str,
) -> Result<&'a str, KokoroError> {
    if let Some((_, id)) = voices.iter().find(|(lang, _)| lang == language) {
        return Ok(id.as_str());
    }
    let lower = language.to_ascii_lowercase();
    let mut matched: Option<&str> = None;
    for (lang, id) in voices {
        if lang.to_ascii_lowercase() == lower {
            if matched.is_some() {
                return Err(KokoroError::UnsupportedLanguage);
            }
            matched = Some(id.as_str());
        }
    }
    matched.ok_or(KokoroError::UnsupportedLanguage)
}

#[allow(unsafe_code)]
mod ffi {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    use libloading::Library;

    use super::resolve_voice;
    use crate::KokoroError;

    const AUDIO_OUTPUT_SYNCHRONOUS: c_int = 0x02;
    const ESPEAK_INITIALIZE_DONT_EXIT: c_int = 0x8000;
    const TEXT_MODE_UTF8: c_int = 1;
    const PHONEME_MODE_IPA_UNDERSCORE: c_int = ((b'_' as c_int) << 8) | 0x02;
    #[cfg(windows)]
    const MAX_DATA_PATH_BYTES: usize = 229;
    #[cfg(not(windows))]
    const MAX_DATA_PATH_BYTES: usize = 159;

    static ESPEAK_ACTIVE: AtomicBool = AtomicBool::new(false);

    struct ActiveGuard;

    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            ESPEAK_ACTIVE.store(false, Ordering::Release);
        }
    }

    #[repr(C)]
    struct EspeakVoiceC {
        name: *const c_char,
        languages: *const c_char,
        identifier: *const c_char,
    }

    type InitFn = unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int;
    type TerminateFn = unsafe extern "C" fn() -> c_int;
    type ListVoicesFn = unsafe extern "C" fn(*const c_void) -> *const *const EspeakVoiceC;
    type SetVoiceByNameFn = unsafe extern "C" fn(*const c_char) -> c_int;
    type TextToPhonemesFn = unsafe extern "C" fn(*mut *const c_void, c_int, c_int) -> *const c_char;

    pub(super) struct RawEspeak {
        // Declared before `_active` so Drop terminates and unloads before releasing the lock flag.
        library: Option<Library>,
        terminate: TerminateFn,
        set_voice_by_name: SetVoiceByNameFn,
        text_to_phonemes: TextToPhonemesFn,
        voices: Vec<(String, String)>,
        current_voice: Option<String>,
        _active: ActiveGuard,
    }

    // SAFETY: `RawEspeak` is only ever accessed through `Espeak`'s `Mutex` and is the
    // sole process-wide owner of espeak-ng's global state.
    unsafe impl Send for RawEspeak {}

    impl RawEspeak {
        pub(super) fn open(lib_path: &Path, data_path: Option<&Path>) -> Result<Self, KokoroError> {
            let data_cstr = match data_path {
                Some(dp) => {
                    let (pass_dir, phontab_dir) = validate_data_dir(dp)?;
                    let phontab_str = phontab_dir.to_str().ok_or(KokoroError::EspeakDataInvalid)?;
                    if phontab_str.len() > MAX_DATA_PATH_BYTES {
                        return Err(KokoroError::EspeakDataInvalid);
                    }
                    let data_str = pass_dir.to_str().ok_or(KokoroError::EspeakDataInvalid)?;
                    Some(CString::new(data_str).map_err(|_| KokoroError::EspeakDataInvalid)?)
                }
                None => None,
            };

            if ESPEAK_ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err(KokoroError::EspeakAlreadyActive);
            }
            let active = ActiveGuard;

            // SAFETY: Loading a caller-specified shared library via libloading; the resulting
            // handle is stored in `Self::library` for the full lifetime of all resolved symbols.
            let library = unsafe { Library::new(lib_path) }.map_err(|_| KokoroError::EspeakLoad)?;

            // SAFETY: Each symbol signature matches espeak-ng's `speak_lib.h` C ABI, and the
            // raw function pointers are only called while `library` remains loaded in `self`.
            let (init, terminate, list_voices, set_voice_by_name, text_to_phonemes) = unsafe {
                let init: InitFn = *library
                    .get::<InitFn>(b"espeak_Initialize\0")
                    .map_err(|_| KokoroError::EspeakLoad)?;
                let terminate: TerminateFn = *library
                    .get::<TerminateFn>(b"espeak_Terminate\0")
                    .map_err(|_| KokoroError::EspeakLoad)?;
                let list_voices: ListVoicesFn = *library
                    .get::<ListVoicesFn>(b"espeak_ListVoices\0")
                    .map_err(|_| KokoroError::EspeakLoad)?;
                let set_voice_by_name: SetVoiceByNameFn = *library
                    .get::<SetVoiceByNameFn>(b"espeak_SetVoiceByName\0")
                    .map_err(|_| KokoroError::EspeakLoad)?;
                let text_to_phonemes: TextToPhonemesFn = *library
                    .get::<TextToPhonemesFn>(b"espeak_TextToPhonemes\0")
                    .map_err(|_| KokoroError::EspeakLoad)?;
                (
                    init,
                    terminate,
                    list_voices,
                    set_voice_by_name,
                    text_to_phonemes,
                )
            };

            // SAFETY: When `data_cstr` is `Some`, it is a valid NUL-terminated path containing
            // `phontab`; when `None`, NULL instructs espeak-ng to use its own compiled-in data
            // directory. We hold exclusive ownership of espeak-ng global state via `ESPEAK_ACTIVE`.
            let sample_rate = unsafe {
                init(
                    AUDIO_OUTPUT_SYNCHRONOUS,
                    0,
                    data_cstr.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                    ESPEAK_INITIALIZE_DONT_EXIT,
                )
            };
            if sample_rate <= 0 {
                return Err(KokoroError::EspeakInit);
            }

            let voices = collect_voices(list_voices);

            Ok(Self {
                library: Some(library),
                terminate,
                set_voice_by_name,
                text_to_phonemes,
                voices,
                current_voice: None,
                _active: active,
            })
        }

        pub(super) fn select_language(&mut self, language: &str) -> Result<(), KokoroError> {
            let voice_id = resolve_voice(&self.voices, language)?.to_owned();
            if self.current_voice.as_deref() == Some(voice_id.as_str()) {
                return Ok(());
            }
            let c_name =
                CString::new(voice_id.as_str()).map_err(|_| KokoroError::EspeakVoiceSelect)?;
            // SAFETY: `c_name` is a valid NUL-terminated UTF-8 string, espeak-ng is initialized,
            // and `&mut self` guarantees exclusive access.
            let rc = unsafe { (self.set_voice_by_name)(c_name.as_ptr()) };
            if rc != 0 {
                return Err(KokoroError::EspeakVoiceSelect);
            }
            self.current_voice = Some(voice_id);
            Ok(())
        }

        pub(super) fn raw_text_to_phonemes(&mut self, text: &str) -> Result<String, KokoroError> {
            if text.is_empty() {
                return Ok(String::new());
            }
            let c_text = CString::new(text).map_err(|_| KokoroError::InvalidInputText)?;
            let mut cursor: *const c_void = c_text.as_ptr().cast();
            let mut parts = Vec::new();

            while !cursor.is_null() {
                let prev = cursor;
                // SAFETY: `cursor` points into `c_text` (live and NUL-terminated for the entire
                // loop); espeak-ng advances `cursor` or sets it to NULL, and returns a static
                // NUL-terminated buffer or NULL.
                let out_ptr = unsafe {
                    (self.text_to_phonemes)(
                        &raw mut cursor,
                        TEXT_MODE_UTF8,
                        PHONEME_MODE_IPA_UNDERSCORE,
                    )
                };
                if !out_ptr.is_null() {
                    // SAFETY: `out_ptr` is a non-null NUL-terminated string owned by espeak-ng
                    // valid until the next call into espeak-ng.
                    let clause = unsafe { CStr::from_ptr(out_ptr) }.to_string_lossy();
                    if !clause.is_empty() {
                        parts.push(clause.into_owned());
                    }
                }
                if cursor == prev {
                    break;
                }
            }

            Ok(parts.join(" "))
        }
    }

    impl Drop for RawEspeak {
        fn drop(&mut self) {
            // SAFETY: `self.library` is still loaded and `espeak_Initialize` succeeded during
            // `RawEspeak::open`; terminate espeak-ng before unloading the shared library.
            unsafe {
                (self.terminate)();
            }
            drop(self.library.take());
        }
    }

    fn validate_data_dir(data_path: &Path) -> Result<(PathBuf, PathBuf), KokoroError> {
        if data_path.join("phontab").is_file() {
            Ok((data_path.to_path_buf(), data_path.to_path_buf()))
        } else {
            let nested = data_path.join("espeak-ng-data");
            if nested.join("phontab").is_file() {
                Ok((data_path.to_path_buf(), nested))
            } else {
                Err(KokoroError::EspeakDataInvalid)
            }
        }
    }

    fn collect_voices(list_voices: ListVoicesFn) -> Vec<(String, String)> {
        // SAFETY: espeak-ng is initialized; passing NULL returns a NULL-terminated array of
        // `espeak_VOICE` pointers managed by espeak-ng.
        let list_ptr = unsafe { list_voices(ptr::null()) };
        if list_ptr.is_null() {
            return Vec::new();
        }

        let mut available: Vec<(String, String)> = Vec::new();
        let mut idx = 0usize;
        loop {
            // SAFETY: `list_ptr` is NULL-terminated; we stop as soon as `*list_ptr.add(idx)` is NULL.
            let voice_ptr = unsafe { *list_ptr.add(idx) };
            if voice_ptr.is_null() {
                break;
            }
            // SAFETY: `voice_ptr` is a non-null `espeak_VOICE` pointer returned by `espeak_ListVoices`.
            let voice = unsafe { &*voice_ptr };
            if !voice.languages.is_null() && !voice.identifier.is_null() {
                // SAFETY: `voice.languages` is a NUL-terminated C string owned by espeak-ng.
                let lang_bytes = unsafe { CStr::from_ptr(voice.languages) }.to_bytes();
                // SAFETY: `voice.identifier` is a NUL-terminated C string owned by espeak-ng.
                let identifier = unsafe { CStr::from_ptr(voice.identifier) }
                    .to_string_lossy()
                    .into_owned();
                if !identifier.replace('\\', "/").starts_with("mb/")
                    && let Some(code_bytes) = lang_bytes.get(1..)
                {
                    let lang = String::from_utf8_lossy(code_bytes).into_owned();
                    if !lang.is_empty() && !available.iter().any(|(existing, _)| existing == &lang)
                    {
                        available.push((lang, identifier));
                    }
                }
            }
            idx += 1;
        }
        available
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{Platform, discover_espeak_in, resolve_voice};
    use crate::KokoroError;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, b"stub").unwrap();
    }

    #[test]
    fn resolve_voice_rejects_unknown_language_and_matches_case_insensitively() {
        let voices = vec![
            ("en-us".to_owned(), "gmw/en-US".to_owned()),
            ("fr-fr".to_owned(), "roa/fr".to_owned()),
        ];
        assert_eq!(resolve_voice(&voices, "en-us").unwrap(), "gmw/en-US");
        assert_eq!(resolve_voice(&voices, "EN-US").unwrap(), "gmw/en-US");
        assert!(matches!(
            resolve_voice(&voices, "xx-nowhere"),
            Err(KokoroError::UnsupportedLanguage)
        ));
        assert!(matches!(
            resolve_voice(&voices, ""),
            Err(KokoroError::UnsupportedLanguage)
        ));
    }

    #[test]
    fn discovers_linux_x64_and_arm64_and_fedora_layouts() {
        let x64 = TempDir::new().unwrap();
        touch(x64.path(), "usr/lib/x86_64-linux-gnu/libespeak-ng.so.1");
        touch(
            x64.path(),
            "usr/lib/x86_64-linux-gnu/espeak-ng-data/phontab",
        );
        let found = discover_espeak_in(Platform::Linux, Some(x64.path()), None, None).unwrap();
        assert_eq!(
            found.lib,
            x64.path()
                .join("usr/lib/x86_64-linux-gnu/libespeak-ng.so.1")
        );
        assert_eq!(
            found.data,
            Some(x64.path().join("usr/lib/x86_64-linux-gnu/espeak-ng-data"))
        );

        let arm = TempDir::new().unwrap();
        touch(arm.path(), "usr/lib/aarch64-linux-gnu/libespeak-ng.so.1");
        touch(arm.path(), "usr/share/espeak-ng-data/phontab");
        let found_arm = discover_espeak_in(Platform::Linux, Some(arm.path()), None, None).unwrap();
        assert_eq!(
            found_arm.lib,
            arm.path()
                .join("usr/lib/aarch64-linux-gnu/libespeak-ng.so.1")
        );
        assert_eq!(
            found_arm.data,
            Some(arm.path().join("usr/share/espeak-ng-data"))
        );

        let fed = TempDir::new().unwrap();
        touch(fed.path(), "usr/lib64/libespeak-ng.so.1");
        touch(fed.path(), "usr/share/espeak-ng-data/phontab");
        let found_fed = discover_espeak_in(Platform::Linux, Some(fed.path()), None, None).unwrap();
        assert_eq!(
            found_fed.lib,
            fed.path().join("usr/lib64/libespeak-ng.so.1")
        );
        assert_eq!(
            found_fed.data,
            Some(fed.path().join("usr/share/espeak-ng-data"))
        );
    }

    #[test]
    fn discovers_macos_homebrew_and_windows_installer_layouts() {
        let mac_arm = TempDir::new().unwrap();
        touch(
            mac_arm.path(),
            "opt/homebrew/opt/espeak-ng/lib/libespeak-ng.1.dylib",
        );
        touch(
            mac_arm.path(),
            "opt/homebrew/opt/espeak-ng/share/espeak-ng-data/phontab",
        );
        let found = discover_espeak_in(Platform::MacOs, Some(mac_arm.path()), None, None).unwrap();
        assert_eq!(
            found.lib,
            mac_arm
                .path()
                .join("opt/homebrew/opt/espeak-ng/lib/libespeak-ng.1.dylib")
        );
        assert_eq!(
            found.data,
            Some(
                mac_arm
                    .path()
                    .join("opt/homebrew/opt/espeak-ng/share/espeak-ng-data")
            )
        );

        let mac_intel = TempDir::new().unwrap();
        touch(mac_intel.path(), "usr/local/lib/libespeak-ng.dylib");
        touch(mac_intel.path(), "usr/local/share/espeak-ng-data/phontab");
        let found_i =
            discover_espeak_in(Platform::MacOs, Some(mac_intel.path()), None, None).unwrap();
        assert_eq!(
            found_i.lib,
            mac_intel.path().join("usr/local/lib/libespeak-ng.dylib")
        );
        assert_eq!(
            found_i.data,
            Some(mac_intel.path().join("usr/local/share/espeak-ng-data"))
        );

        let win = TempDir::new().unwrap();
        touch(win.path(), "Program Files/eSpeak NG/libespeak-ng.dll");
        touch(win.path(), "Program Files/eSpeak NG/espeak-ng-data/phontab");
        let found_w = discover_espeak_in(Platform::Windows, Some(win.path()), None, None).unwrap();
        assert_eq!(
            found_w.lib,
            win.path().join("Program Files/eSpeak NG/libespeak-ng.dll")
        );
        assert_eq!(
            found_w.data,
            Some(win.path().join("Program Files/eSpeak NG/espeak-ng-data"))
        );
    }

    #[test]
    fn explicit_paths_always_win_and_missing_explicit_never_falls_back() {
        let tree = TempDir::new().unwrap();
        touch(tree.path(), "usr/lib/x86_64-linux-gnu/libespeak-ng.so.1");
        touch(
            tree.path(),
            "usr/lib/x86_64-linux-gnu/espeak-ng-data/phontab",
        );
        let custom_lib = tree.path().join("custom/libespeak-ng.so");
        let custom_data = tree.path().join("custom/data");
        touch(tree.path(), "custom/libespeak-ng.so");
        fs::create_dir_all(&custom_data).unwrap();

        let found = discover_espeak_in(
            Platform::Linux,
            Some(tree.path()),
            Some(&custom_lib),
            Some(&custom_data),
        )
        .unwrap();
        assert_eq!(found.lib, custom_lib);
        assert_eq!(found.data, Some(custom_data));

        // Explicit lib without a sibling data folder defers to the library rather than
        // pairing with an unrelated system data directory.
        let found_custom_only =
            discover_espeak_in(Platform::Linux, Some(tree.path()), Some(&custom_lib), None)
                .unwrap();
        assert_eq!(found_custom_only.lib, custom_lib);
        assert_eq!(found_custom_only.data, None);

        // Missing explicit lib must fail instead of falling back to system lib.
        let missing_lib = tree.path().join("custom/absent.so");
        assert!(matches!(
            discover_espeak_in(Platform::Linux, Some(tree.path()), Some(&missing_lib), None),
            Err(KokoroError::EspeakExplicitLibNotFound)
        ));

        // Missing explicit data must fail instead of falling back to system data.
        let missing_data = tree.path().join("custom/absent-data");
        assert!(matches!(
            discover_espeak_in(
                Platform::Linux,
                Some(tree.path()),
                None,
                Some(&missing_data),
            ),
            Err(KokoroError::EspeakExplicitDataNotFound)
        ));
    }

    #[test]
    fn lib_without_local_data_defers_to_library_and_empty_tree_explains_install_and_settings() {
        let lib_only = TempDir::new().unwrap();
        touch(lib_only.path(), "usr/lib/libespeak-ng.so.1");
        let found = discover_espeak_in(Platform::Linux, Some(lib_only.path()), None, None).unwrap();
        assert_eq!(found.lib, lib_only.path().join("usr/lib/libespeak-ng.so.1"));
        assert_eq!(found.data, None);

        let empty = TempDir::new().unwrap();
        let err = discover_espeak_in(Platform::Linux, Some(empty.path()), None, None).unwrap_err();
        assert!(matches!(err, KokoroError::EspeakNotFound));
        let msg = err.to_string();
        for expected in [
            "Linux",
            "macOS",
            "Windows",
            "espeak-ng",
            "narrator.json",
            "espeak_data",
            "--espeak",
            "KOKORO_ESPEAK",
        ] {
            assert!(msg.contains(expected), "missing {expected:?} in {msg:?}");
        }
    }
}
