use std::collections::HashSet;

use harness::collect;
use harness::config::{self, Config};
use harness::error::{Error, Result as HarnessResult};
use harness::registry::{self, Entry, NewEntry, apply_gate, new_entry};
use harness::sources::{self, DETAIL_FAILED, Item, Source, fruitsbasket};
use harness::verify;
use serde_json::{Value, json};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn list_parses_live_page() {
    let rows = fruitsbasket::parse_list(&fixture("fruitsbasket_list.html"));
    assert_eq!(rows.len(), 34);
    let samsung = rows.iter().find(|row| row.entry_id == "fruitsbasket-samsung-open-source-ai-challenge").unwrap();
    assert_eq!(samsung.title, "삼성 오픈소스 & 온디바이스 AI 소프트웨어 챌린지");
    assert_eq!(samsung.url, "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge");
    assert_eq!(samsung.organizer, "삼성전자 SW센터");
    assert_eq!(samsung.deadline.as_deref(), Some("2027-01-31T23:59+09:00"));
    assert_eq!(samsung.note.as_deref(), Some("상금: 총상금 1억 원"));
    assert!(rows.iter().all(|row| row.deadline.is_some()));
    assert!(rows.iter().all(|row| row.entry_id.starts_with("fruitsbasket-")));
}

#[test]
fn detail_marks_domain_root_homepage_as_unverified() {
    let mut row = fruitsbasket::parse_list(&fixture("fruitsbasket_list.html"))
        .into_iter()
        .find(|row| row.entry_id == "fruitsbasket-samsung-open-source-ai-challenge")
        .unwrap();
    let listed = row.clone();
    sources::with_detail(&mut row, Ok(fixture("fruitsbasket_detail.html")), fruitsbasket::apply_detail);
    assert_eq!(row.deadline.as_deref(), Some("2027-01-31T23:59+09:00"));
    assert_eq!(row.categories, ["IT", "AI", "데이터"]);
    assert!(row.alt_url.is_none(), "a domain-root homepage is not an official notice URL");
    let note = row.note.unwrap();
    assert!(note.starts_with(verify::UNVERIFIED), "{note}");
    assert!(note.contains("https://www.samsung.com/sec") && note.contains("도메인 루트 수준"), "{note}");

    // A failed detail fetch keeps the list row; it stays unverified and is held at collect.
    let mut failed = listed;
    sources::with_detail(&mut failed, Err(Error("HTTP 404".into())), fruitsbasket::apply_detail);
    let note = failed.note.unwrap();
    assert!(note.contains(DETAIL_FAILED) && note.contains("HTTP 404"), "{note}");
}

#[test]
fn url_key_accepts_only_contest_detail_pages() {
    assert_eq!(
        fruitsbasket::url_key("https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge").as_deref(),
        Some("fruitsbasket:samsung-open-source-ai-challenge")
    );
    assert_eq!(
        fruitsbasket::url_key("https://www.fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge/"),
        Some("fruitsbasket:samsung-open-source-ai-challenge".into())
    );
    assert_eq!(fruitsbasket::url_key("https://fruitsbasket.kr/contest/"), None);
    assert_eq!(fruitsbasket::url_key("https://fruitsbasket.kr/contest/contest"), None);
    assert_eq!(fruitsbasket::url_key("https://dacon.io/competitions/official/1/overview"), None);
}

fn samsung_entry() -> Entry {
    let mut entry = new_entry(NewEntry {
        id: "fruitsbasket-samsung-open-source-ai-challenge",
        title: "삼성 오픈소스 & 온디바이스 AI 소프트웨어 챌린지",
        url: "https://fruitsbasket.kr/contest/contest/samsung-open-source-ai-challenge",
        source: "fruitsbasket",
        organizer: "삼성전자 SW센터",
        deadline: Some("2027-01-31T23:59+09:00".into()),
        categories: vec!["IT".into(), "AI".into()],
        note: Some(format!("{} 공식 홈페이지: https://www.samsung.com/sec (도메인 루트 수준)", verify::UNVERIFIED)),
    });
    registry::transition(&mut entry, "hold", "ach collect", "[미검증 후보] 공식 공고 원문 미확인").unwrap();
    entry
}

