//! Verification gate for low-trust listing sources (`fruitsbasket`).
//!
//! Fruitsbasket (`fruitsbasket.kr/contest`) is a listing-only aggregator: its detail pages link an
//! "official homepage" that is usually just the organizer's domain root (for example
//! `https://www.samsung.com/sec`), and the contest is sometimes not found on the organizer's site
//! at all. A contest listed only there is an `[미검증 후보]`: it is held instead of entering the
//! gate queue as `discovered`, and `ach gate` refuses a `pass` until either a specific official
//! notice URL or two independent sources confirm it.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::sources::common::{Url, re};
use crate::text;

/// Prefix of a note or history entry marking a listing that is not confirmed yet.
pub const UNVERIFIED: &str = "[미검증 후보]";

/// Sources that need the verification gate before a gate `pass`.
pub const LOW_TRUST: &[&str] = &["fruitsbasket"];

/// Whether `source` is a listing-only source that needs official or cross-source confirmation.
pub fn is_low_trust(source: &str) -> bool {
    LOW_TRUST.contains(&source)
}

/// Path segments that are a site's landing page rather than a notice (`/sec`, `/index.do`).
static ROOT_SEGMENT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:sec|kor|ko|kr|en|eng|home|main|index|default|portal|web|site|about|company)(?:\.(?:html?|do|jsp|php|asp|aspx))?$",
    )
});

fn is_aggregator(host: &str) -> bool {
    let host = host.trim_start_matches("www.");
    host == "fruitsbasket.kr" || host.ends_with(".fruitsbasket.kr")
}

/// The host that tells two sources apart: registrable domain, lowercase (`www.` and subdomains
/// such as `news.` collapse to one source).
fn host_key(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim());
    let host = parsed.host();
    if host.is_empty() {
        return None;
    }
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return Some(host.to_string());
    }
    if labels[n - 1] == "kr"
        && matches!(labels[n - 2], "co" | "go" | "or" | "ac" | "ne" | "re" | "pe" | "ms" | "es" | "sc")
    {
        return Some(labels[n - 3..].join("."));
    }
    Some(labels[n - 2..].join("."))
}

/// Whether `url` is only a site root or generic landing page instead of a specific notice.
///
/// `https://www.samsung.com/sec` and `https://www.kisa.or.kr` are generic; a specific path
/// (`https://contest.go.kr/notice/9`) or a query on the root (`https://www.wevity.com/?ix=1`) is
/// not. A URL that is not a web address, or is on the aggregator itself, is never an official notice.
pub fn is_generic_home(url: &str) -> bool {
    let url = url.trim();
    if !text::is_web_url(url) {
        return true;
    }
    let parsed = Url::parse(url);
    let host = parsed.host();
    if host.is_empty() || is_aggregator(&host) {
        return true;
    }
    let path = parsed.path.trim_matches('/').to_ascii_lowercase();
    if path.is_empty() {
        return parsed.query.trim().is_empty();
    }
    !path.contains('/') && ROOT_SEGMENT.is_match(&path)
}

/// A specific official notice URL: a real page on the organizer's site, not the aggregator and not
/// a domain-root landing page such as `https://www.samsung.com/sec`.
pub fn is_specific_notice(url: &str) -> bool {
    text::is_web_url(url.trim()) && !is_generic_home(url)
}

/// Distinct hosts that can confirm a contest: web URLs on hosts other than the aggregator that
/// point somewhere more specific than a domain root.
pub fn independent_sources<'a>(urls: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    urls.into_iter()
        .map(str::trim)
        .filter(|url| !url.is_empty() && text::is_web_url(url) && !is_generic_home(url))
        .filter_map(host_key)
        .filter(|host| !is_aggregator(host))
        .collect()
}

