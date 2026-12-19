//! Pipeline view (`ach pipeline`): how far each candidate got through
//! 수집(collect) → 검증(verify) → 중복 확인(dedupe) → 제작(produce) → 제출 기록(submit).
//!
//! Read-only. Nothing here writes the registry or the ledger; every stage is derived from what the
//! entry already records (`state`, `history`, `gate`, `scores`, `approvals`, `submissions`), from the
//! submission ledger, and from an optional local snapshot of the Notion contest tracker that an agent
//! exported with the Notion connector (`data/notion-tracker.json`). The submit stage only reports the
//! recorded state and evidence of a submission; it never submits anything.
//! Contract: `docs/CONTRACT.md` section 17.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dedupe;
use crate::error::{Error, Result};
use crate::ledger::{self, Ledger};
use crate::paths;
use crate::registry::{self, Entry, Registry};

/// Stage names in pipeline order.
pub const STAGES: &[&str] = &["collect", "verify", "dedupe", "produce", "submit"];
/// States that end an entry's run (shown only with `--all`).
pub const FINISHED: &[&str] = &["closed", "rejected", "skipped", "duplicate"];

/// Korean label of a stage.
pub fn label(stage: &str) -> &'static str {
    match stage {
        "collect" => "수집",
        "verify" => "검증",
        "dedupe" => "중복 확인",
        "produce" => "제작",
        "submit" => "제출 기록",
        _ => "?",
    }
}

/// Status of one stage.
/// - `done`: passed. - `waiting`: the entry is here and the next move is someone's job.
/// - `active`: work is going on in this stage (a contest session). - `stopped`: the entry ended here.
/// - `conflict`: a match in the ledger or the Notion tracker says this may already be handled.
/// - `pending`: not reached yet.
pub const STATUSES: &[&str] = &["done", "waiting", "active", "stopped", "conflict", "pending"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Stage {
    pub stage: &'static str,
    pub status: &'static str,
    /// One line on what this stage found (empty when there is nothing to say).
    pub detail: String,
}

/// A row of the Notion contest tracker, exported by an agent (title is required).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackerItem {
    pub title: String,
    #[serde(default)]
    pub url: String,
    /// The tracker's status column, verbatim (`제출 완료`, `진행 중`, …).
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub date: String,
}

/// `data/notion-tracker.json`: `{exported_at?, source?, items: [...]}` or a bare array of items.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tracker {
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub source: String,
    pub items: Vec<TrackerItem>,
}

/// Default snapshot location.
pub fn tracker_path() -> PathBuf {
    paths::data().join("notion-tracker.json")
}

/// Parse a tracker snapshot. Items without a title are refused, so a bad export is not silently empty.
pub fn parse_tracker(text: &str, origin: &str) -> Result<Tracker> {
    let value: Value = serde_json::from_str(text).map_err(|err| Error(format!("{origin}: {err}")))?;
    let tracker: Tracker = if value.is_array() {
        Tracker {
            items: serde_json::from_value(value).map_err(|err| Error(format!("{origin}: {err}")))?,
            ..Tracker::default()
        }
    } else {
        serde_json::from_value(value).map_err(|err| Error(format!("{origin}: {err}")))?
    };
    if let Some(i) = tracker.items.iter().position(|item| item.title.trim().is_empty()) {
        return Err(Error(format!("{origin}: [{i}] title이 비었다")));
    }
    Ok(tracker)
}

/// Read the snapshot at `path`; `None` when the file does not exist.
pub fn load_tracker(path: &Path) -> Result<Option<Tracker>> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_tracker(&text, &path.display().to_string()).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error(format!("{}: {err}", path.display()))),
    }
}

impl Tracker {
    /// Rows naming the same contest as `entry`: a shared URL key, or a similar title of the same edition.
    pub fn matches(&self, entry: &Entry) -> Vec<&TrackerItem> {
        let keys: Vec<String> = std::iter::once(&entry.url)
            .chain(&entry.alt_urls)
            .map(|u| dedupe::normalize_url(u))
            .filter(|k| !k.is_empty())
            .collect();
        self.items
            .iter()
            .filter(|item| {
                let key = dedupe::normalize_url(&item.url);
                (!key.is_empty() && keys.contains(&key))
                    || (dedupe::similar(&entry.title, &item.title, false)
                        && ledger::same_edition(&entry.title, &item.title))
            })
            .collect()
    }
}

/// One entry's pipeline.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub state: String,
    pub source: String,
    pub deadline: Option<String>,
    /// The furthest stage that is not `pending` (where the entry is now).
    pub stage: &'static str,
    pub status: &'static str,
    pub stages: Vec<Stage>,
}

