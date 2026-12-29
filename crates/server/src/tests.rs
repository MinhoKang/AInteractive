use super::*;
use crate::{Ports, store::Work, validation};
use axum::http::Request as HttpRequest;
use futures_util::StreamExt;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

const PORTS: Ports = Ports {
    api: 59201,
    web: 59200,
};
const THREAD: &str = "00000000-0000-4000-8000-000000000001";
fn fixture() -> (TempDir, Config) {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("Cargo.toml"), "").unwrap();
    let config = Config {
        ports: PORTS,
        home: root.join("home"),
        cli: root.join("bin/ai"),
        root,
    };
    (dir, config)
}
fn project(c: &Config) -> Value {
    json!({"name":"테스트","threadName":"대화","threadId":THREAD,"root":c.root,"origin":"http://localhost:59202"})
}
fn register(s: &Store, c: &Config) -> String {
    s.transaction(|db| db.configure(&project(c), None)).unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
fn comment() -> Value {
    json!({"id":Uuid::new_v4().to_string(),"body":"글씨가 너무 흐려요","target":{
        "tag":"button","selector":"button","label":"검색","role":"button","context":"메시지 전달",
        "path":"/chat","rect":{"width":60,"height":20,"y":10,"x":0.000001},"viewport":{"height":600,"width":800.0},
        "styles":{},"attributes":{"disabled":"false","type":"button"},"placeholder":{},"components":[]}})
}
fn grouped_comment(count: usize) -> Value {
    let mut input = comment();
    let extras = (1..count)
        .map(|i| {
            let mut item = input["target"].clone();
            item["selector"] = json!(format!("button.item-{i}"));
            item
        })
        .collect();
    input["target"]["additionalTargets"] = Value::Array(extras);
    input
}
fn enqueue(s: &Store, p: &str) -> String {
    s.transaction(|db| db.enqueue_v2(p, &comment())).unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
fn claim(s: &Store) -> Work {
    let Claim::Send(work) = s.claim().unwrap() else {
        panic!("전달할 작업 없음")
    };
    work
}
fn send_event(s: &Store, id: &str, w: &Work, status: &str, extra: Value) -> Result<Value> {
    let mut event =
        json!({"eventId":Uuid::new_v4().to_string(),"message":"작업 보고","status":status});
    if let Some(round) = s.get(id)?.get("round") {
        event["round"] = round.clone();
    }
    event
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    s.transaction(|db| db.event(id, &format!("Bearer {}", w.token), &event))
}

#[test]
fn task_title_is_optional_validated_and_part_of_retries() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let mut input = comment();
    for invalid in [
        json!("   "),
        json!("a\nb"),
        json!("가".repeat(121)),
        json!(false),
    ] {
        input["title"] = invalid;
        assert_eq!(s.enqueue(&p, &input).unwrap_err().0, 400);
    }
    input["title"] = json!("  버튼 상태 변경 ");
    let task = s.enqueue(&p, &input).unwrap();
    assert_eq!(task["title"], "버튼 상태 변경");
    assert_eq!(task["body"], input["body"]);
    assert_eq!(s.enqueue(&p, &input).unwrap(), task);
    input["title"] = json!("제목 변경");
    assert_eq!(s.enqueue(&p, &input).unwrap_err().0, 409);
}

#[test]
fn legacy_hash_and_snapshot_survive_reopen() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let input = comment();
    let conn = rusqlite::Connection::open(c.home.join("tasks.sqlite")).unwrap();
    let mut p = project(&c);
    p["id"] = json!(THREAD);
    conn.execute(
        "INSERT INTO projects(id,data) VALUES(?,?)",
        rusqlite::params![THREAD, p],
    )
    .unwrap();
    let mut a = s.transaction(|db| db.enqueue(THREAD, &input)).unwrap();
    assert_eq!(a["workflowVersion"], 3);
    a.as_object_mut().unwrap().shift_remove("workflowVersion");
    conn.execute("UPDATE tasks SET data=?", rusqlite::params![a])
        .unwrap();
    let hash: String = conn
        .query_row("SELECT original FROM tasks", [], |row| row.get(0))
        .unwrap();
    // Node JSON.stringify + createHash('sha256')로 계산한 기존 형식.
    assert_eq!(
        hash,
        "c4057af729dd29c77f8fbafe112015ccccf82118d4a163e16a5afac741fd166f"
    );
    drop(conn);
    drop(s);
    let s = Store::open(&c.home, PORTS).unwrap();
    assert_eq!(s.enqueue(THREAD, &input).unwrap(), a);
    let mut changed = input;
    changed["body"] = json!("다른 내용");
    assert_eq!(s.enqueue(THREAD, &changed).unwrap_err().0, 409);
    let work = claim(&s);
    assert_eq!(work.project, p);
    assert!(matches!(s.claim().unwrap(), Claim::Empty));
    assert!(work.annotation.get("workflowVersion").is_none());
    let id = a["id"].as_str().unwrap();
    let event = |status, extra| send_event(&s, id, &work, status, extra);
    event("in_progress", json!({"terminalId":"old"})).unwrap();
    event("needs_input", json!({})).unwrap();
    assert_eq!(
        event("in_progress", json!({"nextRound":true}))
            .unwrap_err()
            .0,
        409
    );
    let resumed = event("in_progress", json!({"eventId":"old.answer.1"})).unwrap();
    assert_eq!(resumed["terminalId"], "old");
    assert!(resumed.get("workflowVersion").is_none());
    let direct = json!({"worker":{
        "agent":"codex","model":"","summary":"수정","reason":"고정","checks":[]
    },"files":["src/app.css"]});
    assert_eq!(event("in_progress", direct).unwrap_err().0, 409);
    event("in_progress", json!({"files":["src/app.css"]})).unwrap();
    event("failed", json!({})).unwrap();
    s.action(id, "retry").unwrap();
    let retry = claim(&s);
    assert_eq!(retry.attempt, 2);
    assert!(retry.annotation.get("workflowVersion").is_none());
}

#[test]
fn grouped_targets_share_one_id_and_normalize_before_hashing() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let mut input = grouped_comment(20);
    let a = s.enqueue(&p, &input).unwrap();
    let id = a["id"].as_str().unwrap();
    let extras = &a["target"]["additionalTargets"];
    assert_eq!(extras.as_array().unwrap().len(), 19);
    assert_eq!(extras[18]["selector"], "button.item-19");
    assert_eq!(extras[18]["viewport"]["width"], 800);
    input["target"]["additionalTargets"][18]["viewport"] = json!({"width":800,"height":600});
    assert_eq!(s.enqueue(&p, &input).unwrap(), a);
    let mut changed = input.clone();
    changed["target"]["additionalTargets"][18]["label"] = json!("수정");
    assert_eq!(s.enqueue(&p, &changed).unwrap_err().0, 409);

    let patch = json!({"target":grouped_comment(2)["target"]});
    let updated = s.retarget(id, &patch).unwrap();
    assert_eq!(
        updated["target"],
        validation::target(&patch["target"]).unwrap()
    );
    assert_eq!(s.enqueue(&p, &input).unwrap(), updated);
    assert_eq!(s.list(&p).unwrap(), json!([updated]));
    let single = s
        .retarget(id, &json!({"target":comment()["target"]}))
        .unwrap();
    assert!(single["target"].get("additionalTargets").is_none());
}

#[test]
fn invalid_groups_fail_both_writes_without_partial_changes() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let id = enqueue(&s, &p);
    let before = s.list(&p).unwrap();
    let mut input = comment();
    let mut invalid = vec![
        Value::Null,
        json!({}),
        json!([]),
        json!([{"path":"/chat"}]),
        grouped_comment(21)["target"]["additionalTargets"].clone(),
    ];
    for (field, value) in [
        ("path", json!("/other")),
        ("additionalTargets", json!([comment()["target"]])),
        ("attributes", json!({"value":"private"})),
        ("label", json!("a@example.org")),
    ] {
        let mut group = grouped_comment(3)["target"]["additionalTargets"].clone();
        group[1][field] = value;
        invalid.push(group);
    }
    for extra in invalid {
        input["target"]["additionalTargets"] = extra;
        assert_eq!(s.enqueue(&p, &input).unwrap_err().0, 400);
        assert_eq!(
            s.retarget(&id, &json!({"target":input["target"]}))
                .unwrap_err()
                .0,
            400
        );
    }
    assert_eq!(s.list(&p).unwrap(), before);
}