/// Why a gate `pass` is refused for a low-trust entry; an empty list means it is confirmed.
///
/// Confirmed when `official_url` is a specific official notice, or when the entry's URLs together
/// with `extra` (the gate record's `cross_verified` list) give two independent sources.
pub fn gate_block(source: &str, official_url: Option<&str>, extra: &[&str]) -> Vec<String> {
    if !is_low_trust(source) {
        return Vec::new();
    }
    let official = official_url.map(str::trim).filter(|url| !url.is_empty());
    if official.is_some_and(is_specific_notice) {
        return Vec::new();
    }
    let hosts = independent_sources(extra.iter().copied().chain(official));
    if hosts.len() >= 2 {
        return Vec::new();
    }
    let mut problems = Vec::new();
    match official {
        Some(url) => problems.push(format!("공식 홈페이지가 도메인 루트 수준이다: {url}")),
        None => problems.push("공식 공고 원문 URL이 없다".to_string()),
    }
    problems.push(format!("독립 출처가 {}곳뿐이다(2곳 이상 교차 확인 필요)", hosts.len()));
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_roots_are_not_specific_notices() {
        for generic in [
            "https://www.samsung.com/sec",
            "https://www.samsung.com",
            "https://www.samsung.com/",
            "https://www.kisa.or.kr",
            "https://www.kisa.or.kr/index.do",
            "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge",
            "not a url",
            "",
        ] {
            assert!(is_generic_home(generic), "{generic}");
            assert!(!is_specific_notice(generic), "{generic}");
        }
        for specific in [
            "https://www.samsung.com/sec/opensource-ai-challenge",
            "https://contest.go.kr/notice/9",
            "https://www.wevity.com/?c=find&ix=111674",
            "https://www.kisa.or.kr/notice/2027-01",
        ] {
            assert!(!is_generic_home(specific), "{specific}");
            assert!(is_specific_notice(specific), "{specific}");
        }
    }

    #[test]
    fn independent_sources_count_distinct_confirmed_hosts() {
        let hosts = independent_sources([
            "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge",
            "https://www.samsung.com/sec",
            "https://www.linkareer.com/activity/1",
            "https://linkareer.com/activity/2",
            "https://www.wevity.com/?c=find&ix=111674",
        ]);
        assert_eq!(hosts.into_iter().collect::<Vec<_>>(), vec!["linkareer.com".to_string(), "wevity.com".to_string()]);
        // Two pages of one organizer (subdomains included) are still one source.
        let one = independent_sources(["https://news.samsung.com/notice/1", "https://www.samsung.com/sec/opensource"]);
        assert_eq!(one.into_iter().collect::<Vec<_>>(), vec!["samsung.com".to_string()]);
        let korean = independent_sources(["https://www.kisa.or.kr/notice/1", "https://kisa.or.kr/notice/2"]);
        assert_eq!(korean.len(), 1);
    }

    #[test]
    fn samsung_challenge_is_blocked_without_official_notice_or_two_sources() {
        let fruit = "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge";
        let root = Some("https://www.samsung.com/sec");
        // Only fruitsbasket's own URL and a domain-root link: blocked on both counts.
        assert_eq!(gate_block("fruitsbasket", root, &[fruit]).len(), 2);
        assert_eq!(gate_block("fruitsbasket", None, &[fruit]).len(), 2);
        // One other source plus the domain-root link is still one confirmed source.
        let one = gate_block("fruitsbasket", root, &[fruit, "https://www.linkareer.com/activity/1"]);
        assert_eq!(one.len(), 2);
        assert!(one.iter().any(|p| p.contains("1곳")), "{one:?}");
    }

    #[test]
    fn pass_is_allowed_with_specific_notice_or_two_independent_sources() {
        let fruit = "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge";
        assert!(
            gate_block("fruitsbasket", Some("https://www.samsung.com/sec/opensource-ai-challenge"), &[fruit])
                .is_empty()
        );
        assert!(
            gate_block(
                "fruitsbasket",
                None,
                &[fruit, "https://www.linkareer.com/activity/1", "https://www.wevity.com/?c=find&ix=111674"]
            )
            .is_empty()
        );
        // Trusted sources never need this gate.
        assert!(gate_block("wevity", None, &[]).is_empty());
        assert!(gate_block("manual", Some("https://www.samsung.com/sec"), &[]).is_empty());
    }
}