/// A history move, labelled with the stage it belongs to.
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub at: String,
    pub stage: &'static str,
    pub from: Option<String>,
    pub to: String,
    pub by: String,
    pub note: String,
}

/// The stage a state belongs to.
pub fn stage_of_state(state: &str) -> &'static str {
    match state {
        "discovered" => "collect",
        "gate_pass" | "rejected" | "hold" => "verify",
        "duplicate" => "dedupe",
        "routed" | "running" | "plan_review" | "awaiting_approval" => "produce",
        "submitted" | "closed" => "submit",
        _ => "collect",
    }
}

/// The stage an entry in `state` is waiting to finish (used for skips).
fn waiting_stage(state: &str) -> &'static str {
    match state {
        "discovered" | "hold" | "rejected" => "verify",
        "gate_pass" | "routed" | "running" | "plan_review" => "produce",
        "awaiting_approval" | "submitted" | "closed" => "submit",
        _ => "verify",
    }
}

/// The entry's history as stage events. `skipped` is put in the stage the entry left.
pub fn timeline(entry: &Entry) -> Vec<Event> {
    entry
        .history
        .iter()
        .map(|h| {
            let stage = if h.to == "skipped" {
                h.from.as_deref().map_or("collect", stage_of_state)
            } else {
                stage_of_state(&h.to)
            };
            Event {
                at: h.at.clone(),
                stage,
                from: h.from.clone(),
                to: h.to.clone(),
                by: h.by.clone(),
                note: first_line(&h.note),
            }
        })
        .collect()
}

fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let short: String = line.chars().take(120).collect();
    if short.chars().count() < line.chars().count() { format!("{short}…") } else { short }
}

/// The note of the latest move into `state`.
fn note_into(entry: &Entry, state: &str) -> String {
    entry.history.iter().rev().find(|h| h.to == state).map(|h| first_line(&h.note)).unwrap_or_default()
}

/// The state the entry was in before it was skipped (so the skip lands in the right stage).
fn skipped_from(entry: &Entry) -> Option<&str> {
    entry.history.iter().rev().find(|h| h.to == "skipped").and_then(|h| h.from.as_deref())
}

/// What the gate recorded about deadline, AI policy and eligibility, as one line.
pub fn gate_summary(gate: &Value, now: &str) -> String {
    let mut parts = Vec::new();
    let decision = gate.get("decision").and_then(Value::as_str).unwrap_or("");
    if !decision.is_empty() {
        parts.push(format!("판정 {decision}"));
    }
    match gate.get("deadline").and_then(Value::as_str) {
        Some(d) if d < now => parts.push(format!("마감 지남 {}", short_stamp(d))),
        Some(d) => parts.push(format!("마감 {}", short_stamp(d))),
        None => {}
    }
    let elig = gate.get("eligibility").cloned().unwrap_or(Value::Null);
    if let Some(ai) = elig.get("ai_policy").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        parts.push(format!("AI {ai}"));
    }
    let flag = |key: &str| elig.get(key).and_then(Value::as_bool) == Some(true);
    let mut limits = Vec::new();
    if flag("student_only") {
        limits.push("학생 한정".to_string());
    }
    if flag("offline_required") {
        limits.push("오프라인 필수".to_string());
    }
    if elig.get("individual_ok").and_then(Value::as_bool) == Some(false) {
        limits.push("팀 필수".to_string());
    }
    if let Some(region) = elig.get("region").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        limits.push(format!("지역 {region}"));
    }
    if let Some(fee) = elig.get("fee").and_then(Value::as_f64).filter(|f| *f > 0.0) {
        limits.push(format!("참가비 {}", registry::points(fee)));
    }
    if !limits.is_empty() {
        parts.push(format!("자격 {}", limits.join("·")));
    } else if elig.is_object() {
        parts.push("자격 제한 없음".to_string());
    }
    parts.join(" / ")
}

/// `2026-11-02T23:59+09:00` → `2026-11-02 23:59`.
fn short_stamp(stamp: &str) -> String {
    stamp.chars().take(16).collect::<String>().replace('T', " ")
}

/// Index of a stage in [`STAGES`].
fn rank(stage: &str) -> usize {
    STAGES.iter().position(|s| *s == stage).unwrap_or(0)
}