#[test]
fn restart_preserves_lock_and_accepts_late_reply() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let q = register(&s, &c);
    let a = enqueue(&s, &p);
    let b = enqueue(&s, &q);
    let first = claim(&s);
    assert!(matches!(s.claim().unwrap(), Claim::Empty));
    drop(s);
    let s = Store::open(&c.home, PORTS).unwrap();
    assert_eq!(s.get(&a).unwrap()["status"], "uncertain");
    assert_eq!(s.get(&b).unwrap()["status"], "queued");
    assert!(matches!(s.claim().unwrap(), Claim::Empty));
    assert_eq!(s.action(&a, "retry").unwrap_err().0, 409);
    assert_eq!(
        send_event(&s, &b, &first, "failed", json!({}))
            .unwrap_err()
            .0,
        401
    );
    assert_eq!(
        send_event(&s, &a, &first, "failed", json!({"message":first.token}))
            .unwrap_err()
            .0,
        400
    );
    send_event(&s, &a, &first, "failed", json!({})).unwrap();
    assert_eq!(claim(&s).annotation["id"], b);
    assert!(matches!(s.claim().unwrap(), Claim::Empty));
}

#[tokio::test]
async fn dispatch_failure_cancel_retry_and_stale_callbacks() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let (p, id) = {
        let s = app.store().unwrap();
        let p = register(&s, &app.config);
        let id = enqueue(&s, &p);
        (p, id)
    };
    let calls = std::cell::Cell::new(0);
    let auth = std::cell::RefCell::new(String::new());
    app.drain_once(async |_, work| {
        calls.set(calls.get() + 1);
        *auth.borrow_mut() = format!("Bearer {}", work.token);
        Err(INTERNAL)
    })
    .await
    .unwrap();
    assert_eq!(calls.get(), 1);
    let s = app.store().unwrap();
    let a = s.get(&id).unwrap();
    assert_eq!(a["status"], "uncertain");
    assert_eq!(a["events"][2]["message"], SEND_FAILED);
    assert_eq!(s.authenticate(&id, &auth.borrow()).unwrap()["attempt"], 1);
    let confirm = json!({"confirmed":true,"lastEventId":a["events"].as_array().unwrap().last().unwrap()["id"]});
    assert_eq!(
        s.cancel(&id, &json!({"confirmed":true})).unwrap_err().0,
        400
    );
    let remap = json!({"threadId":Uuid::new_v4().to_string()});
    assert_eq!(s.configure(&remap, Some(&p)).unwrap_err().0, 409);
    s.transaction(|db| db.cancel(&id, &confirm)).unwrap();
    assert_eq!(s.authenticate(&id, &auth.borrow()).unwrap_err().0, 401);
    s.transaction(|db| db.action(&id, "retry")).unwrap();
    let retry = claim(&s);
    assert_eq!(retry.attempt, 2);
    assert_eq!(s.cancel(&id, &confirm).unwrap_err().0, 409);
    assert!(!s.uncertain(&id, 1, SEND_FAILED).unwrap());
    assert_eq!(s.get(&id).unwrap()["status"], "dispatched");
    send_event(&s, &id, &retry, "in_progress", json!({})).unwrap();
    assert!(!s.uncertain(&id, 2, SEND_FAILED).unwrap());
    assert_eq!(s.get(&id).unwrap()["status"], "in_progress");
    send_event(&s, &id, &retry, "failed", json!({})).unwrap();
    s.configure(&remap, Some(&p)).unwrap();
    assert_eq!(s.action(&id, "retry").unwrap_err().0, 409);
}

fn report_start(app: &App, id: &str, auth: &str) -> Value {
    let event = json!({
        "eventId": Uuid::new_v4().to_string(),
        "status": "in_progress",
        "message": "작업 시작"
    });
    app.store()
        .unwrap()
        .transaction(|db| db.event(id, auth, &event))
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn queued_resume_warning_marks_unclaimed_attempt_uncertain_immediately() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let id = {
        let s = app.store().unwrap();
        enqueue(&s, &register(&s, &app.config))
    };
    let stderr = format!(
        "notice\nWarning: message was queued, but could not resume thread {THREAD}: thread/resume failed: fixture detail\n"
    );
    let calls = std::cell::Cell::new(0);
    app.drain_once(async |_, _| {
        calls.set(calls.get() + 1);
        Ok(dispatch::delivery(THREAD, stderr.as_bytes()))
    })
    .await
    .unwrap();
    assert_eq!(calls.get(), 1);
    let a = app.store().unwrap().get(&id).unwrap();
    assert_eq!(a["status"], "uncertain");
    assert_eq!(a["events"][2]["message"], RESUME_FAILED);
    assert!(!a.to_string().contains("fixture detail"));
}

#[tokio::test(start_paused = true)]
async fn dispatch_success_times_out_from_dispatch_and_accepts_late_start() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let id = {
        let s = app.store().unwrap();
        let p = register(&s, &app.config);
        let id = enqueue(&s, &p);
        enqueue(&s, &p);
        id
    };
    let auth = std::cell::OnceCell::new();
    let start = tokio::time::Instant::now();
    app.drain_once(async |_, work| {
        assert!(auth.set(format!("Bearer {}", work.token)).is_ok());
        tokio::time::sleep(Duration::from_secs(40)).await;
        Ok(dispatch::delivery(THREAD, b"Warning: unrelated warning\n"))
    })
    .await
    .unwrap();
    tokio::time::sleep_until(start + Duration::from_secs(89)).await;
    assert_eq!(
        app.store().unwrap().get(&id).unwrap()["status"],
        "dispatched"
    );
    let mut events = app.events().into_body().into_data_stream();
    events.next().await.unwrap().unwrap();
    assert_eq!(events.next().await.unwrap().unwrap(), "data: {}\n\n");
    assert_eq!(start.elapsed(), Duration::from_secs(90));

    let a = app.store().unwrap().get(&id).unwrap();
    assert_eq!(a["status"], "uncertain");
    assert_eq!(a["events"][2]["message"], CLAIM_TIMEOUT);
    assert_ne!(CLAIM_TIMEOUT, SEND_FAILED);
    assert!(matches!(
        app.store().unwrap().claim().unwrap(),
        Claim::Empty
    ));
    let late = report_start(&app, &id, auth.get().unwrap());
    assert_eq!(late["status"], "in_progress");
}

#[tokio::test(start_paused = true)]
async fn dispatch_timers_ignore_retry_and_started_work_without_sse() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let id = {
        let s = app.store().unwrap();
        enqueue(&s, &register(&s, &app.config))
    };
    app.drain_once(async |_, _| Ok(dispatch::Delivery::Queued))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(20)).await;
    {
        let s = app.store().unwrap();
        let a = s.get(&id).unwrap();
        let confirm = json!({"confirmed":true,"lastEventId":a["events"][1]["id"]});
        s.transaction(|db| db.cancel(&id, &confirm)).unwrap();
        s.transaction(|db| db.action(&id, "retry")).unwrap();
    }
    let auth = std::cell::OnceCell::new();
    app.drain_once(async |_, work| {
        assert_eq!(work.attempt, 2);
        assert!(auth.set(format!("Bearer {}", work.token)).is_ok());
        Ok(dispatch::Delivery::Queued)
    })
    .await
    .unwrap();
    let updates = app.updates.subscribe();
    tokio::time::sleep(Duration::from_secs(71)).await;
    assert!(!updates.has_changed().unwrap());
    assert_eq!(
        app.store().unwrap().get(&id).unwrap()["status"],
        "dispatched"
    );
    let started = report_start(&app, &id, auth.get().unwrap());
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert!(!updates.has_changed().unwrap());
    assert_eq!(app.store().unwrap().get(&id).unwrap(), started);
}

