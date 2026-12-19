//! Fruitsbasket (후르츠바스켓) contests. The site is a statically rendered SPA: the `/contest/` HTML
//! carries the whole list, and each detail page has `dt`/`dd` fields including an "공식 홈페이지"
//! link.
//!
//! Fruitsbasket is a listing-only aggregator of uneven reliability: its "official homepage" link is
//! usually the organizer's domain root and the contest is often not on the organizer's site at all.
//! A listing here is therefore only a candidate: `crate::verify` holds it as `[미검증 후보]` at
//! collection and refuses a gate `pass` until a specific official notice or two independent sources
//! confirm it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::Item;
use super::common::{Url, pause, re, text};
use crate::error::{Error, Result};
use crate::text as textutil;
use crate::{http, verify};

pub const NAME: &str = "fruitsbasket";
const LIST_URL: &str = "https://fruitsbasket.kr/contest/";
const DETAIL_BASE: &str = "https://fruitsbasket.kr/contest/contest/";
const NOTE_LIMIT: usize = 120;

pub fn url_key(url: &str) -> Option<String> {
    static SLUG: LazyLock<Regex> = LazyLock::new(|| re(r"^/contest/contest/([a-z0-9-]+)(?:/|$)"));
    let parsed = Url::parse(url.trim());
    let host = parsed.host();
    if host != "fruitsbasket.kr" && host != "www.fruitsbasket.kr" {
        return None;
    }
    SLUG.captures(parsed.path).map(|c| format!("{NAME}:{}", &c[1]))
}

/// Contests on the `/contest/` page:
/// `<li><a href="/contest/contest/{slug}">title</a> · organizer (prize, 마감 YYYY-MM-DD)</li>`.
/// Only the date is on the list, so the deadline is 23:59 KST that day until the detail page is read.
pub fn parse_list(page: &str) -> Vec<Item> {
    static ITEM: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?s)<li>\s*<a href="/contest/contest/([a-z0-9-]+)">(.*?)</a>\s*·\s*(.*?)\s*</li>"#));
    static REST: LazyLock<Regex> = LazyLock::new(|| re(r"^(.*)\s*\(([^()]*),\s*마감\s*(\d{4})-(\d{2})-(\d{2})\)$"));
    let mut rows = Vec::new();
    for block in ITEM.captures_iter(page) {
        let rest = text(&block[3]);
        let Some(parts) = REST.captures(&rest) else { continue };
        let (Ok(year), Ok(month), Ok(day)) =
            (parts[3].parse::<i32>(), parts[4].parse::<u32>(), parts[5].parse::<u32>())
        else {
            continue;
        };
        let prize = parts[2].trim();
        let note = if prize.is_empty() { String::new() } else { format!("상금: {prize}") };
        rows.push(Item {
            entry_id: format!("{NAME}-{}", &block[1]),
            title: text(&block[2]),
            url: format!("{DETAIL_BASE}{}", &block[1]),
            organizer: text(parts.get(1).map_or("", |m| m.as_str())),
            deadline: Some(textutil::end_of_day(year, month, day)),
            categories: Vec::new(),
            note: (!note.is_empty()).then_some(note),
            alt_url: None,
        });
    }
    rows
}

#[derive(Debug, Default, PartialEq)]
pub struct Detail {
    pub deadline: Option<String>,
    pub categories: Vec<String>,
    pub eligibility: String,
    pub prize: String,
    pub method: String,
    pub homepage: String,
}

fn short(fragment: &str) -> String {
    if fragment.chars().count() <= NOTE_LIMIT {
        return fragment.to_string();
    }
    let cut: String = fragment.chars().take(NOTE_LIMIT).collect();
    format!("{}…", cut.trim_end())
}

/// `2027.01.31 (일) 23:59 마감 (결과 발표: …)` → `2027-01-31T23:59+09:00`; a date without a time is
/// 23:59 that day.
fn deadline_from(value: &str) -> Option<String> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})"));
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\([^)]*\))?\s*(오전|오후)?\s*(\d{1,2}):(\d{2})"));
    let date = DATE.captures(value)?;
    let year: i32 = date[1].parse().ok()?;
    let month: u32 = date[2].parse().ok()?;
    let day: u32 = date[3].parse().ok()?;
    let rest = &value[date.get(0)?.end()..];
    let rest = rest.split("마감").next().unwrap_or(rest).trim_start();
    if let Some(clock) = CLOCK.captures(rest) {
        let mut hour: u32 = clock[2].parse().ok()?;
        let minute: u32 = clock[3].parse().ok()?;
        if clock.get(1).map(|m| m.as_str()) == Some("오후") && hour < 12 {
            hour += 12;
        }
        if clock.get(1).map(|m| m.as_str()) == Some("오전") && hour == 12 {
            hour = 0;
        }
        if hour == 24 && minute == 0 {
            return Some(format!("{year:04}-{month:02}-{day:02}T23:59+09:00"));
        }
        if hour < 24 && minute < 60 {
            return Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}+09:00"));
        }
    }
    Some(textutil::end_of_day(year, month, day))
}

