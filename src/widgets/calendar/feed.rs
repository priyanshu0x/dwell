//! Fetching an ICS feed and keeping the last good copy on disk.
//!
//! The URL is a secret (Google's "secret address" and Outlook's published
//! links carry a private token), so it never appears in a message, the
//! cache file or a log: failures are described in fixed words, and the cache
//! names its source by a one-way fingerprint.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime};

pub const CACHE_FILE: &str = "calendar-cache.json";
/// Busy shared calendars run to a few MB; anything far beyond is not a feed
/// a tile should parse.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const USER_AGENT: &str = "Dwell/1.0 (calendar)";

/// What went wrong at the transport level, without the URL.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transport {
    Timeout,
    NoHost,
    Unreachable,
    Tls,
    BadAddress,
    TooLarge,
    /// The server redirected to a plain `http://` address.
    Insecure,
}

/// One GET: `(status, body)`. Behind a trait so every path is testable.
pub trait Http: Send + Sync {
    fn get(&self, url: &str) -> Result<(u16, Vec<u8>), Transport>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The link itself is wrong: bad scheme, refused, gone, not a calendar.
    /// Retrying won't help until the user changes it.
    Rejected(String),
    /// Network down, timeouts, server trouble. Retrying helps.
    Offline(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::Rejected(message) | Failure::Offline(message) => message,
        }
    }
}

/// Why an `http://` link is refused. The notice matches on it to explain
/// the fix instead of suggesting the link was mistyped.
pub const INSECURE: &str = "The calendar link starts with http://, which would send its private address unencrypted";

/// `webcal://` (what "subscribe" buttons hand out) is HTTPS underneath.
/// Plain `http://` is refused: the link carries a private token. Other
/// schemes are refused too, so a pasted `file://` can't read disks.
pub fn normalize(url: &str) -> Result<String, Failure> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") {
        return Err(Failure::Rejected(INSECURE.into()));
    }
    let rest = ["webcals://", "webcal://", "https://"].iter().find_map(|scheme| lower.starts_with(scheme).then(|| &url[scheme.len()..]));
    match rest {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => Err(Failure::Rejected("The calendar link has no server name".into())),
        Some(rest) => Ok(format!("https://{rest}")),
        None => Err(Failure::Rejected("The calendar link must start with https:// or webcal://".into())),
    }
}