#[test]
fn event_order_deduplication_worker_binding_and_checks() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let id = enqueue(&s, &p);
    let w = claim(&s);
    let event = |status: &str, extra: Value| send_event(&s, &id, &w, status, extra);
    assert_eq!(event("review_required", json!({})).unwrap_err().0, 409);
    let start = json!({"terminalId":"t1","eventId":"a".repeat(64)});
    event("in_progress", start.clone()).unwrap();
    event("needs_input", json!({})).unwrap();
    assert_eq!(
        event("in_progress", start.clone()).unwrap()["status"],
        "needs_input"
    );
    assert_eq!(event("failed", start).unwrap_err().0, 409);
    assert_eq!(
        event("in_progress", json!({"terminalId":"t2"}))
            .unwrap_err()
            .0,
        409
    );
    event("in_progress", json!({})).unwrap();
    symlink("..", c.root.join("escape")).unwrap();
    for file in ["../x", "/x", "escape/x", ".GiT/config", "a//b", "ab\\cd"] {
        assert_eq!(
            event("verifying", json!({"files":[file]})).unwrap_err().0,
            400
        );
    }
    assert_eq!(
        event("verifying", json!({"files":["src/Button.ts"]}))
            .unwrap_err()
            .0,
        409
    );
    assert_eq!(event("verifying", json!({})).unwrap_err().0, 409);
    let result = json!({"eventId":"result","terminalId":"t1","files":["src/Button.ts"],"worker":{
        "agent":"codex","model":"gpt-5","summary":"수정 완료","reason":"고정",
        "checks":[{"name":"스타일","status":"passed"}]}});
    let mut other = result.clone();
    other["worker"]["agent"] = json!("gemini");
    assert_eq!(event("in_progress", other.clone()).unwrap_err().0, 400);
    other["worker"]["model"] = json!("gemini-4-neon-high");
    assert_eq!(event("in_progress", other).unwrap_err().0, 409);
    for (field, value) in [
        ("reason", json!("token=secret")),
        ("extra", json!("bad")),
        ("checks", json!([{"name":"검증","status":"ok"}])),
    ] {
        let mut bad = result.clone();
        bad["worker"][field] = value;
        assert_eq!(event("in_progress", bad).unwrap_err().0, 400);
    }
    let saved = event("in_progress", result.clone()).unwrap();
    assert_eq!(saved["worker"], result["worker"]);
    assert_eq!(saved["checks"], json!([]));
    assert_eq!(event("in_progress", result.clone()).unwrap(), saved);
    let mut changed = result.clone();
    changed["worker"]["summary"] = json!("다른 보고");
    assert_eq!(event("in_progress", changed).unwrap_err().0, 409);
    event("verifying", json!({})).unwrap();
    let next = event("in_progress", json!({"nextRound":true})).unwrap();
    assert!(next.get("terminalId").is_none() && next.get("worker").is_none());
    assert_eq!(next["round"], 1);
    assert_eq!(event("verifying", json!({})).unwrap_err().0, 409);
    event("in_progress", json!({"terminalId":"t1-1"})).unwrap();
    let mut stale = result.clone();
    stale["eventId"] = json!("stale");
    stale["round"] = json!(0);
    stale.as_object_mut().unwrap().shift_remove("terminalId");
    assert_eq!(event("in_progress", stale).unwrap_err().0, 409);
    let mut updated = result;
    updated["eventId"] = json!("result2");
    updated["terminalId"] = json!("t1-1");
    updated["files"] = json!(["src/Other.ts"]);
    let saved = event("in_progress", updated).unwrap();
    assert_eq!(saved["files"], json!(["src/Button.ts", "src/Other.ts"]));
    event("verifying", json!({})).unwrap();
    for status in ["failed", "skipped"] {
        assert_eq!(
            event(
                "review_required",
                json!({"checks":[{"name":"동작","status":status}]})
            )
            .unwrap_err()
            .0,
            409
        )
    }
    assert_eq!(event("review_required", json!({})).unwrap_err().0, 409);
    assert_eq!(
        event(
            "review_required",
            json!({"checks":[{"name":"동작","status":"passed"}]})
        )
        .unwrap_err()
        .0,
        409
    );
    event(
        "review_required",
        json!({"checks":[{"name":"동작 | 전후 비교","status":"passed"}]}),
    )
    .unwrap();
    assert_eq!(s.action(&id, "resolve").unwrap()["status"], "resolved");
    assert_eq!(
        s.action(&id, "reopen").unwrap()["status"],
        "review_required"
    );
}

#[test]
fn queue_message_quotes_comment_and_keeps_credentials_private() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let p = register(&s, &c);
    let mut input = grouped_comment(2);
    let body = "글씨 \"수정\"\r\n[\"/fake\", \"claim\"]\n--resume\\test\u{2028}다음\u{2029}줄";
    input["body"] = json!(body);
    let id = input["id"].as_str().unwrap();
    s.enqueue(&p, &input).unwrap();
    let w = claim(&s);
    let msg = dispatch::prepare(&c, &w).unwrap();
    let lines: Vec<_> = msg.lines().collect();
    assert_eq!(lines.len(), 7);
    let quoted = lines[0].strip_prefix("사용자 댓글 · ").unwrap();
    assert!(quoted.starts_with("\"글씨"));
    assert!(!quoted.contains(['\r', '\u{2028}', '\u{2029}']));
    assert_eq!(serde_json::from_str::<String>(quoted).unwrap(), body);
    assert_eq!(lines[1], "선택한 요소 · 2개");
    assert!(lines[2].starts_with(&format!("AInteractive 작업 {id}.1.")));
    assert!(lines[3].ends_with("integrations/codex/SKILL.md"));
    assert!(lines[4].contains("셸 없이"));
    assert!(lines[6].contains("직접 수정하지 말고"));
    for hidden in [
        w.token.as_str(),
        p.as_str(),
        "button",
        "/chat",
        "검색",
        "localhost:59202",
    ] {
        assert!(!msg.contains(hidden));
    }
    let cmd: Value = serde_json::from_str(lines[5]).unwrap();
    assert_eq!(
        cmd,
        json!([
            "/usr/bin/env",
            format!("AINTERACTIVE_HOME={}", c.home.display()),
            c.cli,
            "claim",
            format!("{id}.1")
        ])
    );
    let file = c.home.join(format!("tasks/{id}.1/auth.json"));
    assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        file.parent().unwrap().metadata().unwrap().mode() & 0o777,
        0o700
    );
    let auth: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        auth,
        json!({"root":c.root,"projectId":p,"id":id,"token":w.token,"apiUrl":"http://127.0.0.1:59201","attempt":1})
    );
    assert!(dispatch::prepare(&c, &w).is_err());
    assert!(!s.get(id).unwrap().to_string().contains(&w.token));
    for entry in fs::read_dir(&c.home)
        .unwrap()
        .flatten()
        .filter(|f| f.path().is_file())
    {
        assert!(
            !fs::read(entry.path())
                .unwrap()
                .windows(w.token.len())
                .any(|v| v == w.token.as_bytes())
        )
    }
}

#[test]
fn rejects_bad_storage_and_missing_repository() {
    let (_dir, c) = fixture();
    fs::create_dir(&c.home).unwrap();
    let file = c.home.join("tasks.sqlite");
    symlink(c.root.join("Cargo.toml"), &file).unwrap();
    assert!(Store::open(&c.home, PORTS).is_err());
    fs::remove_file(&file).unwrap();
    fs::write(&file, "").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Store::open(&c.home, PORTS).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let s = Store::open(&c.home, PORTS).unwrap();
    let id = enqueue(&s, &register(&s, &c));
    fs::remove_file(c.root.join("Cargo.toml")).unwrap();
    assert!(matches!(s.claim().unwrap(), Claim::Skipped));
    assert_eq!(s.get(&id).unwrap()["status"], "failed");
}