/// Exact deadline, categories, eligibility/prize/method and the official homepage link from a
/// detail page's `<dl>` fields. Fails before reading anything useful when the layout changed.
pub fn parse_detail(page: &str) -> Result<Detail> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<dt>(.*?)</dt>\s*<dd>(.*?)</dd>"));
    static HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"href="([^"]+)""#));
    let mut fields = HashMap::new();
    for found in FIELD.captures_iter(page) {
        fields.insert(text(&found[1]), found[2].to_string());
    }
    if fields.is_empty() {
        return Err(Error::msg("후르츠바스켓 상세 페이지에서 항목(dt/dd)을 찾지 못했다"));
    }
    let get = |key: &str| fields.get(key).map(|raw| text(raw)).unwrap_or_default();
    let homepage = fields
        .get("공식 홈페이지")
        .and_then(|raw| HREF.captures(raw))
        .map(|c| textutil::unescape(&c[1]).trim().to_string())
        .unwrap_or_default();
    Ok(Detail {
        deadline: deadline_from(&get("접수 마감 시각")),
        categories: get("응모 분야").split('·').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect(),
        eligibility: short(&get("참가 자격 · 팀 구성")),
        prize: short(&get("시상 규모 · 세후 추정")),
        method: short(&get("접수 방법")),
        homepage,
    })
}

/// Fill a new row from its detail page. A domain-root "official homepage" link stays in the note
/// (marked `[미검증 후보]`) instead of becoming `alt_url`; a specific notice URL becomes `alt_url`.
pub fn apply_detail(row: &mut Item, page: String) -> Result<()> {
    let detail = parse_detail(&page)?;
    let specific = verify::is_specific_notice(&detail.homepage);
    let mut parts: Vec<String> = Vec::new();
    if !detail.eligibility.is_empty() {
        parts.push(format!("참가 자격: {}", detail.eligibility));
    }
    if !detail.prize.is_empty() {
        parts.push(format!("상금: {}", detail.prize));
    }
    if !detail.method.is_empty() {
        parts.push(format!("접수 방법: {}", detail.method));
    }
    if !detail.homepage.is_empty() {
        let root = if specific { "" } else { " (도메인 루트 수준)" };
        parts.push(format!("공식 홈페이지: {}{root}", detail.homepage));
    }
    let body = parts.join(" / ");
    let note = if specific {
        body
    } else if body.is_empty() {
        verify::UNVERIFIED.to_string()
    } else {
        format!("{} {body}", verify::UNVERIFIED)
    };
    if let Some(deadline) = detail.deadline {
        row.deadline = Some(deadline);
    }
    if !detail.categories.is_empty() {
        row.categories = detail.categories;
    }
    row.note = Some(note);
    if specific {
        row.alt_url = Some(detail.homepage);
    }
    Ok(())
}

/// Every contest on the `/contest/` page that has not ended; rows not in `known` open their detail
/// page for the exact deadline and the official homepage link.
pub fn collect(_pages: u32, known: &HashSet<String>) -> Result<Vec<Item>> {
    let now = textutil::now();
    let rows = parse_list(&http::get(LIST_URL)?);
    if rows.is_empty() {
        return Err(Error::msg("후르츠바스켓 목록이 비었다"));
    }
    let mut items = Vec::new();
    for mut row in rows {
        if row.deadline.as_ref().is_some_and(|d| *d < now) {
            continue;
        }
        if !known.contains(&row.entry_id) {
            pause();
            let fetched = http::get(&row.url);
            super::with_detail(&mut row, fetched, apply_detail);
        }
        items.push(row);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"<main><ul>
      <li><a href="/contest/contest/samsung-open-source-ai-challenge">삼성 오픈소스 &amp; 온디바이스 AI 소프트웨어 챌린지</a> · 삼성전자 SW센터 (총상금 1억 원, 마감 2027-01-31)</li>
      <li><a href="/contest/contest/kosaf-student-ambassador">한국장학재단 대학생 홍보대사 · 국가장학 멘토단 모집</a> · 한국장학재단 (교육부 산하) (팀 활동비 · 이사장상, 마감 2026-12-20)</li>
      <li><a href="/contest/cat/it">IT · AI · 데이터 공모전 (6건)</a></li>
    </ul></main>"#;

    const DETAIL: &str = r#"<main><h1>삼성 오픈소스 &amp; 온디바이스 AI 소프트웨어 챌린지</h1><dl>
      <dt>주최 · 주관</dt><dd>삼성전자 SW센터 (대기업 · 금융권)</dd>
      <dt>응모 분야</dt><dd>IT · AI · 데이터</dd>
      <dt>참가 자격 · 팀 구성</dt><dd>전국 대학생 · 대학원생 · 고교생 개발자 (개인 또는 4인 이하 팀)</dd>
      <dt>접수 마감 시각</dt><dd>2027.01.31 (일) 23:59 마감 (결과 발표: 코드 리뷰 심사 2월 → 데모데이 및 시상 3월)</dd>
      <dt>시상 규모 · 세후 추정</dt><dd>총상금 1억 원 / 대상 3,000만 원 (1등 세후 약 2,868만원)</dd>
      <dt>접수 방법</dt><dd>GitHub 저장소 제출 및 공식 홈페이지 접수</dd>
      <dt>공식 홈페이지</dt><dd><a href="https://www.samsung.com/sec">https://www.samsung.com/sec</a></dd>
    </dl></main>"#;

    #[test]
    fn list_reads_slug_title_organizer_prize_and_date() {
        let rows = parse_list(LIST);
        assert_eq!(rows.len(), 2);
        let first = &rows[0];
        assert_eq!(first.entry_id, "fruitsbasket-samsung-open-source-ai-challenge");
        assert_eq!(first.title, "삼성 오픈소스 & 온디바이스 AI 소프트웨어 챌린지");
        assert_eq!(first.url, "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge");
        assert_eq!(first.organizer, "삼성전자 SW센터");
        assert_eq!(first.deadline.as_deref(), Some("2027-01-31T23:59+09:00"));
        assert_eq!(first.note.as_deref(), Some("상금: 총상금 1억 원"));
        let second = &rows[1];
        assert_eq!(second.organizer, "한국장학재단 (교육부 산하)");
        assert_eq!(second.note.as_deref(), Some("상금: 팀 활동비 · 이사장상"));
        assert_eq!(second.deadline.as_deref(), Some("2026-12-20T23:59+09:00"));
    }

    #[test]
    fn detail_deadline_time_and_root_homepage_mark_unverified() {
        let detail = parse_detail(DETAIL).unwrap();
        assert_eq!(detail.deadline.as_deref(), Some("2027-01-31T23:59+09:00"));
        assert_eq!(detail.categories, ["IT", "AI", "데이터"]);
        assert_eq!(detail.homepage, "https://www.samsung.com/sec");
        assert!(detail.eligibility.contains("대학생"));
        let mut row = parse_list(LIST).remove(0);
        apply_detail(&mut row, DETAIL.to_string()).unwrap();
        assert!(row.alt_url.is_none(), "a domain-root homepage is not an official notice URL");
        let note = row.note.unwrap();
        assert!(note.starts_with("[미검증 후보]"), "{note}");
        assert!(note.contains("도메인 루트 수준"), "{note}");
    }

    #[test]
    fn detail_with_specific_notice_url_is_not_marked_unverified() {
        let page = DETAIL.replace("https://www.samsung.com/sec", "https://www.samsung.com/sec/opensource-challenge");
        let mut row = parse_list(LIST).remove(0);
        apply_detail(&mut row, page).unwrap();
        assert_eq!(row.alt_url.as_deref(), Some("https://www.samsung.com/sec/opensource-challenge"));
        assert!(!row.note.unwrap().starts_with("[미검증 후보]"));
    }

    #[test]
    fn deadline_reads_afternoon_and_dates_without_time() {
        assert_eq!(deadline_from("2026.12.05 (토) 오후 3:00 마감"), Some("2026-12-05T15:00+09:00".into()));
        assert_eq!(deadline_from("2026.12.05 (토) 오후 3:30 마감"), Some("2026-12-05T15:30+09:00".into()));
        assert_eq!(deadline_from("2026.12.05 마감"), Some("2026-12-05T23:59+09:00".into()));
        assert_eq!(deadline_from("마감일 없음"), None);
    }

    #[test]
    fn url_key_accepts_detail_pages_only() {
        assert_eq!(
            url_key("https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge").as_deref(),
            Some("fruitsbasket:samsung-open-source-ai-challenge")
        );
        assert_eq!(
            url_key("https://www.fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge/").as_deref(),
            Some("fruitsbasket:samsung-open-source-ai-challenge")
        );
        assert_eq!(url_key("https://fruitsbasket.kr/contest/"), None);
        assert_eq!(url_key("https://fruitsbasket.kr/contest/cat/it"), None);
        assert_eq!(url_key("https://linkareer.com/contest/contest/x"), None);
    }

    #[test]
    fn broken_detail_layout_is_an_error() {
        assert!(parse_detail("<html><body>점검 중</body></html>").is_err());
    }
}