/// Compute the five stages of `entry`. `now` is the KST stamp deadlines are compared against.
pub fn row(entry: &Entry, ledger: &Ledger, tracker: Option<&Tracker>, now: &str) -> Row {
    // Where the entry is in the state machine; a skipped entry counts where it was skipped from.
    let state = entry.state.as_str();
    let effective = if state == "skipped" { skipped_from(entry).unwrap_or("discovered") } else { state };
    let reached = rank(stage_of_state(effective));
    let mut stages: Vec<Stage> =
        STAGES.iter().map(|s| Stage { stage: s, status: "pending", detail: String::new() }).collect();

    // 수집
    let mut collected = format!("{} · {}", entry.source, short_stamp(&entry.discovered_at));
    if let Some(deadline) = &entry.deadline {
        collected.push_str(&format!(" · 마감 {}", short_stamp(deadline)));
    }
    stages[0] = Stage { stage: "collect", status: "done", detail: collected };

    // 검증 (게이트: 마감·AI 허용·자격)
    let gate_line = entry.gate.as_ref().map(|g| gate_summary(g, now)).unwrap_or_default();
    stages[1] = match effective {
        "discovered" => {
            let mut detail = "게이트 대기".to_string();
            if entry.deadline.as_deref().is_some_and(|d| d < now) {
                detail.push_str(" (마감 지남)");
            }
            if let Some(note) = entry.history.first().map(|h| first_line(&h.note)).filter(|n| !n.is_empty()) {
                detail.push_str(&format!(" · {note}"));
            }
            Stage { stage: "verify", status: "waiting", detail }
        }
        "rejected" => {
            Stage { stage: "verify", status: "stopped", detail: join(&gate_line, &reason(entry, "rejected")) }
        }
        "hold" => Stage {
            stage: "verify",
            status: "waiting",
            detail: join(&join("보류", &gate_line), &reason(entry, "hold")),
        },
        "duplicate" if entry.gate.is_none() => {
            Stage { stage: "verify", status: "done", detail: "게이트 전 중복 처리".into() }
        }
        _ => Stage { stage: "verify", status: "done", detail: gate_line.clone() },
    };

    // 중복 확인 (제출 기록부 + Notion 트래커). Run live for every entry, so a later ledger entry shows up.
    let urls: Vec<&str> =
        std::iter::once(entry.url.as_str()).chain(entry.alt_urls.iter().map(String::as_str)).collect();
    let own_submission = ledger.get(&entry.id).is_some();
    let ledger_hits: Vec<String> = ledger
        .matches(&entry.title, &urls, Some(&entry.id))
        .into_iter()
        .map(|(s, by)| format!("기록부 {} ({}, {by})", s.title, short_stamp(&s.submitted_at)))
        .collect();
    let notion_hits: Vec<String> = tracker
        .map(|t| {
            t.matches(entry)
                .into_iter()
                .map(|item| {
                    let status = if item.status.is_empty() { String::new() } else { format!(", {}", item.status) };
                    format!("Notion {}{status}", item.title)
                })
                .collect()
        })
        .unwrap_or_default();
    let sources = if tracker.is_some() { "기록부·Notion" } else { "기록부(Notion 스냅샷 없음)" };
    let submitted_here = matches!(effective, "submitted" | "closed");
    let mut hits = ledger_hits;
    // Our own submission shows up in Notion too once it is done; that is not a conflict.
    if !submitted_here {
        hits.extend(notion_hits);
    }
    stages[2] = if state == "duplicate" {
        Stage { stage: "dedupe", status: "stopped", detail: join("중복", &note_into(entry, "duplicate")) }
    } else if !hits.is_empty() {
        Stage { stage: "dedupe", status: "conflict", detail: hits.join("; ") }
    } else if reached >= rank("dedupe") || matches!(effective, "gate_pass") {
        Stage { stage: "dedupe", status: "done", detail: format!("{sources} 일치 없음") }
    } else {
        Stage { stage: "dedupe", status: "pending", detail: format!("{sources} 일치 없음") }
    };

    // 제작
    let score = registry::latest_score(entry, None).map(|s| {
        let stage = s.get("stage").and_then(Value::as_str).unwrap_or("?");
        format!("점수 {stage} {}", registry::score_label(s))
    });
    let produce_detail = |head: &str| -> String {
        let mut parts = vec![head.to_string()];
        parts.extend(score.clone());
        if let Some(repo) = &entry.repo {
            parts.push(repo.clone());
        }
        parts.join(" · ")
    };
    stages[3] = match effective {
        "routed" => {
            Stage { stage: "produce", status: "waiting", detail: produce_detail("라우팅됨, 실행 대기") }
        }
        "running" => Stage { stage: "produce", status: "active", detail: produce_detail("진행 중") },
        "plan_review" => {
            Stage { stage: "produce", status: "waiting", detail: produce_detail("레벨 5 계획 검수 대기") }
        }
        "awaiting_approval" => {
            Stage { stage: "produce", status: "done", detail: produce_detail("완성, 제출 승인 대기") }
        }
        "submitted" | "closed" => Stage { stage: "produce", status: "done", detail: produce_detail("완성") },
        _ => Stage { stage: "produce", status: "pending", detail: String::new() },
    };

    // 제출 기록 (상태·증빙만)
    let receipts = |entry: &Entry| -> String {
        let Some(last) = entry.submissions.last() else { return "레지스트리 제출 기록 없음".into() };
        let field = |k: &str| last.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let evidence = if field("receipt").is_empty() { "증빙 없음" } else { "증빙 있음" };
        let method = field("method");
        format!("{} {} · {evidence}", short_stamp(&field("at")), if method.is_empty() { "-" } else { &method })
    };
    let in_ledger = if own_submission { "기록부 있음" } else { "기록부 없음" };
    stages[4] = match effective {
        "awaiting_approval" => {
            let approved = if registry::submit_approved(entry) { "제출 승인됨" } else { "제출 승인 대기" };
            Stage { stage: "submit", status: "waiting", detail: approved.into() }
        }
        "submitted" => Stage { stage: "submit", status: "done", detail: format!("{} · {in_ledger}", receipts(entry)) },
        "closed" => {
            let result = note_into(entry, "closed");
            let mut detail = format!("{} · {in_ledger}", receipts(entry));
            if !result.is_empty() {
                detail.push_str(&format!(" · 종료 {result}"));
            }
            Stage { stage: "submit", status: "done", detail }
        }
        _ => Stage { stage: "submit", status: "pending", detail: String::new() },
    };

    if state == "skipped" {
        // The stage whose next move was declined: a skip before the gate stops 검증, a skip of a
        // passed or produced entry stops 제작, a skip while awaiting approval stops 제출 기록.
        let i = rank(waiting_stage(effective));
        let note = note_into(entry, "skipped");
        stages[i] = Stage { stage: STAGES[i], status: "stopped", detail: join("하지 않기로 함", &note) };
        for later in stages.iter_mut().skip(i + 1) {
            if later.status != "conflict" {
                *later = Stage { stage: later.stage, status: "pending", detail: String::new() };
            }
        }
    }

    // Where the entry is now: where it stopped, else a dedupe conflict before production, else the
    // furthest stage reached.
    let current = stages.iter().rposition(|s| !matches!(s.status, "pending" | "conflict")).unwrap_or(0);
    let stopped = stages.iter().position(|s| s.status == "stopped");
    let (stage, status) = match stopped {
        Some(i) => (stages[i].stage, "stopped"),
        None if stages[2].status == "conflict" && current <= rank("dedupe") => ("dedupe", "conflict"),
        None => (stages[current].stage, stages[current].status),
    };
    Row {
        id: entry.id.clone(),
        title: entry.title.clone(),
        state: entry.state.clone(),
        source: entry.source.clone(),
        deadline: entry.deadline.clone(),
        stage,
        status,
        stages,
    }
}

