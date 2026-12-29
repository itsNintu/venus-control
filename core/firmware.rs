//! Hollyland's public firmware listing for this model. Only the public,
//! model-specific catalogue is fetched. The installed version stays local
//! and is compared again after a device refresh.

use crate::json;
use curl::easy::{Easy2, Handler, List, WriteError};
use libc::{c_long, c_uint, c_void};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::{cmp::Ordering, sync::LazyLock, time::Duration};

pub const GUIDE: &str = "https://faq.hollyland.com/firmware-updates/cameras/venusliv-air";
const CATALOGUE: &str = "https://www.hollyland.com/download/venusliv-air";
const MAX_BYTES: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_millis(10_000);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Offline,
    Invalid,
    Unlisted,
    Listed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub state: State,
    pub latest: String,
}

impl From<State> for Listing {
    fn from(state: State) -> Listing {
        Listing {
            state,
            latest: String::new(),
        }
    }
}

// The original expressions were matched without Unicode properties, where
// `\s` and `\b` know ASCII only while letters still match across cases.
fn expression(pattern: &str) -> Regex {
    let pattern = pattern
        .replace(r"\s", r"[\t\n\x0B\x0C\r ]")
        .replace(r"\b", r"(?-u:\b)");
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .expect("a fixed expression")
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9]{1,6}(?:[.][0-9]{1,6}){1,5}\z").expect("a fixed expression")
});
// A closing tag has to name the tag it closes, one alternative for each.
static IGNORED: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?s)<!--.*?-->|<script\b[^>]*>.*?</script\s*>|<style\b[^>]*>.*?</style\s*>")
});
static PRODUCT: LazyLock<Regex> =
    LazyLock::new(|| expression(r"<h2\b[^>]*>\s*VenusLiv\s+Air\s+Download\s*</h2\s*>"));
static SECTION: LazyLock<Regex> =
    LazyLock::new(|| expression(r#"<div\s+class\s*=\s*["']download-resource-item["'][^>]*>"#));
static FIRMWARE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"<h4\b[^>]*>\s*VenusLiv\s+Air\s+Firmware\s*</h4\s*>"));
static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    expression(r#"<div\s+class\s*=\s*["']resource-firmware-item-version["'][^>]*>"#)
});
static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^\s*<h5\b[^>]*>\s*(?:VenusLiv[\s_-]+Air[\s_-]+)?(?:Firmware[\s_-]+)?V?\s*([0-9.]{5,41})\s*</h5\s*>",
    )
});

pub fn valid_version(text: &str) -> bool {
    NUMBER.is_match(text)
}

// `QVersionNumber::fromString(text).normalized()`: the dotted numbers a text
// starts with, without the zeros which end them.
fn segments(text: &str) -> Vec<i32> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    loop {
        while matches!(bytes.get(at), Some(b' ' | b'\t'..=b'\r')) {
            at += 1;
        }
        if bytes.get(at) == Some(&b'+') {
            at += 1;
        }
        let digits = bytes[at..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let Ok(number) = text[at..at + digits].parse() else {
            break;
        };
        found.push(number);
        at += digits + 1;
        if bytes.get(at - 1) != Some(&b'.') || at >= bytes.len() {
            break;
        }
    }
    while found.last() == Some(&0) {
        found.pop();
    }
    found
}

impl Listing {
    pub fn compare(&self, installed: &str) -> Value {
        let status = match self.state {
            State::Idle => return json::object(),
            State::Checking => "checking",
            State::Offline => "offline",
            State::Invalid => "invalid",
            State::Unlisted => "unlisted",
            State::Listed if !valid_version(installed) => "listed",
            State::Listed => match segments(installed).cmp(&segments(&self.latest)) {
                Ordering::Less => "newer",
                Ordering::Greater => "ahead",
                Ordering::Equal => "matches",
            },
        };
        if self.state == State::Listed {
            json!({"status": status, "latest": self.latest})
        } else {
            json!({"status": status})
        }
    }
}

pub fn parse(html: &[u8]) -> Listing {
    if html.is_empty() || html.len() > MAX_BYTES {
        return State::Invalid.into();
    }
    // Public downloads mix manuals, apps and firmware. Only accept version
    // headings in Air firmware cards. Never interpret HTML, links or scripts.
    let page = String::from_utf8_lossy(html);
    let page = IGNORED.replace_all(&page, "");
    let closed = page
        .as_bytes()
        .windows(7)
        .any(|tag| tag.eq_ignore_ascii_case(b"</html>"));
    if !PRODUCT.is_match(&page) || !closed {
        return State::Invalid.into();
    }
    let sections: Vec<&str> = SECTION.split(&page).collect();
    if sections.len() < 2 {
        return State::Invalid.into();
    }

    let mut newest = "";
    for block in sections {
        if !FIRMWARE.is_match(block) {
            if ENTRY.is_match(block) {
                return State::Invalid.into();
            }
            continue;
        }
        let entries: Vec<&str> = ENTRY.split(block).collect();
        if entries.len() < 2 {
            return State::Invalid.into();
        }
        for entry in &entries[1..] {
            let candidate = VERSION
                .captures(entry)
                .and_then(|found| found.get(1))
                .map_or("", |version| version.as_str());
            if !valid_version(candidate) || candidate.matches('.').count() < 2 {
                return State::Invalid.into();
            }
            if newest.is_empty() || segments(candidate) > segments(newest) {
                newest = candidate;
            }
        }
    }
    if newest.is_empty() {
        State::Unlisted.into()
    } else {
        Listing {
            state: State::Listed,
            latest: newest.to_owned(),
        }
    }
}

fn trimmed(mut text: &[u8], space: fn(u8) -> bool) -> &[u8] {
    while let [first, rest @ ..] = text
        && space(*first)
    {
        text = rest;
    }
    while let [rest @ .., last] = text
        && space(*last)
    {
        text = rest;
    }
    text
}

fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

// What a finished reply means. Qt reports a refusal by the server as an
// error of the reply, and reads the content type as Latin-1 text.
fn decide(status: u32, content_type: &[u8], body: &[u8]) -> Listing {
    let media = content_type.split(|&byte| byte == b';').next();
    let media = trimmed(media.unwrap_or_default(), |byte| {
        blank(byte) || byte == 0x85 || byte == 0xa0
    });
    if status >= 400 {
        State::Offline.into()
    } else if !media.eq_ignore_ascii_case(b"text/html") || status != 200 {
        State::Invalid.into()
    } else {
        parse(body)
    }
}

#[derive(Default)]
struct Reply {
    kinds: Vec<u8>,
    body: Vec<u8>,
}

impl Handler for Reply {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        // Accepting less than was offered ends the transfer as a failure.
        if self.body.len() + data.len() > MAX_BYTES {
            return Ok(0);
        }
        self.body.extend_from_slice(data);
        Ok(data.len())
    }

    // The content types of the last reply, joined as Qt joins a repeated header.
    fn header(&mut self, line: &[u8]) -> bool {
        if line.starts_with(b"HTTP/") {
            self.kinds.clear();
        } else if let Some((name, value)) = line.split_at_checked(13)
            && name.eq_ignore_ascii_case(b"content-type:")
            && self.body.is_empty()
        {
            if !self.kinds.is_empty() {
                self.kinds.extend_from_slice(b", ");
            }
            self.kinds.extend_from_slice(trimmed(value, blank));
        }
        true
    }
}

// The curl crate has no call for this option, so libcurl is asked directly.
unsafe extern "C" {
    fn curl_easy_setopt(handle: *mut c_void, option: c_uint, ...) -> c_uint;
}
const PROTOCOLS: c_uint = 181;
const HTTPS: c_long = 1 << 1;

fn request() -> Result<Listing, curl::Error> {
    let mut easy = Easy2::new(Reply::default());
    easy.url(CATALOGUE)?;
    // SAFETY: the handle is live, and this option takes one `long`.
    if unsafe { curl_easy_setopt(easy.raw().cast(), PROTOCOLS, HTTPS) } != 0 {
        return Ok(State::Offline.into());
    }
    easy.get(true)?;
    easy.follow_location(false)?;
    easy.timeout(TIMEOUT)?;
    easy.useragent("Mozilla/5.0")?;
    let mut headers = List::new();
    headers.append("Accept: text/html")?;
    headers.append("Accept-Language: en")?;
    easy.http_headers(headers)?;
    easy.perform()?;
    let reply = easy.get_ref();
    Ok(decide(easy.response_code()?, &reply.kinds, &reply.body))
}

/// Ask Hollyland for the listing. This waits for the reply, ten seconds at most.
pub fn fetch() -> Listing {
    request().unwrap_or(State::Offline.into())
}

/// The listing a simulated camera gets, without any request.
pub fn demo() -> Listing {
    State::Unlisted.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Q;

    #[test]
    fn firmware_listing() {
        let header = "<html><h2> VenusLiv Air Download </h2>\n             \
                      <div class=\"download-resource-item\"><h4>HollyStudio</h4>\n             \
                      <div class=\"resource-app-item-version\"><h5>V9.9.9.9</h5></div></div>";
        let section = r#"<div class="download-resource-item"><h4>VenusLiv Air Firmware</h4>"#;
        let card = |version: &str| {
            format!(r#"<div class="resource-firmware-item-version"><h5>{version}</h5></div>"#)
        };
        let body = format!(
            "{section}{}{}{}</div>",
            card("V3.2.9.14"),
            card("VenusLiv Air V3.2.10.05"),
            card("3.2.8.19")
        );
        let page = format!("{header}{body}</html>");
        let release = parse(page.as_bytes());
        assert_eq!(release.state, State::Listed);
        assert_eq!(release.latest, "3.2.10.05");
        assert_eq!(release.compare("3.2.9.19")["status"].text(), "newer");
        assert_eq!(release.compare("3.2.10.5")["status"].text(), "matches");
        assert_eq!(release.compare("3.2.10.05.0")["status"].text(), "matches");
        assert_eq!(release.compare("3.2.10.11")["status"].text(), "ahead");
        assert_eq!(release.compare("")["status"].text(), "listed");
        assert_eq!(release.compare("3.2.10.05-beta")["status"].text(), "listed");
        let no_firmware =
            parse(format!("{header}<!--{body}--><script>{body}</script></html>").as_bytes());
        assert_eq!(no_firmware.state, State::Unlisted);
        assert!(!no_firmware.compare("3.2.8.05").has("latest"));
        let state = |page: String| parse(page.as_bytes()).state;
        assert_eq!(
            state(page.replace("Air Download", "Air 2 Download")),
            State::Invalid
        );
        assert_eq!(
            state(page.replace("Air Firmware", "V2 Firmware")),
            State::Invalid
        );
        assert_eq!(
            state(page.replace("V3.2.9.14", "V3.2.9.14-beta")),
            State::Invalid
        );
        assert_eq!(
            state(format!("{header}{section}</div></html>")),
            State::Invalid
        );
        assert_eq!(state(format!("{header}{body}")), State::Invalid);
        assert_eq!(state(" ".repeat(1024 * 1024) + &page), State::Invalid);
        assert_eq!(state("<html>Try later</html>".into()), State::Invalid);
        assert!(
            Listing::default()
                .compare("3.2.8.05")
                .entries()
                .next()
                .is_none()
        );
        assert_eq!(demo().state, State::Unlisted);
        assert_eq!(Listing::default().state, State::Idle);
    }
}