#[test]
fn validates_local_project_and_minimal_target() {
    let (_dir, c) = fixture();
    for (key, value) in [
        ("root", "/"),
        ("root", "relative"),
        ("threadId", "--help"),
        ("origin", "http://localhost:59200"),
        ("origin", "http://127.0.0.1:59201"),
        ("origin", "http://localhost.evil:4312"),
        ("origin", "http://localhost:4312/path"),
    ] {
        let mut p = project(&c);
        p[key] = json!(value);
        assert!(validation::project(&p, None, PORTS).is_err());
    }
    for (key, value) in [
        ("path", json!("/?q=student")),
        ("attributes", json!({"value":"학생"})),
        ("attributes", json!({"aria-busy":"yes"})),
        ("styles", json!({"color":"url(secret)"})),
        ("selector", json!("input[value=x]")),
        ("html", json!("<div>")),
        ("label", json!("a@example.org")),
        ("rect", json!({"x":0,"y":0,"height":1,"width":-1})),
    ] {
        let mut t = comment()["target"].clone();
        t[key] = value;
        assert!(validation::target(&t).is_err(), "{key}");
    }
}

#[test]
fn approval_is_one_use_expires_and_fails_closed_without_tty() {
    let mut gate = Approval::default();
    let mut input = json!({});
    assert_eq!(
        gate.check(&mut input, |_| Err(std::io::ErrorKind::NotFound.into()))
            .unwrap_err()
            .0,
        503
    );
    assert_eq!(gate.check(&mut input, |_| Ok(())).unwrap_err().0, 403);
    let code = gate.0.as_ref().unwrap().0.clone();
    assert_eq!(code.len(), 32);
    gate.0.as_mut().unwrap().1 = Instant::now();
    input["approvalCode"] = json!(code);
    assert_eq!(gate.check(&mut input, |_| Ok(())).unwrap_err().0, 403);
    let fresh = gate.0.as_ref().unwrap().0.clone();
    assert_ne!(code, fresh);
    input["approvalCode"] = json!(fresh);
    gate.check(&mut input, |_| panic!()).unwrap();
    assert_eq!(input, json!({}));
    input["approvalCode"] = json!(fresh);
    assert_eq!(gate.check(&mut input, |_| Ok(())).unwrap_err().0, 403);
}

async fn request(
    app: &Arc<App>,
    web: bool,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response {
    let mut req = HttpRequest::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(
            "127.0.0.1:49200".parse::<SocketAddr>().unwrap(),
        ));
    for (k, v) in headers {
        req = req.header(*k, *v)
    }
    let response = app
        .router(web)
        .oneshot(req.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    response
}
#[tokio::test]
async fn api_checks_hosts_origins_limits_and_internal_token_before_mutation() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let probe = Arc::new(OnceCell::new_with(Some((false, true))));
    *app.health.lock().unwrap() = Arc::downgrade(&probe);
    let res = request(
        &app,
        true,
        "GET",
        "/api/health",
        &[("host", "localhost:59200")],
        "",
    )
    .await;
    let data: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1024).await.unwrap()).unwrap();
    assert_eq!(data, json!({"codex":false,"herdr":true,"csrf":app.csrf}));
    let mut h = [
        ("host", "localhost:59200"),
        ("origin", "http://localhost:59200"),
        ("X-CSRF-Token", app.csrf.as_str()),
        ("content-type", "application/json"),
    ];
    for (idx, bad) in [
        (0, "localhost:4310"),
        (0, "bad:59200"),
        (1, ""),
        (1, "http://localhost:59202"),
        (2, "bad"),
    ] {
        let mut overrides = h;
        overrides[idx].1 = bad;
        assert_eq!(
            request(&app, true, "POST", "/api/projects", &overrides, "{}")
                .await
                .status(),
            403
        )
    }
    assert!(app.approval.lock().unwrap().0.is_none());
    assert_eq!(
        request(&app, true, "POST", "/api/projects", &h, &"x".repeat(65537))
            .await
            .status(),
        413
    );
    *app.approval.lock().unwrap() = Approval(Some((
        "1234".into(),
        Instant::now() + Duration::from_secs(2),
    )));
    let mut p = project(&app.config);
    p["approvalCode"] = json!("1234");
    let res = request(&app, true, "POST", "/api/projects", &h, &p.to_string()).await;
    assert_eq!(res.status(), 200);
    assert!(app.approval.lock().unwrap().0.is_none());
    let p: Value = serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
    assert!(p.get("approvalCode").is_none());
    let path = format!("/api/projects/{}/annotations", p["id"].as_str().unwrap());
    let a = comment();
    let mut oversized = grouped_comment(20);
    for item in oversized["target"]["additionalTargets"]
        .as_array_mut()
        .unwrap()
    {
        item["components"] = json!(vec!["가".repeat(120); 12]);
    }
    assert_eq!(
        request(&app, true, "POST", &path, &h, &oversized.to_string())
            .await
            .status(),
        413
    );
    assert_eq!(
        request(&app, true, "POST", &path, &h, &a.to_string())
            .await
            .status(),
        200
    );
    let patch_path = format!("/api/annotations/{}", a["id"].as_str().unwrap());
    let patch = json!({"target":oversized["target"]});
    assert_eq!(
        request(&app, true, "PATCH", &patch_path, &h, &patch.to_string())
            .await
            .status(),
        413
    );
    let w = claim(&app.store().unwrap());
    let url = format!("/internal/tasks/{}", a["id"].as_str().unwrap());
    assert_eq!(request(&app, true, "GET", &url, &h, "").await.status(), 403);
    h[0].1 = "127.0.0.1:59201";
    assert_eq!(
        request(&app, false, "GET", &url, &h, "").await.status(),
        403
    );
    assert_eq!(
        request(&app, false, "GET", &url, &h[..1], "")
            .await
            .status(),
        401
    );
    let auth = format!("Bearer {}", w.token);
    let internal = [h[0], ("authorization", auth.as_str()), h[3]];
    assert_eq!(
        request(&app, false, "GET", &url, &internal, "")
            .await
            .status(),
        200
    );
    let report = json!({"status":"in_progress","message":"작업 시작","eventId":"1"});
    assert_eq!(
        request(
            &app,
            false,
            "POST",
            &format!("{url}/events"),
            &internal,
            &report.to_string()
        )
        .await
        .status(),
        409
    );
    let delegate = format!("{url}/delegate");
    assert_eq!(
        request(&app, true, "POST", &delegate, &internal, "{}")
            .await
            .status(),
        403
    );
    assert_eq!(
        request(&app, false, "POST", &delegate, &internal, "{}")
            .await
            .status(),
        200
    );
    assert_eq!(
        request(&app, false, "POST", &delegate, &internal, "{}")
            .await
            .status(),
        409
    );
}

