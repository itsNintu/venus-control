//! Hollyland's public firmware listing for this model. Only the public,
//! model-specific catalogue is fetched. The installed version stays local
//! and is compared again after a device refresh.

use crate::json;
use curl::{
    Version,
    easy::{Easy2, Handler, List, WriteError},
};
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

// The codings a reply may come in: those Qt asked for, of which this libcurl
// decodes each one. Asking for one it cannot decode would only get a reply
// that fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Codings {
    zstd: bool,
    brotli: bool,
    zlib: bool,
}

impl Codings {
    fn here() -> Self {
        let able = Version::get();
        Self {
            zstd: able.feature_zstd(),
            brotli: able.feature_brotli(),
            zlib: able.feature_libz(),
        }
    }

    // Their names in the order Qt gave them.
    fn names(self) -> Vec<&'static str> {
        [
            ("zstd", self.zstd),
            ("br", self.brotli),
            ("gzip", self.zlib),
            ("deflate", self.zlib),
        ]
        .into_iter()
        .filter_map(|(name, able)| able.then_some(name))
        .collect()
    }
}

// Qt decodes a body whose coding is one of those it asked for and reads every
// other body as it came. libcurl hands on what the last two names mean, and
// decodes or refuses the rest, which is then not what Qt read.
fn foreign(coding: &[u8], asked: Codings) -> bool {
    let known = |name: &&str| coding.eq_ignore_ascii_case(name.as_bytes());
    !coding.is_empty() && !asked.names().iter().chain(&["identity", "none"]).any(known)
}

// The value of a header line which starts with this name and its colon.
fn field<'a>(line: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let (start, value) = line.split_at_checked(name.len())?;
    start
        .eq_ignore_ascii_case(name)
        .then(|| trimmed(value, blank))
}

#[derive(Default)]
struct Reply {
    asked: Codings,
    kind: Option<Vec<u8>>,
    coding: Vec<u8>,
    body: Vec<u8>,
    begun: bool,
}

impl Reply {
    fn to(asked: Codings) -> Self {
        Self {
            asked,
            ..Self::default()
        }
    }
}

impl Handler for Reply {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        self.begun = true;
        if foreign(&self.coding, self.asked) {
            return Ok(data.len());
        }
        // Accepting less than was offered ends the transfer as a failure.
        if self.body.len() + data.len() > MAX_BYTES {
            return Ok(0);
        }
        self.body.extend_from_slice(data);
        Ok(data.len())
    }

    // A body which is not kept is not read past the limit either.
    fn progress(&mut self, _: f64, received: f64, _: f64, _: f64) -> bool {
        !foreign(&self.coding, self.asked) || received <= MAX_BYTES as f64
    }

    // From the head of the last reply: the first content type, which is the
    // one Qt reads, and every coding, joined as Qt joins them. What follows
    // a body is not a head.
    fn header(&mut self, line: &[u8]) -> bool {
        if line.starts_with(b"HTTP/") {
            *self = Reply::to(self.asked);
        } else if !self.begun {
            if let Some(kind) = field(line, b"content-type:") {
                self.kind.get_or_insert_with(|| kind.to_vec());
            } else if let Some(coding) = field(line, b"content-encoding:") {
                if !self.coding.is_empty() {
                    self.coding.extend_from_slice(b", ");
                }
                self.coding.extend_from_slice(coding);
            }
        }
        true
    }
}

// The header which asks for them, which is left out when there are none.
fn accepted(asked: Codings) -> Option<String> {
    let names = asked.names();
    (!names.is_empty()).then(|| format!("Accept-Encoding: {}", names.join(", ")))
}

// The curl crate has no call for this option, so libcurl is asked directly.
unsafe extern "C" {
    fn curl_easy_setopt(handle: *mut c_void, option: c_uint, ...) -> c_uint;
}

// Nothing but HTTPS, whatever else this libcurl speaks.
fn secure(easy: &mut Easy2<Reply>) -> bool {
    const PROTOCOLS: c_uint = 181;
    const HTTPS: c_long = 1 << 1;
    // SAFETY: the handle is live, and this option takes one `long`.
    unsafe { curl_easy_setopt(easy.raw().cast(), PROTOCOLS, HTTPS) == 0 }
}

