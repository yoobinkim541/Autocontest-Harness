//! `ach pipeline`: per-candidate stages (수집 → 검증 → 중복 확인 → 제작 → 제출 기록) derived read-only
//! from the registry entry, the submission ledger and an optional Notion tracker snapshot.

use harness::ledger::{Ledger, Submission};
use harness::pipeline::{self, Filter, Row, Tracker, TrackerItem};
use harness::registry::{Approval, Entry, HistoryItem, NewEntry, Registry, new_entry};
use serde_json::{Map, json};

const NOW: &str = "2026-12-19T12:00+09:00";

fn entry(id: &str, title: &str) -> Entry {
    let mut e = new_entry(NewEntry {
        id,
        title,
        url: &format!("https://example.com/{id}"),
        source: "wevity",
        organizer: "주최",
        deadline: Some("2026-12-31T23:59+09:00".into()),
        categories: vec![],
        note: Some("응모대상: 제한 없음".into()),
    });
    e.discovered_at = "2026-12-01T09:00+09:00".into();
    e
}

/// Move `e` along `states`, recording history like `ach transition` does.
fn moved(mut e: Entry, states: &[(&str, &str)]) -> Entry {
    for (i, (to, note)) in states.iter().enumerate() {
        let from = e.state.clone();
        e.history.push(HistoryItem::new(format!("2026-12-0{}T10:00+09:00", i + 2), Some(from), to, "agent", note));
        e.state = (*to).into();
    }
    e
}

fn gated(e: Entry, decision: &str) -> Entry {
    let mut e = e;
    e.gate = Some(json!({
        "decision": decision,
        "deadline": "2026-12-31T23:59+09:00",
        "eligibility": {"individual_ok": true, "student_only": true, "region": null, "fee": 0, "offline_required": false, "ai_policy": "허용"},
        "reasons": ["지역 한정 공모전이다."],
        "questions": ["팀 구성이 필요한지 확인해야 한다."],
    }));
    e
}

fn submission(key: &str, title: &str, url: &str) -> Submission {
    Submission {
        key: key.into(),
        id: Some(key.into()),
        title: title.into(),
        organizer: String::new(),
        url: url.into(),
        alt_urls: vec![],
        folder: None,
        submitted_at: "2026-12-10T15:00+09:00".into(),
        method: "웹 폼".into(),
        receipt: "접수 메일".into(),
        files: vec![],
        note: String::new(),
        source: "manual".into(),
        extra: Map::new(),
    }
}

fn statuses(row: &Row) -> Vec<&'static str> {
    row.stages.iter().map(|s| s.status).collect()
}

fn row(e: &Entry) -> Row {
    pipeline::row(e, &Ledger::default(), None, NOW)
}

#[test]
fn discovered_waits_at_verify() {
    let r = row(&entry("wevity-1", "가나다 영상 공모전"));
    assert_eq!(statuses(&r), ["done", "waiting", "pending", "pending", "pending"]);
    assert_eq!((r.stage, r.status), ("verify", "waiting"));
    assert!(r.stages[0].detail.starts_with("wevity · 2026-12-01 09:00 · 마감 2026-12-31 23:59"));
    assert!(r.stages[1].detail.starts_with("게이트 대기"), "{}", r.stages[1].detail);
    assert!(r.stages[2].detail.contains("Notion 스냅샷 없음"));
}

#[test]
fn past_deadline_is_flagged_while_waiting_for_the_gate() {
    let mut e = entry("wevity-2", "마감 지난 공모전");
    e.deadline = Some("2026-12-01T23:59+09:00".into());
    assert!(row(&e).stages[1].detail.contains("마감 지남"));
}

#[test]
fn gate_summary_lists_deadline_ai_and_eligibility() {
    let e = moved(gated(entry("wevity-3", "검증 통과 공모전"), "pass"), &[("gate_pass", "")]);
    let r = row(&e);
    assert_eq!(statuses(&r), ["done", "done", "done", "pending", "pending"]);
    assert_eq!((r.stage, r.status), ("dedupe", "done"));
    assert_eq!(r.stages[1].detail, "판정 pass / 마감 2026-12-31 23:59 / AI 허용 / 자격 학생 한정");
    let late = pipeline::gate_summary(&json!({"deadline": "2026-12-01T18:00+09:00", "eligibility": {}}), NOW);
    assert_eq!(late, "마감 지남 2026-12-01 18:00 / 자격 제한 없음");
}