fn reason(entry: &Entry, state: &str) -> String {
    let note = note_into(entry, state);
    if !note.is_empty() {
        return note;
    }
    let first = |key: &str| {
        entry
            .gate
            .as_ref()
            .and_then(|g| g.get(key))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .map(first_line)
    };
    first("reasons").or_else(|| first("questions")).unwrap_or_default()
}

fn join(head: &str, tail: &str) -> String {
    match (head.is_empty(), tail.is_empty()) {
        (_, true) => head.to_string(),
        (true, false) => tail.to_string(),
        _ => format!("{head} · {tail}"),
    }
}

/// Counts per current stage and status, in pipeline order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    pub total: usize,
    /// `{stage: {status: n}}` for the current stage of each row.
    pub by_stage: indexmap::IndexMap<&'static str, indexmap::IndexMap<&'static str, usize>>,
}

pub fn summarize(rows: &[Row]) -> Summary {
    let mut summary = Summary { total: rows.len(), ..Summary::default() };
    for stage in STAGES {
        summary.by_stage.insert(stage, indexmap::IndexMap::new());
    }
    for row in rows {
        let counts = summary.by_stage.entry(row.stage).or_default();
        *counts.entry(row.status).or_insert(0) += 1;
    }
    summary
}

/// Filters for [`rows`].
#[derive(Clone, Debug, Default)]
pub struct Filter<'a> {
    pub stage: Option<&'a str>,
    pub status: Option<&'a str>,
    /// Include entries in [`FINISHED`] states.
    pub all: bool,
}