fn request() -> Result<Listing, curl::Error> {
    let asked = Codings::here();
    let mut easy = Easy2::new(Reply::to(asked));
    easy.url(CATALOGUE)?;
    if !secure(&mut easy) {
        return Ok(State::Offline.into());
    }
    easy.get(true)?;
    easy.follow_location(false)?;
    easy.timeout(TIMEOUT)?;
    easy.progress(true)?;
    // A compressed reply is decoded, whichever of these it uses.
    easy.accept_encoding("")?;
    // The headers Qt sent. libcurl puts `Host` first and `Connection` last.
    let mut headers = List::new();
    for header in [
        "Accept: text/html",
        "Accept-Language: en",
        "Connection: Keep-Alive",
        "User-Agent: Mozilla/5.0",
    ] {
        headers.append(header)?;
    }
    if let Some(codings) = accepted(asked) {
        headers.append(&codings)?;
    }
    easy.http_headers(headers)?;
    let outcome = easy.perform();
    let status = easy.response_code()?;
    let reply = easy.get_ref();
    let kind = reply.kind.as_deref().unwrap_or_default();
    if foreign(&reply.coding, asked) {
        // Of such a body only its length before decoding is known, and
        // whether all of it came.
        let lost =
            outcome.is_err_and(|error| !error.is_bad_content_encoding() && !error.is_write_error());
        if lost || easy.download_size()? > MAX_BYTES as f64 {
            return Ok(State::Offline.into());
        }
        return Ok(decide(status, kind, &[]));
    }
    outcome?;
    Ok(decide(status, kind, &reply.body))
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

    const HEADER: &str = "<html><h2> VenusLiv Air Download </h2>\n             \
                          <div class=\"download-resource-item\"><h4>HollyStudio</h4>\n             \
                          <div class=\"resource-app-item-version\"><h5>V9.9.9.9</h5></div></div>";
    const FIRST: &str = r#"<div class="download-resource-item"><h4>VenusLiv Air Firmware</h4>"#;

    fn card(version: &str) -> String {
        format!(r#"<div class="resource-firmware-item-version"><h5>{version}</h5></div>"#)
    }

    fn body() -> String {
        format!(
            "{FIRST}{}{}{}</div>",
            card("V3.2.9.14"),
            card("VenusLiv Air V3.2.10.05"),
            card("3.2.8.19")
        )
    }

    fn state(page: String) -> State {
        parse(page.as_bytes()).state
    }

    #[test]
    fn firmware_listing() {
        let body = body();
        let page = format!("{HEADER}{body}</html>");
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
            parse(format!("{HEADER}<!--{body}--><script>{body}</script></html>").as_bytes());
        assert_eq!(no_firmware.state, State::Unlisted);
        assert!(!no_firmware.compare("3.2.8.05").has("latest"));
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
            state(format!("{HEADER}{FIRST}</div></html>")),
            State::Invalid
        );
        assert_eq!(state(format!("{HEADER}{body}")), State::Invalid);
        assert_eq!(state(" ".repeat(1024 * 1024) + &page), State::Invalid);
        assert_eq!(state("<html>Try later</html>".into()), State::Invalid);
        assert_eq!(Listing::default().compare("3.2.8.05"), json!({}));
        assert_eq!(demo().state, State::Unlisted);
        assert_eq!(Listing::default().state, State::Idle);
    }

    // The original's answers in the tests from here on, which it did not have.
    #[test]
    fn pages_beyond_ascii_and_at_the_limit() {
        let body = body();
        let page = format!("{HEADER}{body}</html>");
        let with = |from: &str, to: &str| state(page.replace(from, to));
        // Letters match across cases as Unicode pairs them, while a space
        // and the end of a word are what they are in ASCII.
        for (from, to, read) in [
            (
                "VenusLiv Air Firmware",
                "Venu\u{17f}Liv Air Firmware",
                State::Listed,
            ),
            (
                "VenusLiv Air Download",
                "Venu\u{17f}Liv Air Download",
                State::Listed,
            ),
            ("Air Firmware", "A\u{131}r Firmware", State::Invalid),
            ("Air Firmware", "A\u{130}r Firmware", State::Invalid),
            ("Air Firmware", "Air\u{a0}Firmware", State::Invalid),
            ("Air Firmware", "Air\u{85}Firmware", State::Invalid),
            ("Air Firmware", "Air\u{c}Firmware", State::Listed),
            ("Air Download", "Air\u{b}Download", State::Listed),
            ("<h4>VenusLiv", "<h4\u{e9}>VenusLiv", State::Listed),
            ("<h4>VenusLiv", "<h4x>VenusLiv", State::Invalid),
        ] {
            assert_eq!(with(from, to), read, "{to}");
        }
        // Each tag is closed by its own name only.
        for (open, close, read) in [
            ("<script>", "</SCRIPT >", State::Unlisted),
            ("<STYLE type=x>", "</style\n>", State::Unlisted),
            ("<script>", "</style>", State::Listed),
            ("<!--", "", State::Listed),
        ] {
            assert_eq!(
                state(format!("{HEADER}{open}{body}{close}</html>")),
                read,
                "{open}"
            );
        }
        assert_eq!(state(format!("{HEADER}{body}</HTML>")), State::Listed);
        assert_eq!(
            state(format!("{HEADER}{body}<!--</html>-->")),
            State::Invalid
        );
        assert_eq!(state(format!("{HEADER}</html>")), State::Unlisted);
        // Of two spellings of the newest version, the first one read stays.
        let latest = |from: &str, to: &str| parse(page.replace(from, to).as_bytes()).latest;
        assert_eq!(latest("V3.2.9.14", "3.2.10.5"), "3.2.10.5");
        assert_eq!(latest("3.2.8.19", "3.2.10.5.0"), "3.2.10.05");
        assert_eq!(latest("V3.2.9.14", "V9.2.9.14.1.2"), "9.2.9.14.1.2");
        assert_eq!(latest("V3.2.9.14", "v 4.0.0"), "4.0.0");
        assert_eq!(
            latest("V3.2.9.14", "VenusLiv_Air-Firmware  V4.0.1"),
            "4.0.1"
        );
        assert_eq!(with("V3.2.9.14", "V9.2.9.14.1.2.3"), State::Invalid);
        assert_eq!(with("V3.2.9.14", "V3.2"), State::Invalid);
        // Bytes which are no text are no obstacle between the headings, and
        // the limit counts bytes.
        let (start, end) = page.split_once("Studio").unwrap();
        let broken = [start.as_bytes(), b"\xff\xfeStudio", end.as_bytes()].concat();
        assert_eq!(parse(&broken).state, State::Listed);
        let marked = [&b"\xef\xbb\xbf"[..], page.as_bytes()].concat();
        assert_eq!(parse(&marked).state, State::Listed);
        let padded = |size: usize| state(format!("{page}{}", " ".repeat(size - page.len())));
        assert_eq!(padded(MAX_BYTES), State::Listed);
        assert_eq!(padded(MAX_BYTES + 1), State::Invalid);
    }

    #[test]
    fn versions() {
        for text in ["3.2.8.05", "1.2", "1.2.3.4.5.6", "0.0", "000000.000000"] {
            assert!(valid_version(text), "{text}");
        }
        for text in [
            "",
            "1",
            "1.2.3.4.5.6.7",
            "1234567.1",
            "1..2",
            ".1.2",
            "1.2.",
            " 1.2",
            "1.2 ",
            "1.2\n",
            "+1.2",
            "1.-2",
            "1.2a",
            "\u{661}.\u{662}",
        ] {
            assert!(!valid_version(text), "{text:?}");
        }
        for (latest, installed, status) in [
            ("3.2.10.05", "3.2.10", "newer"),
            ("3.2.10", "3.2.10.0.0", "matches"),
            ("3.2.10.0", "3.2.10", "matches"),
            ("3.2.10", "3.2.10.0.1", "ahead"),
            ("3.2", "3.2.0.0.0.0", "matches"),
            ("1.0", "0.999999", "newer"),
            ("0.0", "0.0.0", "matches"),
            ("1.0", "999999.999999", "ahead"),
            // A listing never holds the likes of these, which read as far as
            // their numbers go.
            ("2147483648.1", "1.0", "ahead"),
            ("garbage", "1.0", "ahead"),
            ("", "1.0", "ahead"),
            ("1.2.x", "1.2", "matches"),
            ("1.2.x", "1.1", "newer"),
            ("1.2.x", "1.3", "ahead"),
        ] {
            let listing = Listing {
                state: State::Listed,
                latest: latest.into(),
            };
            assert_eq!(
                listing.compare(installed),
                json!({"status": status, "latest": latest}),
                "{latest} {installed}"
            );
        }
        for (state, status) in [
            (State::Checking, "checking"),
            (State::Offline, "offline"),
            (State::Invalid, "invalid"),
            (State::Unlisted, "unlisted"),
        ] {
            assert_eq!(
                Listing::from(state).compare("3.2.8.05"),
                json!({"status": status})
            );
        }
    }

    #[test]
    fn what_a_reply_means() {
        let page = format!("{HEADER}{}</html>", body());
        let read = |status, kind: &[u8]| decide(status, kind, page.as_bytes()).state;
        for kind in [
            &b"text/html"[..],
            b"text/html; charset=utf-8",
            b"text/html ; charset=x",
            b"TEXT/Html",
            b"\t text/html \t",
            b"text/html\xa0",
            b"text/html\x85; a=b",
        ] {
            assert_eq!(read(200, kind), State::Listed, "{kind:?}");
        }
        for kind in [
            &b""[..],
            b"application/json",
            b"application/xhtml+xml",
            b"text/htmlx",
            b"text/html,text/plain",
            b";text/html",
            b"text/html\xc2\xa0",
        ] {
            assert_eq!(read(200, kind), State::Invalid, "{kind:?}");
        }
        for status in [201, 202, 203, 204, 206, 299, 300, 301, 304, 399] {
            assert_eq!(read(status, b"text/html"), State::Invalid, "{status}");
        }
        for status in [400, 401, 403, 404, 407, 410, 429, 500, 503, 599, 999] {
            assert_eq!(read(status, b"text/html"), State::Offline, "{status}");
            assert_eq!(read(status, b"text/plain"), State::Offline, "{status}");
        }
        let listing = decide(200, b"text/html", page.as_bytes());
        assert_eq!(listing.latest, "3.2.10.05");
        let other = |body: &str| decide(200, b"text/html", body.as_bytes()).state;
        assert_eq!(other(&format!("{HEADER}</html>")), State::Unlisted);
        assert_eq!(other("<html>Try later</html>"), State::Invalid);
        assert_eq!(other(""), State::Invalid);
    }

    // A libcurl which decodes every coding Qt asked for, as Arch builds it.
    const EVERY: Codings = Codings {
        zstd: true,
        brotli: true,
        zlib: true,
    };

    fn reply(head: &[&[u8]]) -> Reply {
        let mut reply = Reply::to(EVERY);
        for line in head {
            assert!(reply.header(line));
        }
        reply
    }

    #[test]
    fn the_head_of_a_reply() {
        // Only the last head counts, and of its content types the first.
        let read = reply(&[
            b"HTTP/1.1 100 Continue\r\n",
            b"Content-Type: text/plain\r\n",
            b"Content-Encoding: br\r\n",
            b"\r\n",
            b"HTTP/1.1 200 OK\r\n",
            b"content-TYPE:\t text/html; charset=utf-8 \r\n",
            b"Content-Type: text/plain\r\n",
            b"Content-Encoding: GZip\r\n",
            b"X-Content-Type: text/plain\r\n",
            b"\r\n",
        ]);
        assert_eq!(read.kind.as_deref(), Some(&b"text/html; charset=utf-8"[..]));
        assert_eq!(read.coding, b"GZip");
        let empty = reply(&[
            b"HTTP/2 200 \r\n",
            b"content-type:\r\n",
            b"content-type: text/html\r\n",
            b"content-encoding: gzip\r\n",
            b"content-encoding: br\r\n",
        ]);
        assert_eq!(empty.kind.as_deref(), Some(&b""[..]));
        assert_eq!(empty.coding, b"gzip, br");
        assert!(reply(&[b"HTTP/1.1 200 OK\r\n", b"\r\n"]).kind.is_none());
        for coding in [
            "", "zstd", "br", "gzip", "deflate", "GZIP", "identity", "none",
        ] {
            assert!(!foreign(coding.as_bytes(), EVERY), "{coding}");
        }
        for coding in [
            "x-gzip",
            "compress",
            "gzip, br",
            "gzip, gzip",
            "gzip,identity",
        ] {
            assert!(foreign(coding.as_bytes(), EVERY), "{coding}");
        }
    }

    #[test]
    fn only_codings_this_build_decodes_are_asked_for() {
        assert_eq!(
            accepted(EVERY).as_deref(),
            Some("Accept-Encoding: zstd, br, gzip, deflate")
        );
        let plain = Codings {
            zlib: true,
            ..Codings::default()
        };
        assert_eq!(
            accepted(plain).as_deref(),
            Some("Accept-Encoding: gzip, deflate")
        );
        assert_eq!(accepted(Codings::default()), None);
        // A reply in a coding which was not asked for is read as Qt read
        // one: as it came, which is no listing.
        for coding in ["br", "zstd"] {
            assert!(foreign(coding.as_bytes(), plain), "{coding}");
        }
        assert!(!foreign(b"gzip", plain) && !foreign(b"identity", Codings::default()));
        let mut other = Reply::to(plain);
        assert!(other.header(b"HTTP/2 200 \r\n") && other.header(b"content-encoding: br\r\n"));
        assert!(matches!(other.write(b"\x8b\x00\x80"), Ok(3)) && other.body.is_empty());
        // A new head starts over without forgetting what was asked for.
        assert!(other.header(b"HTTP/2 200 \r\n"));
        assert_eq!(other.asked, plain);
        // Without TLS every check would end as offline at once.
        assert!(Version::get().feature_ssl());
        assert_ne!(Codings::here(), Codings::default());
    }

    #[test]
    fn the_body_of_a_reply() {
        let half = vec![b' '; MAX_BYTES / 2];
        let mut kept = reply(&[b"HTTP/1.1 200 OK\r\n", b"\r\n"]);
        for _ in 0..2 {
            assert!(matches!(kept.write(&half), Ok(size) if size == half.len()));
        }
        assert_eq!(kept.body.len(), MAX_BYTES);
        // One byte past the limit is refused, which fails the transfer.
        assert!(matches!(kept.write(b" "), Ok(0)));
        assert!(kept.progress(0.0, 2.0 * MAX_BYTES as f64, 0.0, 0.0));
        // What follows a body is not its head.
        assert!(kept.header(b"Content-Type: text/html\r\n"));
        assert!(kept.header(b"Content-Encoding: x-gzip\r\n"));
        assert!(kept.kind.is_none() && kept.coding.is_empty());

        let mut other = reply(&[b"HTTP/1.1 200 OK\r\n", b"Content-Encoding: x-gzip\r\n"]);
        assert!(matches!(other.write(&half), Ok(size) if size == half.len()));
        assert!(other.body.is_empty());
        assert!(other.progress(0.0, MAX_BYTES as f64, 0.0, 0.0));
        assert!(!other.progress(0.0, MAX_BYTES as f64 + 1.0, 0.0, 0.0));
    }

    #[test]
    fn nothing_but_https() {
        // Refused before anything is opened, here or on a network.
        let mut easy = Easy2::new(Reply::to(EVERY));
        easy.url("file:///dev/null").unwrap();
        assert!(secure(&mut easy));
        assert!(
            easy.perform()
                .is_err_and(|error| error.is_unsupported_protocol())
        );
    }
}