/// A stable, one-way name for the feed, so the cache can tell whether it
/// belongs to the configured URL without storing it (FNV-1a, 64-bit).
pub fn fingerprint(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in "dwell-calendar:".bytes().chain(url.trim().bytes()) {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Fetches and checks the feed; the body is returned only if it is a
/// calendar.
pub fn fetch(http: &dyn Http, url: &str) -> Result<Vec<u8>, Failure> {
    let url = normalize(url)?;
    let (status, body) = http.get(&url).map_err(|problem| match problem {
        Transport::Timeout => Failure::Offline("The calendar server didn't answer in time".into()),
        Transport::NoHost => Failure::Offline("Can't find the calendar server (no network, or a mistyped link)".into()),
        Transport::Unreachable => Failure::Offline("Can't reach the calendar server".into()),
        Transport::Tls => Failure::Offline("Couldn't open a secure connection to the calendar server".into()),
        Transport::BadAddress => Failure::Rejected("The calendar link isn't a valid web address".into()),
        Transport::TooLarge => Failure::Rejected(format!("The feed is larger than {} MB", MAX_BYTES / 1024 / 1024)),
        Transport::Insecure => Failure::Rejected("The calendar server redirected to an unencrypted http:// address".into()),
    })?;
    match status {
        200..=299 => {}
        401 | 403 => return Err(Failure::Rejected(format!("The calendar server refused the link (HTTP {status})"))),
        404 | 410 => return Err(Failure::Rejected(format!("The calendar server doesn't know this link (HTTP {status})"))),
        408 | 429 | 500..=599 => return Err(Failure::Offline(format!("The calendar server is having trouble (HTTP {status})"))),
        _ => return Err(Failure::Rejected(format!("The calendar server answered HTTP {status}"))),
    }
    // A sign-in page or an error page comes back as 200 too.
    let head = String::from_utf8_lossy(&body[..body.len().min(4096)]).to_ascii_uppercase();
    if !head.contains("BEGIN:VCALENDAR") {
        return Err(Failure::Rejected("The link doesn't return a calendar (.ics) feed".into()));
    }
    Ok(body)
}

/// ureq through `crate::net`, like every widget.
pub struct Ureq {
    agent: ureq::Agent,
}

impl Ureq {
    pub fn new() -> Ureq {
        let agent = crate::net::agent_config()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            // Redirects too: the token must never leave over plain HTTP.
            .https_only(true)
            .build()
            .into();
        Ureq { agent }
    }
}

impl Http for Ureq {
    fn get(&self, url: &str) -> Result<(u16, Vec<u8>), Transport> {
        // ureq's own errors can quote the URL; only the kind leaves here.
        let classify = |error: ureq::Error| match error {
            ureq::Error::Timeout(_) => Transport::Timeout,
            ureq::Error::BodyExceedsLimit(_) => Transport::TooLarge,
            ureq::Error::HostNotFound => Transport::NoHost,
            ureq::Error::Tls(_) | ureq::Error::TlsRequired | ureq::Error::NativeTls(_) => Transport::Tls,
            ureq::Error::BadUri(_) | ureq::Error::Http(_) => Transport::BadAddress,
            ureq::Error::RequireHttpsOnly(_) => Transport::Insecure,
            _ => Transport::Unreachable,
        };
        let mut response = self.agent.get(url).call().map_err(classify)?;
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(MAX_BYTES).read_to_vec().map_err(classify)?;
        Ok((status, body))
    }
}

/// The last good feed: shown at once on the next launch and while offline.
/// Holds the unfolded text (valid UTF-8), never the URL.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cache {
    pub source: String,
    pub fetched_at: SystemTime,
    pub ics: String,
}

pub fn load_cache(data_dir: &Path, source: &str) -> Option<Cache> {
    let text = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    let cache: Cache = serde_json::from_str(&text).ok()?;
    (cache.source == source).then_some(cache)
}

/// Best effort: losing it only costs a loading state next launch.
pub fn save_cache(data_dir: &Path, cache: &Cache) {
    if let Ok(text) = serde_json::to_string(cache) {
        let _ = crate::settings::store::write_atomic(&data_dir.join(CACHE_FILE), &text);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Replays canned replies and records the URLs asked for.
    pub struct Script {
        replies: Mutex<Vec<Result<(u16, Vec<u8>), Transport>>>,
        pub asked: Mutex<Vec<String>>,
    }

    impl Script {
        pub fn new(replies: Vec<Result<(u16, &str), Transport>>) -> Script {
            let replies = replies.into_iter().rev().map(|reply| reply.map(|(status, body)| (status, body.as_bytes().to_vec()))).collect();
            Script { replies: Mutex::new(replies), asked: Mutex::default() }
        }
    }

    impl Http for Script {
        fn get(&self, url: &str) -> Result<(u16, Vec<u8>), Transport> {
            self.asked.lock().unwrap().push(url.to_string());
            self.replies.lock().unwrap().pop().expect("an unexpected extra request")
        }
    }

    const URL: &str = "https://calendar.example.invalid/private-made-up-token/basic.ics";

    #[test]
    fn urls_are_normalised_and_unsafe_schemes_refused() {
        assert_eq!(normalize("webcal://cal.example.invalid/x.ics").unwrap(), "https://cal.example.invalid/x.ics");
        assert_eq!(normalize(" WEBCALS://cal.example.invalid/x ").unwrap(), "https://cal.example.invalid/x");
        for bad in ["file:///C:/Windows/win.ini", "ftp://x/y", "calendar.example.invalid/x.ics", "https://", "https:///path"] {
            assert!(matches!(normalize(bad), Err(Failure::Rejected(_))), "{bad}");
        }
    }

    #[test]
    fn plain_http_links_are_refused_without_a_request() {
        for insecure in ["http://calendar.example.invalid/private-made-up-token/basic.ics", " HTTP://calendar.example.invalid/x "] {
            assert_eq!(normalize(insecure), Err(Failure::Rejected(INSECURE.into())), "{insecure}");
            let script = Script::new(vec![]);
            let failure = fetch(&script, insecure).unwrap_err();
            assert!(script.asked.lock().unwrap().is_empty());
            assert!(failure.message().contains("http://") && !failure.message().contains("example.invalid"));
        }
        // A server bouncing an HTTPS link to plain HTTP is refused too.
        let failure = fetch(&Script::new(vec![Err(Transport::Insecure)]), URL).unwrap_err();
        assert!(matches!(failure, Failure::Rejected(_)) && !failure.message().contains("example.invalid"));
    }

    #[test]
    fn fingerprints_are_stable_and_hide_the_url() {
        let print = fingerprint(URL);
        assert_eq!(print, fingerprint(&format!("  {URL} ")));
        assert_ne!(print, fingerprint("https://calendar.example.invalid/other.ics"));
        assert_eq!(print.len(), 16);
        assert!(!print.contains("private"));
    }

    #[test]
    fn replies_are_classified_without_the_url() {
        let run = |reply: Result<(u16, &str), Transport>| fetch(&Script::new(vec![reply]), URL);
        assert!(run(Ok((200, "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"))).is_ok());
        let failures = [
            run(Ok((404, ""))).unwrap_err(),
            run(Ok((403, ""))).unwrap_err(),
            run(Ok((200, "<!doctype html><title>Sign in</title>"))).unwrap_err(),
            run(Ok((503, ""))).unwrap_err(),
            run(Err(Transport::Timeout)).unwrap_err(),
            run(Err(Transport::Unreachable)).unwrap_err(),
            run(Err(Transport::TooLarge)).unwrap_err(),
            fetch(&Script::new(vec![]), "file:///etc/passwd").unwrap_err(),
        ];
        let kinds: Vec<bool> = failures.iter().map(|failure| matches!(failure, Failure::Rejected(_))).collect();
        assert_eq!(kinds, [true, true, true, false, false, false, true, true]);
        for failure in &failures {
            assert!(!failure.message().contains("example.invalid") && !failure.message().contains("token"), "{failure:?}");
        }
        // webcal links are fetched over HTTPS.
        let script = Script::new(vec![Ok((200, "BEGIN:VCALENDAR"))]);
        fetch(&script, "webcal://calendar.example.invalid/a.ics").unwrap();
        assert_eq!(script.asked.lock().unwrap()[0], "https://calendar.example.invalid/a.ics");
    }

    /// Fetches DWELL_TEST_URL through the real HTTP stack and prints only
    /// the outcome's kind: `cargo test -- --ignored real_fetch`.
    #[test]
    #[ignore]
    fn real_fetch() {
        let url = normalize(&std::env::var("DWELL_TEST_URL").expect("DWELL_TEST_URL")).unwrap();
        let agent = Ureq::new().agent;
        let outcome = match agent.get(&url).call() {
            Ok(mut response) => {
                let status = response.status().as_u16();
                match response.body_mut().with_config().limit(MAX_BYTES).read_to_vec() {
                    Ok(body) => format!("HTTP {status}, {} bytes", body.len()),
                    Err(error) => format!("HTTP {status}, body error {}", variant(&error)),
                }
            }
            Err(ureq::Error::NativeTls(tls)) => format!("request error NativeTls: {tls}"),
            Err(error) => format!("request error {}", variant(&error)),
        };
        println!("real fetch: {outcome}");
    }

    /// The error's variant only; some carry the URL.
    fn variant(error: &ureq::Error) -> String {
        let debug = format!("{error:?}");
        debug.split(['(', ' ', '{']).next().unwrap_or_default().to_string()
    }

    #[test]
    fn the_cache_belongs_to_one_feed_and_never_holds_the_url() {
        let dir = std::env::temp_dir().join(format!("dwell-calendar-feed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = Cache { source: fingerprint(URL), fetched_at: SystemTime::now(), ics: "BEGIN:VCALENDAR".into() };
        save_cache(&dir, &cache);
        let written = std::fs::read_to_string(dir.join(CACHE_FILE)).unwrap();
        assert!(!written.contains("example.invalid") && !written.contains("token"));
        assert!(load_cache(&dir, &fingerprint(URL)).is_some());
        assert!(load_cache(&dir, &fingerprint("https://calendar.example.invalid/other.ics")).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