#[test]
fn hold_and_rejected_show_the_reason() {
    let hold = moved(gated(entry("wevity-4", "보류 공모전"), "hold"), &[("hold", "")]);
    let r = row(&hold);
    assert_eq!((r.stage, r.status), ("verify", "waiting"));
    assert!(r.stages[1].detail.starts_with("보류 · 판정 hold"));
    assert!(r.stages[1].detail.ends_with("지역 한정 공모전이다."), "{}", r.stages[1].detail);

    let rejected = moved(gated(entry("wevity-5", "탈락 공모전"), "fail"), &[("rejected", "팀 필수\n세부 사유")]);
    let r = row(&rejected);
    assert_eq!(statuses(&r), ["done", "stopped", "pending", "pending", "pending"]);
    assert_eq!((r.stage, r.status), ("verify", "stopped"));
    assert!(r.stages[1].detail.ends_with("팀 필수"), "history note, first line: {}", r.stages[1].detail);
}

#[test]
fn ledger_match_is_a_conflict_before_production() {
    let e = moved(gated(entry("wevity-6", "2026 서울 숏폼 영상 공모전"), "pass"), &[("gate_pass", "")]);
    let mut ledger = Ledger::default();
    ledger.submissions.push(submission("manual-seoul", "2026 서울 숏폼 영상 공모전", ""));
    let r = pipeline::row(&e, &ledger, None, NOW);
    assert_eq!((r.stage, r.status), ("dedupe", "conflict"));
    assert!(r.stages[2].detail.contains("기록부 2026 서울 숏폼 영상 공모전 (2026-12-10 15:00, title)"));
    // Another year's edition is not the same contest.
    let mut next = ledger.clone();
    next.submissions[0].title = "2025 서울 숏폼 영상 공모전".into();
    assert_eq!(pipeline::row(&e, &next, None, NOW).stages[2].status, "done");
    // A URL match counts even with a different title.
    let mut by_url = Ledger::default();
    by_url.submissions.push(submission("manual-x", "전혀 다른 이름", "https://example.com/wevity-6"));
    assert!(pipeline::row(&e, &by_url, None, NOW).stages[2].detail.ends_with("url)"));
}

#[test]
fn a_stopped_entry_keeps_its_conflict_mark_but_reports_the_stop() {
    let e = moved(gated(entry("wevity-7", "금연 정책제안 연구공모전"), "fail"), &[("rejected", "")]);
    let mut ledger = Ledger::default();
    ledger.submissions.push(submission("manual-a", "금연 정책제안 연구공모전", ""));
    let r = pipeline::row(&e, &ledger, None, NOW);
    assert_eq!((r.stage, r.status), ("verify", "stopped"));
    assert_eq!(r.stages[2].status, "conflict");
    assert_eq!(pipeline::marks(&r), "●✗!··");
}

#[test]
fn notion_tracker_rows_are_checked_too() {
    let tracker = Tracker {
        exported_at: "2026-12-19T15:00+09:00".into(),
        source: "notion".into(),
        items: vec![TrackerItem {
            title: "제3회 우리동네 숏폼 공모전".into(),
            status: "제출 완료".into(),
            ..TrackerItem::default()
        }],
    };
    let e = entry("wevity-8", "제3회 우리동네 숏폼 공모전");
    let r = pipeline::row(&e, &Ledger::default(), Some(&tracker), NOW);
    assert_eq!((r.stage, r.status), ("dedupe", "conflict"));
    assert_eq!(r.stages[2].detail, "Notion 제3회 우리동네 숏폼 공모전, 제출 완료");
    // Different edition number: not a match.
    let other = entry("wevity-9", "제4회 우리동네 숏폼 공모전");
    assert_eq!(pipeline::row(&other, &Ledger::default(), Some(&tracker), NOW).status, "waiting");
    // Once this entry is submitted, the tracker row is its own record, not a conflict.
    let mut done = moved(
        gated(e.clone(), "pass"),
        &[("gate_pass", ""), ("routed", ""), ("running", ""), ("awaiting_approval", ""), ("submitted", "")],
    );
    done.submissions.push(json!({"at": "2026-12-10T15:00+09:00", "method": "웹 폼", "receipt": "메일", "files": []}));
    let r = pipeline::row(&done, &Ledger::default(), Some(&tracker), NOW);
    assert_eq!(r.stages[2].status, "done");
    assert!(r.stages[2].detail.starts_with("기록부·Notion"));
}