#[tokio::test]
async fn static_files_and_sse_are_scoped_to_the_right_listener() {
    let (_dir, c) = fixture();
    let public = c.root.join("public");
    fs::create_dir_all(public.join("pkg")).unwrap();
    fs::write(public.join("index.html"), "SPA").unwrap();
    fs::write(public.join("pkg/web_bg.wasm"), b"wasm").unwrap();
    symlink("../Cargo.toml", public.join("linked.js")).unwrap();
    let app = App::new(c).unwrap();
    let h = [("host", "localhost:59200")];
    let res = request(&app, true, "GET", "/pkg/web_bg.wasm", &h, "").await;
    assert_eq!(res.headers()["content-type"], "application/wasm");
    let res = request(&app, true, "GET", "/projects/abc", &h, "").await;
    assert_eq!(to_bytes(res.into_body(), 32).await.unwrap(), "SPA");
    for path in [
        "/linked.js",
        "/../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/Cargo.toml",
        "/api/bad",
        "/pkg/missing.js",
    ] {
        assert_eq!(
            request(&app, true, "GET", path, &h, "").await.status(),
            404,
            "{path}"
        );
    }
    assert_eq!(
        request(
            &app,
            false,
            "GET",
            "/index.html",
            &[("host", "localhost:59201")],
            ""
        )
        .await
        .status(),
        404
    );
    for _ in 0..2 {
        let res = request(&app, true, "GET", "/api/events", &h, "").await;
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        let mut stream = res.into_body().into_data_stream();
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            "retry: 2000\ndata: {}\n\n"
        );
        app.updates.send_replace(());
        assert_eq!(stream.next().await.unwrap().unwrap(), "data: {}\n\n");
    }
}

#[tokio::test]
async fn preview_requires_csrf_and_registered_project() {
    let (_dir, c) = fixture();
    let app = App::new(c).unwrap();
    let path = format!("/api/projects/{THREAD}/preview");
    let headers = [
        ("host", "localhost:59200"),
        ("origin", "http://localhost:59200"),
        ("x-csrf-token", &app.csrf),
    ];
    assert_eq!(
        request(&app, true, "POST", &path, &headers[..2], "")
            .await
            .status(),
        403
    );
    register(&app.store().unwrap(), &app.config);
    assert_eq!(
        request(&app, true, "POST", &path, &headers, "")
            .await
            .status(),
        404
    );
}

#[test]
fn execution_validation_snapshot_and_retry() {
    let (_dir, c) = fixture();
    let s = Store::open(&c.home, PORTS).unwrap();
    let mut p = project(&c);
    let codex = json!({"agent":"codex","model":"","effort":""});
    let gemini = json!({"agent":"gemini","model":"gemini-4-neon-high","effort":""});
    let default_gemini = json!({"agent":"gemini","model":"","effort":""});
    let execution =
        json!({"orchestrator":codex,"mode":"priority","workers":[gemini,codex],"backend":"herdr"});
    p["execution"] = execution.clone();
    for (pointer, value) in [
        ("/execution", Value::Null),
        ("/execution/workers", json!([])),
        ("/execution/workers", json!([default_gemini, gemini])),
        ("/execution/workers", json!([gemini, default_gemini])),
        ("/execution/mode", json!("fixed")),
        ("/execution/mode", json!("random")),
        ("/execution/orchestrator/agent", json!("unknown")),
        (
            "/execution/orchestrator",
            json!({"agent":"gemini","model":"gpt-5","effort":""}),
        ),
        (
            "/execution/orchestrator",
            json!({"agent":"gemini","model":"","effort":"high"}),
        ),
        ("/execution/backend", json!("bash")),
        ("/execution/workers/0/model", json!("--help")),
        ("/execution/workers/0/model", json!("gpt-5.4")),
        ("/execution/workers/1/model", json!("gemini-4-neon-high")),
        ("/execution/workers/0/effort", json!("high")),
        ("/execution/workers/1/effort", json!("other")),
    ] {
        let mut bad = p.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert_eq!(s.configure(&bad, None).unwrap_err().0, 400);
    }
    let mut defaults = execution.clone();
    defaults["workers"][0] = default_gemini;
    assert!(validation::execution(&defaults).is_ok());
    assert_eq!(
        validation::worker_model(&defaults["workers"][0]),
        "gemini-4-neon-high"
    );
    let project = s.configure(&p, None).unwrap();
    let pid = project["id"].as_str().unwrap();
    let id = enqueue(&s, pid);
    let mut changed = execution.clone();
    changed["mode"] = json!("fixed");
    changed["workers"] = json!([codex]);
    s.configure(&json!({"execution":changed}), Some(pid))
        .unwrap();
    let w = claim(&s);
    assert_eq!(w.project["execution"], execution);
    let event = |status, extra| send_event(&s, &id, &w, status, extra);
    event("in_progress", json!({"terminalId":"worker"})).unwrap();
    event("needs_input", json!({})).unwrap();
    event("in_progress", json!({"nextRound":true})).unwrap();
    event("in_progress", json!({"terminalId":"worker-1"})).unwrap();
    event("in_progress",json!({"worker":{"agent":"gemini","model":"gemini-4-neon-high","reason":"우선순위","summary":"수정","checks":[{"name":"검사","status":"failed"}]},"files":["src/a.css"]})).unwrap();
    assert_eq!(event("verifying", json!({})).unwrap_err().0, 409);
    assert_eq!(
        event(
            "review_required",
            json!({"checks":[{"name":"화면 | 통과","status":"passed"}]})
        )
        .unwrap_err()
        .0,
        409
    );
    event("failed", json!({})).unwrap();
    let a = s.action(&id, "retry").unwrap();
    for k in ["terminalId", "worker", "round"] {
        assert!(a.get(k).is_none());
    }
    assert_eq!(a["files"], json!([]));
    assert_eq!(claim(&s).project["execution"], execution);
    assert_eq!(event("in_progress", json!({})).unwrap_err().0, 401);
}

#[tokio::test]
async fn agents_are_on_demand_protected_bounded_and_short_lived() {
    let (_dir, c) = fixture();
    let bin = c.cli.with_file_name("ai-catalog");
    fs::create_dir(bin.parent().unwrap()).unwrap();
    let expected = json!({"agents":[{"agent":"codex","available":true,"remaining":35,"resetAt":null,
        "models":[{"id":"gpt-5","name":"GPT","efforts":["high"]}]}]});
    fs::write(&bin, format!("#!/bin/sh\necho '{expected}'\n")).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let app = App::new(c).unwrap();
    let host = ("host", "localhost:59200");
    let res = request(
        &app,
        true,
        "GET",
        "/api/agents",
        &[host, ("origin", "http://bad")],
        "",
    )
    .await;
    assert_eq!(res.status(), 403);
    assert!(app.catalog.lock().await.is_none());
    let res = request(&app, true, "GET", "/api/agents", &[host], "").await;
    let data: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(data, expected);
    fs::write(
        &bin,
        "#!/bin/sh\necho '{\"agents\":[],\"secret\":\"private\"}'\n",
    )
    .unwrap();
    assert_eq!(app.agents().await, expected);
    app.catalog.lock().await.as_mut().unwrap().0 -= Duration::from_secs(11);
    assert_eq!(app.agents().await, json!({"agents":[]}));
    let mut invalid = expected;
    invalid["agents"][0]["remaining"] = json!(101);
    assert!(validation::catalog(&invalid).is_err());
}

mod scheduler {
    use super::*;
    use crate::store::Job;
    use std::os::unix::fs::OpenOptionsExt;

