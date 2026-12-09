//! Reading GitHub's release API: the newest release newer than this build,
//! with its exe and signature assets. Shapes per the REST docs
//! (`GET /repos/{owner}/{repo}/releases/latest` and `/releases`).

use super::version::Version;
use serde_json::Value;

/// owner/repo of the project's GitHub repository: the one place it is named.
pub const REPOSITORY: &str = "priyanshu0x/dwell";
pub const API: &str = "https://api.github.com";
/// The release's program for this system ends with this; its signature is
/// the same name + `.sig`. A system with no entry here is never offered
/// anything (the suffix matches no asset).
pub const EXE_SUFFIX: &str = if cfg!(all(windows, target_arch = "x86_64")) {
    "-windows-x64.exe"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "-linux-x64"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "-linux-arm64"
} else {
    "-no-release-for-this-system"
};
const NOTES_MAX: usize = 280;

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: Version,
    pub tag: String,
    /// Plain text, capped; never markup.
    pub notes: String,
    pub exe_name: String,
    pub exe_url: String,
    pub exe_size: u64,
    pub sig_url: String,
}

/// The URL to ask: only the latest stable release, or the recent list
/// when pre-releases are wanted (`latest` never returns those).
pub fn releases_url(base: &str, prerelease: bool) -> String {
    let base = base.trim_end_matches('/');
    if prerelease {
        format!("{base}/repos/{REPOSITORY}/releases?per_page=10")
    } else {
        format!("{base}/repos/{REPOSITORY}/releases/latest")
    }
}

/// The best release in an API answer (one release or a list) that is
/// newer than `current`. Ok(None): up to date.
pub fn pick(json: &Value, current: &Version, prerelease: bool) -> Result<Option<Offer>, String> {
    let releases: Vec<&Value> = match json {
        Value::Array(list) => list.iter().collect(),
        Value::Object(_) => vec![json],
        _ => return Err("GitHub's answer is not a release".into()),
    };
    let mut best: Option<Offer> = None;
    for release in releases {
        if release.get("draft").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let tag = release.get("tag_name").and_then(Value::as_str).unwrap_or_default();
        let Some(version) = Version::parse(tag) else {
            continue;
        };
        let marked_pre = release.get("prerelease").and_then(Value::as_bool) == Some(true);
        if (marked_pre || version.is_prerelease()) && !prerelease {
            continue;
        }
        if version <= *current || best.as_ref().is_some_and(|best| best.version >= version) {
            continue;
        }
        let assets: Vec<&Value> = release.get("assets").and_then(Value::as_array).map(|list| list.iter().collect()).unwrap_or_default();
        let named = |name: &str| assets.iter().find(|asset| asset.get("name").and_then(Value::as_str) == Some(name)).copied();
        let Some(exe) = assets.iter().find(|asset| asset.get("name").and_then(Value::as_str).is_some_and(|name| name.ends_with(EXE_SUFFIX))) else {
            continue;
        };
        let exe_name = exe.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let Some(sig) = named(&format!("{exe_name}.sig")) else {
            continue;
        };
        let url = |asset: &Value| asset.get("browser_download_url").and_then(Value::as_str).unwrap_or_default().to_string();
        best = Some(Offer {
            tag: tag.to_string(),
            notes: plain_notes(release.get("body").and_then(Value::as_str).unwrap_or_default()),
            exe_url: url(exe),
            exe_size: exe.get("size").and_then(Value::as_u64).unwrap_or(0),
            sig_url: url(sig),
            exe_name,
            version,
        });
    }
    Ok(best)
}

/// Release notes as one plain line: markup characters, links' targets and
/// control characters dropped, whitespace collapsed, capped.
pub fn plain_notes(body: &str) -> String {
    let mut text = String::new();
    for line in body.lines() {
        let line = line.trim().trim_start_matches(['#', '>', '-', '*', '+']).trim();
        if line.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str(" · ");
        }
        // [label](target) keeps the label.
        let mut rest = line;
        while let Some(open) = rest.find("](") {
            let Some(close) = rest[open..].find(')') else { break };
            text.push_str(&rest[..open]);
            rest = &rest[open + close + 1..];
        }
        text.push_str(rest);
    }
    let cleaned: String = text.chars().filter(|c| !matches!(c, '`' | '*' | '_' | '[' | ']' | '<' | '>')).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::custom::runner::clip(&collapsed, NOTES_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, pre: bool) -> Value {
        let name = format!("dwell-{}{EXE_SUFFIX}", tag.trim_start_matches('v'));
        json!({
            "tag_name": tag, "draft": false, "prerelease": pre, "body": "## What's new\n- **Faster** start\n- See [the docs](https://x/y)",
            "assets": [
                { "name": name, "size": 100, "browser_download_url": format!("https://example.invalid/{name}") },
                { "name": format!("{name}.sig"), "size": 1, "browser_download_url": format!("https://example.invalid/{name}.sig") }
            ]
        })
    }

    fn current() -> Version {
        Version::parse("0.1.0").unwrap()
    }

    #[test]
    fn the_newest_stable_release_is_offered() {
        let list = json!([release("v0.3.0-rc.1", true), release("v0.2.0", false), release("v0.1.5", false)]);
        let offer = pick(&list, &current(), false).unwrap().unwrap();
        assert_eq!(offer.version.to_string(), "0.2.0");
        assert_eq!(offer.exe_name, format!("dwell-0.2.0{EXE_SUFFIX}"));
        assert!(offer.sig_url.ends_with(&format!("{EXE_SUFFIX}.sig")));
        assert_eq!(offer.notes, "What's new · Faster start · See the docs");
        let with_pre = pick(&list, &current(), true).unwrap().unwrap();
        assert_eq!(with_pre.version.to_string(), "0.3.0-rc.1");
    }

    #[test]
    fn same_older_unsigned_and_draft_releases_are_not_offered() {
        assert_eq!(pick(&release("v0.1.0", false), &current(), false).unwrap(), None);
        assert_eq!(pick(&release("v0.0.9", false), &current(), false).unwrap(), None);
        let mut unsigned = release("v0.2.0", false);
        unsigned["assets"].as_array_mut().unwrap().pop();
        assert_eq!(pick(&unsigned, &current(), false).unwrap(), None);
        let mut draft = release("v0.2.0", false);
        draft["draft"] = json!(true);
        assert_eq!(pick(&draft, &current(), false).unwrap(), None);
        assert_eq!(pick(&release("nightly", false), &current(), false).unwrap(), None);
        assert!(pick(&json!("x"), &current(), false).is_err());
    }

    #[test]
    fn notes_are_plain_and_capped() {
        let long = format!("<script>x</script> {}", "word ".repeat(200));
        let notes = plain_notes(&long);
        assert!(!notes.contains('<') && notes.chars().count() <= NOTES_MAX + 1, "{notes}");
    }

    #[test]
    fn urls_point_at_this_repository() {
        assert_eq!(releases_url(API, false), "https://api.github.com/repos/priyanshu0x/dwell/releases/latest");
        assert!(releases_url("http://127.0.0.1:9/", true).starts_with("http://127.0.0.1:9/repos/"));
    }
}