#[test]
fn production_and_submit_record_stages() {
    let base = gated(entry("wevity-10", "제작 공모전"), "pass");
    let mut running = moved(base.clone(), &[("gate_pass", ""), ("routed", ""), ("running", "")]);
    running.repo = Some("org/Repo".into());
    running.scores.push(json!({"stage": "plan", "total": 76, "target": 90}));
    let r = row(&running);
    assert_eq!(statuses(&r), ["done", "done", "done", "active", "pending"]);
    assert_eq!(r.stages[3].detail, "진행 중 · 점수 plan 76/90 · org/Repo");

    let routed = moved(base.clone(), &[("gate_pass", ""), ("routed", "")]);
    assert_eq!((row(&routed).stage, row(&routed).status), ("produce", "waiting"));

    let mut waiting =
        moved(base.clone(), &[("gate_pass", ""), ("routed", ""), ("running", ""), ("awaiting_approval", "")]);
    let r = row(&waiting);
    assert_eq!((r.stage, r.status), ("submit", "waiting"));
    assert_eq!(r.stages[4].detail, "제출 승인 대기");
    waiting.history.push({
        let mut h = HistoryItem::new(
            "2026-12-09T10:00+09:00".into(),
            Some("awaiting_approval".into()),
            "awaiting_approval",
            "user",
            "",
        );
        h.extra.insert("approval".into(), json!("submit"));
        h
    });
    waiting.approvals.push(Approval {
        at: "2026-12-09T10:00+09:00".into(),
        stage: "submit".into(),
        note: "ok".into(),
        by: "user".into(),
        extra: Map::new(),
    });
    assert_eq!(row(&waiting).stages[4].detail, "제출 승인됨");

    let mut submitted = moved(waiting.clone(), &[("submitted", "")]);
    let r = row(&submitted);
    assert_eq!(r.stages[4].detail, "레지스트리 제출 기록 없음 · 기록부 없음");
    submitted.submissions.push(json!({"at": "2026-12-10T15:00+09:00", "method": "웹 폼", "receipt": "", "files": []}));
    let mut ledger = Ledger::default();
    ledger.submissions.push(submission("wevity-10", "제작 공모전", ""));
    let r = pipeline::row(&submitted, &ledger, None, NOW);
    assert_eq!(statuses(&r), ["done", "done", "done", "done", "done"]);
    assert_eq!(r.stages[4].detail, "2026-12-10 15:00 웹 폼 · 증빙 없음 · 기록부 있음");
    assert_eq!(r.stages[2].status, "done", "its own ledger record is not a duplicate");

    let closed = moved(submitted, &[("closed", "won")]);
    assert!(row(&closed).stages[4].detail.ends_with("종료 won"));
}

#[test]
fn duplicate_and_skipped_stop_in_the_right_stage() {
    let dup = moved(entry("wevity-11", "중복 공모전"), &[("duplicate", "이미 제출함: 같은 공모전")]);
    let r = row(&dup);
    assert_eq!(statuses(&r), ["done", "done", "stopped", "pending", "pending"]);
    assert_eq!(r.stages[2].detail, "중복 · 이미 제출함: 같은 공모전");

    let early = moved(entry("wevity-12", "건너뛴 공모전"), &[("skipped", "관심 없음")]);
    let r = row(&early);
    assert_eq!(statuses(&r), ["done", "stopped", "pending", "pending", "pending"]);
    assert_eq!(r.stages[1].detail, "하지 않기로 함 · 관심 없음");

    let late = moved(
        gated(entry("wevity-13", "제작 중 접은 공모전"), "pass"),
        &[("gate_pass", ""), ("routed", ""), ("running", ""), ("skipped", "")],
    );
    let r = row(&late);
    assert_eq!(statuses(&r), ["done", "done", "done", "stopped", "pending"]);
    assert_eq!((r.stage, r.status), ("produce", "stopped"));
}

