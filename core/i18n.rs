//! Messages in the language picked in Omarchy, for the two interfaces.
//! Command line output stays English: nothing is translated until a
//! session calls `follow`.

use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
};

// The same catalogs the interface reads, keyed by the English text.
const CATALOGS: &[(&str, &str)] = &[
    ("ar", include_str!("../src/i18n/ar.json")),
    ("da", include_str!("../src/i18n/da.json")),
    ("en", include_str!("../src/i18n/en.json")),
];

type Stamp = Option<(u64, i64, i64, u64)>;

struct Catalog {
    file: PathBuf,
    stamp: Stamp,
    language: String,
    strings: HashMap<String, String>,
}

static CATALOG: Mutex<Option<Catalog>> = Mutex::new(None);

fn stamp(file: &Path) -> Stamp {
    let meta = file.metadata().ok()?;
    Some((meta.ino(), meta.mtime(), meta.mtime_nsec(), meta.len()))
}

// One registry code on the first line; anything else, or no file, is English.
fn language(file: &Path) -> String {
    let mut text = Vec::new();
    if File::open(file)
        .and_then(|opened| opened.take(256).read_to_end(&mut text))
        .is_err()
    {
        return "en".into();
    }
    let text = String::from_utf8_lossy(&text);
    let code = text.lines().next().unwrap_or("").trim();
    let (base, region) = code
        .split_once('-')
        .map_or((code, None), |(base, region)| (base, Some(region)));
    let known = (2..=3).contains(&base.len())
        && base.bytes().all(|c| c.is_ascii_lowercase())
        && region.is_none_or(|region| {
            region.len() == 2 && region.bytes().all(|c| c.is_ascii_alphabetic())
        });
    if known { code.into() } else { "en".into() }
}

// English first, then the base language and the regional catalog over it,
// so a missing string falls back toward English one step at a time.
fn strings(language: &str) -> HashMap<String, String> {
    let base = language.split('-').next().unwrap_or(language);
    let mut codes = vec!["en", base, language];
    codes.dedup();
    let mut strings = HashMap::new();
    for code in codes {
        let Some((_, text)) = CATALOGS.iter().find(|(known, _)| *known == code) else {
            continue;
        };
        let Ok(Value::Object(catalog)) = serde_json::from_str(text) else {
            continue;
        };
        for (source, entry) in catalog {
            // A counted string never comes from here, so its general form is used.
            let text = match &entry {
                Value::String(text) => text.as_str(),
                Value::Object(forms) => forms.get("other").and_then(Value::as_str).unwrap_or(""),
                _ => "",
            };
            if !text.is_empty() {
                strings.insert(source, text.to_owned());
            }
        }
    }
    strings
}

/// Translate from now on, following Omarchy's language file as it changes.
pub fn follow() {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let file = home.join(".config/omarchy/language");
    let language = language(&file);
    let catalog = Catalog {
        stamp: stamp(&file),
        strings: strings(&language),
        language,
        file,
    };
    *CATALOG
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(catalog);
}

/// The message in the session's language, or as written.
pub fn tr(text: &str) -> String {
    let mut guard = CATALOG
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(catalog) = guard.as_mut() else {
        return text.to_owned();
    };
    let current = stamp(&catalog.file);
    if current != catalog.stamp {
        catalog.stamp = current;
        let language = language(&catalog.file);
        if language != catalog.language {
            catalog.strings = strings(&language);
            catalog.language = language;
        }
    }
    catalog
        .strings
        .get(text)
        .cloned()
        .unwrap_or_else(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("venusctl-i18n-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("language")
    }

    #[test]
    fn reads_the_picked_language() {
        let file = scratch("language");
        assert_eq!(language(&file), "en");
        for (text, expected) in [
            ("da\n", "da"),
            ("pt-BR\nignored", "pt-BR"),
            ("  fil  ", "fil"),
            ("DA", "en"),
            ("d", "en"),
            ("dansk", "en"),
            ("pt-BRA", "en"),
            ("pt_BR", "en"),
            ("", "en"),
            ("../da", "en"),
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(language(&file), expected, "{text:?}");
        }
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn falls_back_toward_english() {
        let english = strings("en");
        let danish = strings("da-DK");
        let message = "Camera timed out. Check the USB connection and refresh.";
        assert_eq!(english[message], message);
        assert_ne!(danish[message], message);
        assert_eq!(strings("zz"), english);
        assert!(danish.len() >= english.len());
    }

    #[test]
    fn untranslated_until_a_session_follows() {
        assert_eq!(tr("Camera disconnected"), "Camera disconnected");
        assert_eq!(tr("not in any catalog"), "not in any catalog");
    }

    #[test]
    fn every_catalog_is_built_in() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/i18n");
        let found: BTreeSet<String> = fs::read_dir(root)
            .unwrap()
            .filter_map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_str()?
                    .strip_suffix(".json")
                    .map(str::to_owned)
            })
            .collect();
        let built: BTreeSet<String> = CATALOGS
            .iter()
            .map(|(code, _)| (*code).to_owned())
            .collect();
        assert_eq!(found, built);
    }

    // Every message a session can show needs an entry translators can see.
    #[test]
    fn every_message_is_in_the_english_catalog() {
        let english = strings("en");
        let mut checked = 0;
        for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("core")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            let source = source.split("#[cfg(test)]").next().unwrap();
            for (at, _) in source.match_indices("tr(\"") {
                if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let literal = &source[at + 3..];
                let mut end = 1;
                while literal.as_bytes()[end] != b'"' {
                    end += if literal.as_bytes()[end] == b'\\' {
                        2
                    } else {
                        1
                    };
                }
                let message: String = serde_json::from_str(&literal[..=end]).unwrap();
                assert!(
                    english.contains_key(&message),
                    "{}: {message:?} is missing from src/i18n/en.json",
                    path.display()
                );
                checked += 1;
            }
        }
        // The interface never calls this module, only the camera code does.
        let _ = checked;
    }
}