/// Rows for every registry entry that passes `filter`, earliest deadline first.
pub fn rows(
    registry: &Registry,
    ledger: &Ledger,
    tracker: Option<&Tracker>,
    now: &str,
    filter: &Filter<'_>,
) -> Vec<Row> {
    let mut rows: Vec<Row> = registry
        .contests
        .values()
        .filter(|e| filter.all || !FINISHED.contains(&e.state.as_str()))
        .map(|e| row(e, ledger, tracker, now))
        .filter(|r| filter.stage.is_none_or(|s| r.stage == s))
        // `conflict` also matches a row that stopped elsewhere but still has a ledger/Notion match.
        .filter(|r| {
            filter.status.is_none_or(|s| r.status == s || (s == "conflict" && r.stages.iter().any(|st| st.status == s)))
        })
        .collect();
    rows.sort_by(|a, b| {
        a.deadline
            .as_deref()
            .unwrap_or("9999")
            .cmp(b.deadline.as_deref().unwrap_or("9999"))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// One mark per stage: `●` done, `◐` active, `○` waiting, `!` conflict, `✗` stopped, `·` pending.
pub fn marks(row: &Row) -> String {
    row.stages
        .iter()
        .map(|s| match s.status {
            "done" => '●',
            "active" => '◐',
            "waiting" => '○',
            "conflict" => '!',
            "stopped" => '✗',
            _ => '·',
        })
        .collect()
}

/// Korean label of a status.
pub fn status_label(status: &str) -> &'static str {
    match status {
        "done" => "완료",
        "waiting" => "대기",
        "active" => "진행",
        "stopped" => "멈춤",
        "conflict" => "중복 의심",
        _ => "전",
    }
}

/// Text for the list view: a funnel line, then one row per entry.
pub fn render_list(rows: &[Row], summary: &Summary, tracker: Option<&Tracker>) -> String {
    let mut out = Vec::new();
    let funnel: Vec<String> = summary
        .by_stage
        .iter()
        .map(|(stage, counts)| {
            let n: usize = counts.values().sum();
            let detail: Vec<String> = counts.iter().map(|(st, c)| format!("{} {c}", status_label(st))).collect();
            if detail.is_empty() {
                format!("{} 0", label(stage))
            } else {
                format!("{} {n} ({})", label(stage), detail.join(", "))
            }
        })
        .collect();
    out.push(format!("후보 {}건 · {}", summary.total, funnel.join(" → ")));
    out.push(match tracker {
        Some(t) if !t.exported_at.is_empty() => {
            format!("Notion 트래커 스냅샷: {}건 ({})", t.items.len(), t.exported_at)
        }
        Some(t) => format!("Notion 트래커 스냅샷: {}건", t.items.len()),
        None => "Notion 트래커 스냅샷 없음: 중복 확인은 제출 기록부만 봤다".to_string(),
    });
    out.push("표시: ● 완료 ◐ 진행 ○ 대기 ! 중복 의심 ✗ 멈춤 · 전 (수집·검증·중복·제작·제출)".to_string());
    if rows.is_empty() {
        out.push("(없음)".to_string());
        return out.join("\n");
    }
    let width = rows.iter().map(|r| r.id.chars().count()).max().unwrap_or(0);
    for r in rows {
        let current = r.stages.iter().find(|s| s.stage == r.stage).map(|s| s.detail.as_str()).unwrap_or("");
        let detail: String = current.chars().take(70).collect();
        let title: String = r.title.chars().take(40).collect();
        out.push(format!(
            "{:<width$} {} {:<14} {} — {}",
            r.id,
            marks(r),
            format!("{} {}", label(r.stage), status_label(r.status)),
            title,
            detail
        ));
    }
    out.join("\n")
}

/// Text for one entry: every stage and the history timeline.
pub fn render_one(row: &Row, events: &[Event]) -> String {
    let mut out = vec![format!("{} {} [{}]", row.id, row.title, row.state)];
    out.push(format!("지금: {} {}", label(row.stage), status_label(row.status)));
    for s in &row.stages {
        let detail = if s.detail.is_empty() { String::new() } else { format!(" — {}", s.detail) };
        out.push(format!("  {:<8} {:<6}{detail}", label(s.stage), status_label(s.status)));
    }
    if !events.is_empty() {
        out.push("이력:".to_string());
        for e in events {
            let note = if e.note.is_empty() { String::new() } else { format!(" — {}", e.note) };
            let from = e.from.as_deref().unwrap_or("-");
            out.push(format!("  {} [{}] {from} → {} ({}){note}", short_stamp(&e.at), label(e.stage), e.to, e.by));
        }
    }
    out.join("\n")
}

/// Load the ledger at its default path.
pub fn load_ledger() -> Result<Ledger> {
    ledger::load_at(&ledger::path())
}