#[test]
fn rows_filter_sort_and_summarize() {
    let mut reg = Registry::default();
    let mut later = entry("b-1", "늦은 마감 공모전");
    later.deadline = Some("2027-01-31T23:59+09:00".into());
    let soon = entry("a-1", "이른 마감 공모전");
    let running =
        moved(gated(entry("c-1", "실행 공모전"), "pass"), &[("gate_pass", ""), ("routed", ""), ("running", "")]);
    let rejected = moved(entry("d-1", "탈락 공모전"), &[("rejected", "")]);
    for e in [later, soon, running, rejected] {
        reg.contests.insert(e.id.clone(), e);
    }
    let ledger = Ledger::default();
    let all = pipeline::rows(&reg, &ledger, None, NOW, &Filter::default());
    assert_eq!(
        all.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["a-1", "c-1", "b-1"],
        "finished hidden, deadline order"
    );
    let with_finished = pipeline::rows(&reg, &ledger, None, NOW, &Filter { all: true, ..Filter::default() });
    assert_eq!(with_finished.len(), 4);
    let produce = pipeline::rows(&reg, &ledger, None, NOW, &Filter { stage: Some("produce"), ..Filter::default() });
    assert_eq!(produce.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["c-1"]);

    let summary = pipeline::summarize(&with_finished);
    assert_eq!(summary.total, 4);
    assert_eq!(summary.by_stage["verify"]["waiting"], 2);
    assert_eq!(summary.by_stage["verify"]["stopped"], 1);
    assert_eq!(summary.by_stage["produce"]["active"], 1);
    assert!(summary.by_stage["collect"].is_empty());

    let text = pipeline::render_list(&with_finished, &summary, None);
    assert!(
        text.starts_with("후보 4건 · 수집 0 → 검증 3 (대기 2, 멈춤 1) → 중복 확인 0 → 제작 1 (진행 1) → 제출 기록 0"),
        "{text}"
    );
    assert!(text.contains("Notion 트래커 스냅샷 없음"));
    assert!(text.contains("c-1 ●●●◐· 제작 진행"));

    let mut ledger = Ledger::default();
    ledger.submissions.push(submission("manual-d", "탈락 공모전", ""));
    let conflicts =
        pipeline::rows(&reg, &ledger, None, NOW, &Filter { status: Some("conflict"), all: true, ..Filter::default() });
    assert_eq!(
        conflicts.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["d-1"],
        "stopped rows with a match count as conflict"
    );
}

#[test]
fn timeline_labels_each_move_with_its_stage() {
    let e = moved(
        gated(entry("wevity-14", "이력 공모전"), "pass"),
        &[("gate_pass", "게이트 통과"), ("routed", ""), ("running", ""), ("skipped", "접음")],
    );
    let events = pipeline::timeline(&e);
    let stages: Vec<&str> = events.iter().map(|ev| ev.stage).collect();
    assert_eq!(stages, ["collect", "verify", "produce", "produce", "produce"]);
    assert_eq!(events[1].note, "게이트 통과");
    let text = pipeline::render_one(&row(&e), &events);
    assert!(text.contains("지금: 제작 멈춤"), "{text}");
    assert!(text.contains("[검증] discovered → gate_pass (agent) — 게이트 통과"), "{text}");
}