fn gate(extra: Value) -> Value {
    let mut base = json!({
        "decision": "pass", "type": "software", "level": 3, "priority": 80,
        "deliverables": [{"name": "개발 기획서", "format": "pdf", "limits": ""}],
        "criteria": [{"stage": "1차", "name": "문제 정의", "weight": 25}],
        "reasons": ["근거"]
    });
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

#[test]
fn samsung_challenge_gate_pass_is_blocked_without_official_notice_or_two_sources() {
    // 1) No official_url at all.
    let mut entry = samsung_entry();
    let err = apply_gate(&mut entry, gate(json!({})), "ContestGate").unwrap_err();
    assert!(err.0.contains(verify::UNVERIFIED), "{}", err.0);
    assert_eq!((entry.state.as_str(), entry.gate.is_none()), ("hold", true));

    // 2) Official homepage is only the domain root ("https://www.samsung.com/sec").
    let mut entry = samsung_entry();
    let root = gate(json!({"official_url": "https://www.samsung.com/sec"}));
    let err = apply_gate(&mut entry, root, "ContestGate").unwrap_err();
    assert!(err.0.contains("도메인 루트 수준"), "{}", err.0);
    assert_eq!((entry.state.as_str(), entry.gate.is_none()), ("hold", true));

    // 3) One independent source plus the domain-root link is still not two confirmed sources.
    let mut entry = samsung_entry();
    let one = gate(json!({
        "official_url": "https://www.samsung.com/sec",
        "cross_verified": ["https://www.linkareer.com/activity/123"]
    }));
    assert!(apply_gate(&mut entry, one, "ContestGate").is_err());
    assert_eq!(entry.state, "hold");

    // 4) A specific official notice URL passes.
    let mut entry = samsung_entry();
    let notice = gate(json!({"official_url": "https://www.samsung.com/sec/opensource-ai-challenge"}));
    apply_gate(&mut entry, notice, "ContestGate").unwrap();
    assert_eq!(entry.state, "gate_pass");
    assert_eq!(entry.url, "https://www.samsung.com/sec/opensource-ai-challenge");
    assert!(entry.alt_urls.iter().any(|url| url.contains("fruitsbasket.kr/contest/contest/samsung")));

    // 5) Two independent sources cross-confirm it.
    let mut entry = samsung_entry();
    let cross = gate(json!({
        "cross_verified": ["https://www.linkareer.com/activity/123", "https://www.wevity.com/?c=find&ix=111674"]
    }));
    apply_gate(&mut entry, cross, "ContestGate").unwrap();
    assert_eq!(entry.state, "gate_pass");

    // 6) A trusted source's entry is unaffected.
    let mut trusted = new_entry(NewEntry {
        id: "wevity-1",
        title: "공모전",
        url: "https://www.wevity.com/?ix=1",
        source: "wevity",
        organizer: "",
        deadline: None,
        categories: vec![],
        note: None,
    });
    apply_gate(&mut trusted, gate(json!({})), "ContestGate").unwrap();
    assert_eq!(trusted.state, "gate_pass");
}

fn config_at(root: &std::path::Path) -> Config {
    serde_json::from_value(config::merge(config::defaults(), json!({"contests_root": root.to_string_lossy()}))).unwrap()
}

fn no_key(_: &str) -> Option<String> {
    None
}

fn fruits_page(_: u32, _: &HashSet<String>) -> HarnessResult<Vec<Item>> {
    let mut row = fruitsbasket::parse_list(&fixture("fruitsbasket_list.html"))
        .into_iter()
        .find(|row| row.entry_id == "fruitsbasket-samsung-open-source-ai-challenge")
        .unwrap();
    sources::with_detail(&mut row, Ok(fixture("fruitsbasket_detail.html")), fruitsbasket::apply_detail);
    Ok(vec![row])
}

fn trusted_page(_: u32, _: &HashSet<String>) -> HarnessResult<Vec<Item>> {
    Ok(vec![Item {
        entry_id: "linkareer-777".into(),
        title: "삼성 오픈소스 & 온디바이스 AI 소프트웨어 챌린지".into(),
        url: "https://linkareer.com/activity/777".into(),
        ..Item::default()
    }])
}

#[test]
fn collect_holds_unverified_fruitsbasket_item_and_promotes_when_a_trusted_source_confirms_it() {
    let root = std::env::temp_dir().join(format!("harness-fruitsbasket-collect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let cfg = config_at(&root);
    let reg_path = root.join("registry.json");
    static FRUITS: &[Source] = &[Source { name: "fruitsbasket", collect: fruits_page, url_key: fruitsbasket::url_key }];
    let report = collect::collect_from(&reg_path, &cfg, FRUITS, "all", 1).unwrap();
    assert_eq!(report.added, ["fruitsbasket-samsung-open-source-ai-challenge"]);
    registry::read_at(&reg_path, |reg| {
        let entry = &reg.contests["fruitsbasket-samsung-open-source-ai-challenge"];
        assert_eq!(entry.state, "hold");
        assert_eq!(entry.history.last().unwrap().to, "hold");
        assert!(entry.history.iter().any(|h| h.note.starts_with(verify::UNVERIFIED)));
        Ok(())
    })
    .unwrap();

    // A trusted source listing the same contest confirms it and moves it back to the gate queue.
    static TRUSTED: &[Source] = &[Source { name: "linkareer", collect: trusted_page, url_key: no_key }];
    let report = collect::collect_from(&reg_path, &cfg, TRUSTED, "all", 1).unwrap();
    assert_eq!(
        report.merged,
        [json!({"id": "fruitsbasket-samsung-open-source-ai-challenge", "from": "linkareer-777"})]
    );
    registry::read_at(&reg_path, |reg| {
        let entry = &reg.contests["fruitsbasket-samsung-open-source-ai-challenge"];
        assert_eq!(entry.state, "discovered");
        assert!(entry.alt_urls.iter().any(|url| url == "https://linkareer.com/activity/777"));
        Ok(())
    })
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}