    fn ready() -> Value {
        json!({"ready":true,"reason":"실행 가능"})
    }
    fn paused() -> Value {
        json!({"ready":false,"reason":"메모리 부족"})
    }
    fn next(s: &Store) -> Job {
        s.reserve(&ready()).unwrap().expect("실행 대기 작업")
    }
    fn auth(w: &Work) -> String {
        format!("Bearer {}", w.token)
    }
    fn delegate(s: &Store, w: &Work, input: Value) -> Result<Value> {
        s.transaction(|db| db.delegate(w.annotation["id"].as_str().unwrap(), &auth(w), &input))
    }
    fn submit(s: &Store, p: &str) -> Work {
        let a = s.enqueue(p, &comment()).unwrap();
        let w = claim(s);
        assert_eq!(w.annotation["id"], a["id"]);
        assert_eq!(a["workflowVersion"], 3);
        delegate(s, &w, json!({})).unwrap();
        w
    }
    fn files(c: &Config, paths: &[&str]) {
        for name in paths {
            let path = c.root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "before").unwrap();
        }
    }
    fn batch(paths: &[&str]) -> Value {
        let tasks: Vec<_> = paths
            .iter()
            .map(|f| json!({"instruction":"수정","files":[f]}))
            .collect();
        json!({"tasks":tasks})
    }
    fn edited(path: &str, status: &str) -> Value {
        json!({"status":"edited","agent":"codex","model":"gpt-5","reason":"고정","summary":"수정",
            "files":[path],"checks":[{"name":"검사 | 검증","status":status}]})
    }
    fn reviewed() -> Value {
        json!({"summary":"수정 확인","checks":[{"name":"조건 | 전후 비교","status":"passed"}]})
    }
    fn private_json(path: &Path, value: &Value) {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(value.to_string().as_bytes())
            .unwrap();
    }
    fn limits(s: &Store, p: &str, leads: u8, workers: u8) {
        let mut v = validation::settings(&json!({})).unwrap();
        v["maxLeads"] = json!(leads);
        v["maxWorkersPerLead"] = json!(workers);
        v["lead"] = json!({"agent":"gemini","model":"","effort":""});
        s.configure(&json!({"execution":v}), Some(p)).unwrap();
    }

    #[test]
    fn busy_initial_delivery_backs_off_and_invalidates_old_credentials() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let a = s.enqueue(&p, &comment()).unwrap();
        let id = a["id"].as_str().unwrap();
        let conn = rusqlite::Connection::open(c.home.join("tasks.sqlite")).unwrap();
        for attempt in 1..=3 {
            let w = claim(&s);
            assert_eq!(w.attempt, attempt);
            s.busy(id, attempt).unwrap();
            assert_eq!(s.authenticate(id, &auth(&w)).unwrap_err().0, 401);
            assert!(matches!(s.claim().unwrap(), Claim::Empty));
            conn.execute("UPDATE deliveries SET retry_at=0", [])
                .unwrap();
        }
        assert_eq!(s.get(id).unwrap()["status"], "failed");
        assert!(matches!(s.claim().unwrap(), Claim::Empty));
    }

    #[test]
    fn v2_excludes_v3_and_rejects_supervisor_commands_after_reopen() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let old = enqueue(&s, &p);
        let a = s.enqueue(&p, &comment()).unwrap();
        let w = claim(&s);
        assert_eq!(w.annotation["workflowVersion"], 2);
        drop(s);
        let s = Store::open(&c.home, PORTS).unwrap();
        assert!(matches!(s.claim().unwrap(), Claim::Empty));
        assert_eq!(delegate(&s, &w, json!({})).unwrap_err().0, 409);
        send_event(&s, &old, &w, "failed", json!({})).unwrap();
        let current = claim(&s);
        assert_eq!(current.annotation["id"], a["id"]);
        s.uncertain(a["id"].as_str().unwrap(), 1, "확인 대기")
            .unwrap();
        delegate(&s, &current, json!({})).unwrap();
        enqueue(&s, &p);
        assert!(matches!(s.claim().unwrap(), Claim::Empty));
    }

    #[test]
    fn fifo_skips_blocked_projects_live_limits_and_models_stay_scoped() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let q = register(&s, &c);
        for n in [json!(0), json!(9), json!(1.5), json!("1"), Value::Null] {
            assert!(s.limits(&json!({"maxLeads":n,"maxWorkers":2})).is_err());
            let mut v = validation::settings(&json!({})).unwrap();
            v["maxWorkersPerLead"] = n;
            assert!(validation::execution(&v).is_err());
        }
        let first = submit(&s, &p);
        let second = submit(&s, &p);
        let third = submit(&s, &q);
        assert_eq!(delegate(&s, &first, json!({})).unwrap_err().0, 409);
        assert_eq!(
            s.delegate(
                second.annotation["id"].as_str().unwrap(),
                &auth(&third),
                &json!({})
            )
            .unwrap_err()
            .0,
            401
        );
        assert!(s.reserve(&paused()).unwrap().is_none());
        let status = s.scheduler(&paused()).unwrap();
        assert_eq!(status["queue"][0]["reason"], "메모리 부족");
        assert_eq!(status["maxLeads"], 2);
        assert_eq!(status["maxWorkers"], 3);
        let a = next(&s);
        assert_eq!(a.task, first.annotation["id"]);
        assert_eq!(
            a.request["execution"]["lead"],
            json!({"agent":"codex","model":"","effort":""})
        );
        let b = next(&s);
        assert_eq!(b.task, third.annotation["id"]);
        assert!(s.reserve(&ready()).unwrap().is_none());
        limits(&s, &p, 2, 2);
        s.limits(&json!({"maxLeads":3,"maxWorkers":3})).unwrap();
        let c = next(&s);
        assert_eq!(c.task, second.annotation["id"]);
        assert_eq!(c.request["execution"]["lead"]["agent"], "codex");
        assert_eq!(c.request["maxWorkers"], 2);
        s.complete(&a, Err(INTERNAL)).unwrap();
        submit(&s, &p);
        assert_eq!(
            next(&s).request["execution"]["lead"]["model"],
            "gemini-4-neon-high"
        );
    }

    #[test]
    fn whole_batch_held_through_review_and_reacquisition_checks_prior_hashes() {
        let (_dir, c) = fixture();
        files(&c, &["src/a.ts", "src/b.ts", "src/c.ts"]);
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        limits(&s, &p, 2, 1);
        submit(&s, &p);
        submit(&s, &p);
        let a = next(&s);
        let b = next(&s);
        s.complete(&a, Ok(batch(&["src/a.ts", "src/b.ts"])))
            .unwrap();
        s.complete(&b, Ok(batch(&["src/b.ts", "src/c.ts"])))
            .unwrap();
        let x = next(&s);
        assert_eq!(x.task, a.task);
        assert!(s.reserve(&ready()).unwrap().is_none());
        s.complete(&x, Ok(edited("src/a.ts", "passed"))).unwrap();
        let y = next(&s);
        assert_eq!(y.request["priorJobs"], json!([x.id]));
        s.complete(&y, Ok(edited("src/b.ts", "passed"))).unwrap();
        assert!(s.reserve(&paused()).unwrap().is_none());
        let review = next(&s);
        assert_eq!(review.request["phase"], "review");
        assert_eq!(review.request["priorJobs"], json!([x.id, y.id]));
        s.complete(&review, Ok(batch(&["src/c.ts"]))).unwrap();
        assert!(s.reserve(&paused()).unwrap().is_none());
        let z = next(&s);
        assert_eq!(z.task, b.task);
        fs::write(c.root.join("src/b.ts"), "other").unwrap();
        s.complete(&z, Ok(json!({"question":"계속할까요?"})))
            .unwrap();
        assert!(s.reserve(&ready()).unwrap().is_none());
        assert_eq!(s.get(&a.task).unwrap()["status"], "failed");
        assert_eq!(s.scheduler(&ready()).unwrap()["activeLeads"], 0);
    }

    #[test]
    fn gemini_requires_its_own_conversation_and_keeps_questions_on_the_snapshot() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let mut execution = validation::settings(&project(&c)).unwrap();
        execution["orchestrator"] = json!({"agent":"gemini","model":"gemini-test","effort":""});
        let mut patch = json!({"execution":execution});
        assert_eq!(s.configure(&patch, Some(&p)).unwrap_err().0, 400);
        patch["threadId"] = json!(Uuid::new_v4().to_string());
        s.configure(&patch, Some(&p)).unwrap();
        let w = submit(&s, &p);
        assert_eq!(
            s.configure(&json!({"threadId":THREAD}), Some(&p))
                .unwrap_err()
                .0,
            409
        );
        let message = dispatch::prepare(&c, &w).unwrap();
        assert!(message.contains("DELEGATE") && !message.contains(&w.token));
        let job = next(&s);
        assert_eq!(job.request["execution"], execution);
        s.complete(&job, Ok(json!({"question":"어떤 색인가요?"})))
            .unwrap();
        let notice = s.claim_notice().unwrap().unwrap();
        assert_eq!(notice.project, w.project);
        let message = dispatch::notice(&c, &notice).unwrap();
        assert!(message.contains("어떤 색인가요?") && message.contains("\"answer\""));
        assert!(!message.contains(&w.token));
    }

    #[test]
    fn cancelled_waiting_tasks_cannot_be_sent_delegated_or_resumed() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let queued = s.enqueue(&p, &comment()).unwrap();
        let id = queued["id"].as_str().unwrap();
        let cancel = || {
            let a = s.get(id).unwrap();
            let event = a["events"].as_array().unwrap().last().unwrap();
            let input = json!({"confirmed":true, "lastEventId":event["id"]});
            let result = s.transaction(|db| db.cancel_task(id, &input)).unwrap();
            assert_eq!(result["status"], "cancelled");
            assert!(matches!(s.claim().unwrap(), Claim::Empty));
            assert!(s.claim_notice().unwrap().is_none());
            assert!(s.reserve(&ready()).unwrap().is_none());
            assert_eq!(s.scheduler(&ready()).unwrap()["queue"], json!([]));
        };
        cancel();
        s.transaction(|db| db.action(id, "retry")).unwrap();
        let first = claim(&s);
        s.busy(id, first.attempt).unwrap();
        cancel();
        s.transaction(|db| db.action(id, "retry")).unwrap();
        let second = claim(&s);
        cancel();
        assert_eq!(delegate(&s, &second, json!({})).unwrap_err().0, 401);
        s.transaction(|db| db.action(id, "retry")).unwrap();
        let third = claim(&s);
        delegate(&s, &third, json!({})).unwrap();
        s.complete(&next(&s), Ok(json!({"question":"어떤 색인가요?"})))
            .unwrap();
        cancel();
        assert_eq!(
            delegate(&s, &third, json!({"answer":"파랑"}))
                .unwrap_err()
                .0,
            401
        );
    }

    #[test]
    fn cancellation_skips_pending_jobs_and_waits_for_every_worker_across_restart() {
        let (_dir, c) = fixture();
        files(&c, &["src/a.ts", "src/b.ts", "src/c.ts"]);
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        limits(&s, &p, 1, 2);
        let w = submit(&s, &p);
        let lead = next(&s);
        let id = &lead.task;
        let confirm = |s: &Store| {
            let a = s.get(id).unwrap();
            json!({"confirmed":true,"lastEventId":a["events"].as_array().unwrap().last().unwrap()["id"]})
        };
        let stale = confirm(&s);
        s.complete(&lead, Ok(batch(&["src/a.ts", "src/b.ts", "src/c.ts"])))
            .unwrap();
        let a = next(&s);
        let b = next(&s);
        assert_eq!(s.cancel_task(id, &stale).unwrap_err().0, 409);
        assert_eq!(s.cancel_task(id, &json!({})).unwrap_err().0, 400);
        let cancelled = s
            .transaction(|db| db.cancel_task(id, &confirm(db)))
            .unwrap();
        assert_eq!(cancelled["status"], "cancelling");
        assert!(s.authenticate(id, &auth(&w)).is_err());
        assert_eq!(s.action(id, "retry").unwrap_err().0, 409);
        assert_eq!(s.scheduler(&ready()).unwrap()["queue"], json!([]));
        drop(s);
        let s = Store::open(&c.home, PORTS).unwrap();
        assert!(s.running().unwrap().iter().all(|job| job.cancelling));
        s.complete(&a, Ok(edited("src/a.ts", "passed"))).unwrap();
        assert_eq!(s.get(id).unwrap()["status"], "cancelling");
        assert_eq!(s.get(id).unwrap()["files"], json!(["src/a.ts"]));
        assert_eq!(s.scheduler(&ready()).unwrap()["activeLeads"], 1);
        s.complete(&b, Ok(edited("src/b.ts", "passed"))).unwrap();
        assert_eq!(s.get(id).unwrap()["status"], "cancelled");
        assert_eq!(s.get(id).unwrap()["files"], json!(["src/a.ts", "src/b.ts"]));
        assert_eq!(s.scheduler(&ready()).unwrap()["activeLeads"], 0);
        assert!(s.reserve(&ready()).unwrap().is_none());
        assert!(s.claim_notice().unwrap().is_none());
        s.transaction(|db| db.action(id, "retry")).unwrap();
        let retry = claim(&s);
        delegate(&s, &retry, json!({})).unwrap();
        s.complete(&b, Err(INTERNAL)).unwrap();
        assert_eq!(s.get(id).unwrap()["status"], "in_progress");
        let cancelled = s
            .transaction(|db| db.cancel_task(id, &confirm(db)))
            .unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        assert!(s.reserve(&ready()).unwrap().is_none());
    }

    #[test]
    fn siblings_drain_before_question_and_answer_resumes_correct_phase() {
        let (_dir, c) = fixture();
        files(&c, &["src/a.ts", "src/b.ts", "src/c.ts"]);
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        limits(&s, &p, 1, 3);
        s.limits(&json!({"maxLeads":1,"maxWorkers":2})).unwrap();
        let w = submit(&s, &p);
        dispatch::prepare(&c, &w).unwrap();
        let lead = next(&s);
        s.complete(&lead, Ok(batch(&["src/a.ts", "src/b.ts", "src/c.ts"])))
            .unwrap();
        let a = next(&s);
        let b = next(&s);
        assert!(s.reserve(&ready()).unwrap().is_none());
        let dir = dispatch::jobs::prepare_job(&c, &a).unwrap();
        assert!(dispatch::jobs::prepare_job(&c, &a).is_err());
        assert!(
            !fs::read_to_string(dir.join("request.txt"))
                .unwrap()
                .contains('\n')
        );
        private_json(
            &dir.join("agent.json"),
            &json!({"agent":"codex","model":"gpt-5","effort":""}),
        );
        let status = s.scheduler(&paused()).unwrap();
        assert_eq!(status["activeWorkers"], 2);
        assert_eq!(status["active"][0]["role"], "lead");
        assert_eq!(status["active"][1]["model"], "gpt-5");
        assert_eq!(status["active"][2]["agent"], "");
        s.complete(&a, Ok(json!({"question":"기준은?"}))).unwrap();
        assert_eq!(s.get(&a.task).unwrap()["status"], "in_progress");
        assert!(s.reserve(&ready()).unwrap().is_none());
        s.complete(&b, Ok(edited("src/b.ts", "passed"))).unwrap();
        assert_eq!(s.get(&a.task).unwrap()["status"], "needs_input");
        let notice = s.claim_notice().unwrap().unwrap();
        let message = &dispatch::notice(&c, &notice).unwrap();
        assert!(
            message.contains("\"answer\"")
                && !message.contains("claim")
                && !message.contains("delegate")
        );
        s.sent_notice(notice.notice.unwrap(), Ok(dispatch::Delivery::Busy))
            .unwrap();
        assert!(s.claim_notice().unwrap().is_none());
        delegate(&s, &w, json!({"answer":"세 개"})).unwrap();
        let plan = next(&s);
        assert_eq!(plan.request["phase"], "plan");
        assert_eq!(plan.request["priorJobs"], json!([b.id]));
        assert!(
            plan.request["clarification"]
                .as_str()
                .unwrap()
                .contains("기준은?")
        );
        s.complete(&plan, Ok(batch(&["src/a.ts"]))).unwrap();
        let edit = next(&s);
        s.complete(&edit, Ok(edited("src/a.ts", "passed"))).unwrap();
        let review = next(&s);
        s.complete(&review, Ok(json!({"question":"완료할까요?"})))
            .unwrap();
        delegate(&s, &w, json!({"answer":"네"})).unwrap();
        let resumed = next(&s);
        assert_eq!(resumed.request["phase"], "review");
        s.complete(&resumed, Ok(reviewed())).unwrap();
        let notice = s.claim_notice().unwrap().unwrap();
        assert_eq!(notice.annotation["status"], "review_required");
        assert_eq!(notice.annotation["terminalId"], edit.name());
        assert!(!dispatch::notice(&c, &notice).unwrap().contains("answer"));
    }

    #[test]
    fn restart_fences_unknown_launch_and_reconciles_late_result_before_failure() {
        let (_dir, c) = fixture();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let w = submit(&s, &p);
        dispatch::prepare(&c, &w).unwrap();
        let job = next(&s);
        let dir = dispatch::jobs::prepare_job(&c, &job).unwrap();
        assert!(job.name().len() <= 32);
        drop(s);
        let app = App::new(c).unwrap();
        {
            let s = app.store().unwrap();
            assert!(s.reserve(&ready()).unwrap().is_none());
            assert_eq!(s.running().unwrap()[0].id, job.id);
            assert_eq!(s.scheduler(&ready()).unwrap()["activeLeads"], 1);
            assert!(dispatch::read_result(&app.config, &job).unwrap().is_none());
        }
        let record = json!({"name":job.name(),"cwd":job.root,"state":"finished","status":null,"exit_code":0});
        assert!(dispatch::jobs::exited(&job, &record));
        for (key, val) in [
            ("exit_code", Value::Null),
            ("state", json!("running")),
            ("cwd", json!("/other")),
            ("name", json!("other")),
        ] {
            let mut bad = record.clone();
            bad[key] = val;
            assert!(!dispatch::jobs::exited(&job, &bad));
        }
        assert!(!dispatch::jobs::exited(&job, &Value::Null));
        let mut nonzero = record;
        nonzero["exit_code"] = json!(1);
        assert!(dispatch::jobs::exited(&job, &nonzero));
        private_json(&dir.join("result.json"), &json!({"question":"계속할까요?"}));
        app.finish_exited(&job).unwrap();
        app.finish_exited(&job).unwrap();
        let missing = {
            let s = app.store().unwrap();
            assert_eq!(s.get(&job.task).unwrap()["status"], "needs_input");
            delegate(&s, &w, json!({"answer":"계속"})).unwrap();
            next(&s)
        };
        dispatch::jobs::prepare_job(&app.config, &missing).unwrap();
        app.finish_exited(&missing).unwrap();
        {
            let s = app.store().unwrap();
            assert_eq!(s.scheduler(&ready()).unwrap()["activeLeads"], 0);
            assert_eq!(
                s.claim_notice().unwrap().unwrap().annotation["status"],
                "failed"
            );
        }
        let home = app.config.home.clone();
        drop(app);
        let s = Store::open(&home, PORTS).unwrap();
        assert!(s.claim_notice().unwrap().is_none());
        assert!(
            s.scheduler(&ready()).unwrap()["queue"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("불명확")
        );
    }

    #[test]
    fn failed_worker_check_requires_same_file_rework_even_if_sibling_passes() {
        for fix in [false, true] {
            let (_dir, c) = fixture();
            files(&c, &["src/a.ts", "src/b.ts"]);
            let s = Store::open(&c.home, PORTS).unwrap();
            let p = register(&s, &c);
            submit(&s, &p);
            let lead = next(&s);
            s.complete(&lead, Ok(batch(&["src/a.ts", "src/b.ts"])))
                .unwrap();
            s.complete(&next(&s), Ok(edited("src/a.ts", "failed")))
                .unwrap();
            s.complete(&next(&s), Ok(edited("src/b.ts", "passed")))
                .unwrap();
            let mut review = next(&s);
            if fix {
                s.complete(&review, Ok(batch(&["src/a.ts"]))).unwrap();
                let edit = next(&s);
                assert_eq!(edit.request["priorJobs"].as_array().unwrap().len(), 2);
                s.complete(&edit, Ok(edited("src/a.ts", "passed"))).unwrap();
                review = next(&s);
            }
            s.complete(&review, Ok(reviewed())).unwrap();
            assert_eq!(
                s.get(&lead.task).unwrap()["status"],
                if fix { "review_required" } else { "failed" }
            );
        }
    }

    #[test]
    fn rejects_early_review_unsafe_plans_and_out_of_scope_results() {
        let (_dir, c) = fixture();
        files(&c, &["src/a.ts", "src/b.ts"]);
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        for result in [
            reviewed(),
            batch(&[]),
            batch(&["src/a.ts", "src/A.ts"]),
            batch(&["../src/a.ts"]),
            json!({"question":"질문","tasks":[]}),
        ] {
            submit(&s, &p);
            let job = next(&s);
            s.complete(&job, Ok(result)).unwrap();
            assert_eq!(s.get(&job.task).unwrap()["status"], "failed");
        }
        submit(&s, &p);
        let job = next(&s);
        s.complete(&job, Ok(batch(&["src/a.ts"]))).unwrap();
        s.complete(&next(&s), Ok(edited("src/b.ts", "passed")))
            .unwrap();
        assert_eq!(s.get(&job.task).unwrap()["status"], "failed");
    }

    #[test]
    fn nested_repositories_contend_for_same_absolute_file_and_shared_scope() {
        let (_dir, c) = fixture();
        files(
            &c,
            &["src/nested/src/a.ts", "src/shared/style.ts", "src/other.ts"],
        );
        let nested = c.root.join("src/nested");
        fs::write(nested.join("Cargo.toml"), "").unwrap();
        let s = Store::open(&c.home, PORTS).unwrap();
        let p = register(&s, &c);
        let mut other = project(&c);
        other["root"] = json!(nested);
        let q = s.configure(&other, None).unwrap();
        for path in ["src/nested/src/a.ts", "src/shared/style.ts", "src/other.ts"] {
            submit(&s, &p);
            submit(&s, q["id"].as_str().unwrap());
            let a = next(&s);
            let b = next(&s);
            s.complete(&a, Ok(batch(&[path]))).unwrap();
            s.complete(&b, Ok(batch(&["src/a.ts"]))).unwrap();
            let x = next(&s);
            let y = s.reserve(&ready()).unwrap();
            assert_eq!(y.is_some(), path == "src/other.ts");
            s.complete(&x, Err(INTERNAL)).unwrap();
            s.complete(&y.unwrap_or_else(|| next(&s)), Err(INTERNAL))
                .unwrap();
        }
    }

    #[tokio::test]
    async fn scheduler_patch_requires_csrf_limits_persist_and_fresh_sample_follows_launch() {
        let (_dir, c) = fixture();
        let app = App::new(c).unwrap();
        let headers = [
            ("host", "localhost:59200"),
            ("origin", "http://localhost:59200"),
            ("x-csrf-token", app.csrf.as_str()),
            ("content-type", "application/json"),
        ];
        let path = "/api/scheduler";
        let body = r#"{"maxLeads":4,"maxWorkers":6}"#;
        assert_eq!(
            request(&app, true, "PATCH", path, &headers[..2], body)
                .await
                .status(),
            403
        );
        assert_eq!(
            request(&app, true, "PATCH", path, &headers, "{}")
                .await
                .status(),
            400
        );
        let res = request(&app, true, "PATCH", path, &headers, body).await;
        assert_eq!(res.status(), 200);
        let data: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["active"], json!([]));
        assert_eq!(data["maxLeads"], 4);
        let generation = app.launches.load(Ordering::Acquire);
        app.launches.fetch_add(1, Ordering::AcqRel);
        app.sampled.store(generation, Ordering::Release);
        let res = request(&app, true, "GET", path, &headers[..1], "").await;
        let stale: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(stale["resource"]["ready"], false);
        assert_eq!(stale["resource"]["reason"], "새 자원 측정값 대기");
        let home = app.config.home.clone();
        drop(app);
        assert_eq!(
            Store::open(&home, PORTS)
                .unwrap()
                .scheduler(&ready())
                .unwrap()["maxWorkers"],
            6
        );
    }
}
