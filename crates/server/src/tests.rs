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
    s.transaction(|db| db.enqueue(p, &comment())).unwrap()["id"]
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
    event
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    s.transaction(|db| db.event(id, &format!("Bearer {}", w.token), &event))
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
    let a = s.transaction(|db| db.enqueue(THREAD, &input)).unwrap();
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
    event("verifying", json!({"files":["src/Button.ts"]})).unwrap();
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
    event(
        "review_required",
        json!({"checks":[{"name":"동작","status":"passed"}]}),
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
    let argv = dispatch::prepare(&c, &w).unwrap();
    assert_eq!(&argv[..4], ["queue", "--thread", THREAD, "--message"]);
    assert_eq!(&argv[5..], ["--resume"]);
    let msg = &argv[4];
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
        200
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
