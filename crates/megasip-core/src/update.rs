//! Is there a newer MegaSIP? Asks GitHub for the latest release of tmcqueen/megasip and
//! compares its tag with this build's version. It only tells: the release page is where
//! the .deb, .rpm, tarball and Windows zip are, and installing stays with the person.

use serde::Serialize;
use std::time::Duration;

/// This build's version, from Cargo.toml at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where people get MegaSIP.
pub const PROJECT_URL: &str = "https://github.com/tmcqueen/megasip";
pub const RELEASES_URL: &str = "https://github.com/tmcqueen/megasip/releases";
const LATEST_API: &str = "https://api.github.com/repos/tmcqueen/megasip/releases/latest";

/// What a check found, as the UI shows it (camelCase JSON).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// "current" | "available" | "error"
    pub state: String,
    /// The latest release's version without the leading v ("" on an error).
    pub latest: String,
    /// The release page to send people to.
    pub url: String,
    /// Why the check failed ("" unless state is "error").
    pub error: String,
}

/// Ask GitHub, then compare. Blocks for up to about 10 seconds, so call it off the UI
/// thread.
pub fn check() -> Outcome {
    match fetch_latest() {
        Ok((tag, url)) => outcome_for(VERSION, &tag, &url),
        Err(e) => Outcome {
            state: "error".into(),
            latest: String::new(),
            url: RELEASES_URL.into(),
            error: e,
        },
    }
}

/// The outcome of comparing `current` with the latest release's `tag` (v0.9.0 or V0.9.0).
pub fn outcome_for(current: &str, tag: &str, url: &str) -> Outcome {
    let latest = strip_v(tag).to_string();
    let url = if url.starts_with("https://github.com/") {
        url.to_string()
    } else {
        RELEASES_URL.to_string()
    };
    match (parse(current), parse(&latest)) {
        (Some(cur), Some(new)) => Outcome {
            state: if new > cur { "available" } else { "current" }.into(),
            latest,
            url,
            error: String::new(),
        },
        _ => Outcome {
            state: "error".into(),
            latest,
            url,
            error: format!("couldn't read the release's version ({tag})"),
        },
    }
}

fn strip_v(tag: &str) -> &str {
    let t = tag.trim();
    t.strip_prefix(['v', 'V']).unwrap_or(t)
}

/// A version to compare: major, minor, patch, then a release sorts after its pre-releases
/// (0.9.0-rc1 < 0.9.0). Pre-releases compare by their text. Build metadata is ignored.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: [u64; 3],
    release: bool,
    pre: String,
}

fn parse(v: &str) -> Option<Version> {
    let v = strip_v(v);
    let v = v.split('+').next().unwrap_or(v);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (v, String::new()),
    };
    let mut numbers = [0u64; 3];
    let mut parts = core.split('.');
    for (i, n) in numbers.iter_mut().enumerate() {
        match parts.next() {
            Some(p) => *n = p.parse().ok()?,
            // "1" and "1.2" are fine; an empty version isn't.
            None if i > 0 => break,
            None => return None,
        }
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        numbers,
        release: pre.is_empty(),
        pre,
    })
}

/// The latest release's tag and page. GitHub's "latest" skips drafts and pre-releases.
fn fetch_latest() -> Result<(String, String), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent(&format!("MegaSIP/{VERSION}"))
        .try_proxy_from_env(true)
        .build();
    let resp = agent
        .get(LATEST_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => "no releases published yet".to_string(),
            ureq::Error::Status(403 | 429, _) => {
                "GitHub is limiting requests right now; try again later".to_string()
            }
            ureq::Error::Status(code, _) => format!("GitHub answered {code}"),
            ureq::Error::Transport(t) => format!("couldn't reach GitHub ({})", t.kind()),
        })?;
    let body: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("couldn't read GitHub's answer ({e})"))?;
    let tag = body["tag_name"]
        .as_str()
        .ok_or("GitHub's answer had no release tag")?
        .to_string();
    let url = body["html_url"]
        .as_str()
        .unwrap_or(RELEASES_URL)
        .to_string();
    Ok((tag, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://github.com/tmcqueen/megasip/releases/tag/v0.9.0";

    #[test]
    fn newer_release_is_available() {
        let o = outcome_for("0.8.0", "v0.9.0", PAGE);
        assert_eq!(o.state, "available");
        assert_eq!(o.latest, "0.9.0");
        assert_eq!(o.url, PAGE);
    }

    #[test]
    fn same_or_older_release_is_current() {
        assert_eq!(outcome_for("0.9.0", "v0.9.0", PAGE).state, "current");
        assert_eq!(outcome_for("0.10.0", "v0.9.3", PAGE).state, "current");
    }

    #[test]
    fn compares_numbers_not_text() {
        assert_eq!(outcome_for("0.9.0", "v0.10.0", PAGE).state, "available");
        assert_eq!(outcome_for("0.9.9", "0.9.10", PAGE).state, "available");
        assert_eq!(outcome_for("1.0.0", "v0.99.0", PAGE).state, "current");
    }

    #[test]
    fn uppercase_v_tags_count() {
        // v0.5.1 was once tagged V0.5.1.
        assert_eq!(outcome_for("0.5.0", "V0.5.1", PAGE).state, "available");
    }

    #[test]
    fn release_is_newer_than_its_prerelease() {
        assert_eq!(outcome_for("0.9.0-rc1", "v0.9.0", PAGE).state, "available");
        assert_eq!(outcome_for("0.9.0", "v0.9.0-rc1", PAGE).state, "current");
    }

    #[test]
    fn short_versions_parse() {
        assert_eq!(outcome_for("0.9.0", "v1", PAGE).state, "available");
        assert_eq!(outcome_for("1.2.0", "v1.2", PAGE).state, "current");
    }

    #[test]
    fn unreadable_tag_is_an_error() {
        let o = outcome_for("0.9.0", "nightly", PAGE);
        assert_eq!(o.state, "error");
        assert!(!o.error.is_empty());
        assert_eq!(outcome_for("0.9.0", "", PAGE).state, "error");
        assert_eq!(outcome_for("0.9.0", "v1.2.3.4", PAGE).state, "error");
    }

    #[test]
    fn only_github_pages_are_linked() {
        let o = outcome_for("0.8.0", "v0.9.0", "https://evil.example/x");
        assert_eq!(o.url, RELEASES_URL);
    }

    /// Asks GitHub for real: `cargo test -p megasip-core live_check -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_check() {
        let o = check();
        println!("{o:?}");
        assert_ne!(o.state, "error", "{}", o.error);
    }

    #[test]
    fn this_build_has_a_readable_version() {
        assert!(parse(VERSION).is_some());
    }
}