#[test]
fn tracker_snapshot_accepts_object_or_array_and_rejects_blank_titles() {
    let object = pipeline::parse_tracker(
        r#"{"exported_at": "2026-12-19T15:00+09:00", "source": "notion:tracker", "items": [{"title": "가", "status": "제출 완료"}]}"#,
        "t.json",
    )
    .unwrap();
    assert_eq!(object.items[0].status, "제출 완료");
    let array = pipeline::parse_tracker(r#"[{"title": "가", "url": "https://x.kr/1"}]"#, "t.json").unwrap();
    assert_eq!(array.items[0].url, "https://x.kr/1");
    let err = pipeline::parse_tracker(r#"[{"title": "가"}, {"title": " "}]"#, "t.json").unwrap_err();
    assert!(err.to_string().contains("t.json: [1] title이 비었다"), "{err}");
    assert!(pipeline::parse_tracker("{", "t.json").is_err());

    let dir = std::env::temp_dir().join(format!("harness-pipeline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(pipeline::load_tracker(&dir.join("missing.json")).unwrap().is_none());
    std::fs::write(dir.join("t.json"), r#"[{"title": "가"}]"#).unwrap();
    assert_eq!(pipeline::load_tracker(&dir.join("t.json")).unwrap().unwrap().items.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

mod cli {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    use harness::paths;
    use harness::registry;
    use serde_json::Value;

    use super::{entry, gated, moved};

    fn home() -> PathBuf {
        let root = std::env::temp_dir().join(format!("harness-pipeline-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("harness/prompts")).unwrap();
        fs::write(root.join(paths::MARKER), "# 실행 지시\n").unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        root
    }

    fn ach(home: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ach"))
            .args(args)
            .env("ACH_HOME", home)
            .env_remove("ACH_SESSION")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn json(out: &Output) -> Value {
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    #[test]
    fn pipeline_command_is_read_only_and_reads_the_notion_snapshot() {
        let home = home();
        let reg = home.join("data/registry.json");
        registry::write_at(&reg, |r| {
            for e in [
                entry("wevity-1", "제3회 우리동네 숏폼 공모전"),
                moved(
                    gated(entry("wevity-2", "실행 공모전"), "pass"),
                    &[("gate_pass", ""), ("routed", ""), ("running", "")],
                ),
                moved(entry("wevity-3", "접은 공모전"), &[("skipped", "")]),
            ] {
                r.contests.insert(e.id.clone(), e);
            }
            Ok(())
        })
        .unwrap();
        let before = fs::read(&reg).unwrap();

        let out = json(&ach(&home, &["--json", "pipeline"]));
        assert_eq!(out["summary"]["total"], 2, "skipped entries are hidden without --all");
        assert!(out["notion"].is_null());
        assert_eq!(out["rows"][0]["stages"].as_array().unwrap().len(), 5);

        fs::write(home.join("data/notion-tracker.json"), r#"{"exported_at": "2026-12-19T15:00+09:00", "items": [{"title": "제3회 우리동네 숏폼 공모전", "status": "제출 완료"}]}"#).unwrap();
        let out = json(&ach(&home, &["--json", "pipeline", "--status", "conflict"]));
        assert_eq!(out["notion"]["items"], 1);
        let ids: Vec<&str> = out["rows"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["wevity-1"]);

        let one = json(&ach(&home, &["--json", "pipeline", "--id", "wevity-2"]));
        assert_eq!(one["row"]["stage"], "produce");
        assert_eq!(one["row"]["status"], "active");
        assert_eq!(one["history"].as_array().unwrap().len(), 4);

        let text = ach(&home, &["pipeline", "--all"]);
        let text = String::from_utf8_lossy(&text.stdout);
        assert!(text.starts_with("후보 3건"), "{text}");
        assert!(text.contains("Notion 트래커 스냅샷: 1건 (2026-12-19T15:00+09:00)"), "{text}");

        let missing = ach(&home, &["pipeline", "--notion", home.join("nope.json").to_str().unwrap()]);
        assert_eq!(missing.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&missing.stderr).contains("파일이 없다"));
        let unknown = ach(&home, &["pipeline", "--id", "nope-1"]);
        assert_eq!(unknown.status.code(), Some(1));

        assert_eq!(fs::read(&reg).unwrap(), before, "pipeline never writes the registry");
        assert!(!home.join("data/submissions.json").exists(), "nor creates the ledger");
        let _ = fs::remove_dir_all(&home);
    }
}
