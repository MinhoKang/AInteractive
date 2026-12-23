use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Permissions},
    io::ErrorKind,
    os::unix::{
        fs::{PermissionsExt, symlink},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket};

type Mock = WebSocket<UnixStream>;

const FILE: &str = "src/features/chat/ForwardMessagesModal.tsx";
const SOURCE: &str = "const disabled = false; // 보내기";
const PROMPT: &str = "분석\n{\"body\":\"비공개 댓글 src/main.tsx\",\"target\":{\"components\":[\"ForwardMessagesModal\",\"Button\"]}}";

struct Job {
    agent: &'static str,
    home: TempDir,
    root: PathBuf,
    dir: PathBuf,
    socket: PathBuf,
}

fn mode(path: &std::path::Path, bits: u32) {
    fs::set_permissions(path, Permissions::from_mode(bits)).unwrap();
}

impl Job {
    fn new() -> Self {
        // macOS의 짧은 Unix 소켓 경로 한도 안에 둔다.
        let home = tempfile::Builder::new()
            .prefix(".")
            .rand_bytes(4)
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let root = home.path().join("project");
        let dir = home.path().join("round-1");
        let socket = home
            .path()
            .join(".codex/app-server-control/app-server-control.sock");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        mode(socket.parent().unwrap(), 0o700);
        fs::create_dir_all(root.join(FILE).parent().unwrap()).unwrap();
        fs::write(root.join(FILE), SOURCE).unwrap();
        fs::write(root.join("src/main.tsx"), "unrelated").unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("request.txt"), PROMPT).unwrap();
        mode(&dir.join("request.txt"), 0o600);
        Self {
            agent: "codex-tui/0.180.0 mock",
            home,
            root,
            dir,
            socket,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ai-worker"));
        cmd.env_clear()
            .env("HOME", self.home.path())
            .current_dir(&self.root)
            .arg(&self.dir)
            .arg(&self.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn listen(&self) -> UnixListener {
        let listener = UnixListener::bind(&self.socket).unwrap();
        mode(&self.socket, 0o600);
        listener.set_nonblocking(true).unwrap();
        listener
    }

    fn exchange(&self, interact: impl FnOnce(&mut Mock)) -> Output {
        let listener = self.listen();
        let mut child = self.command().spawn().unwrap();
        let start = Instant::now();
        let socket = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    assert!(child.try_wait().unwrap().is_none(), "연결 전 워커 종료");
                    assert!(start.elapsed() < Duration::from_secs(5));
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("{e}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut ws = tungstenite::accept(socket).unwrap();
        let init = read(&mut ws);
        assert_eq!(
            init,
            json!({"method":"initialize","id":1,"params":{
            "clientInfo":{"name":"ainteractive","version":"1"},"capabilities":{"experimentalApi":true}}})
        );
        interact(&mut ws);
        drop(ws);
        child.wait_with_output().unwrap()
    }

    fn thread(&self, ws: &mut Mock) -> Value {
        send(ws, json!({"id":1,"result":{"userAgent":self.agent}}));
        assert_eq!(read(ws), json!({"method":"initialized"}));
        let start = read(ws);
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["id"], 2);
        let p = &start["params"];
        for (k, v) in json!({"cwd":self.root,"ephemeral":true,"isolatedDynamicTools":true,
            "dynamicTools":[],"environments":[],"approvalPolicy":"never","sandbox":"read-only",
            "config":{"features.hooks":false,"features.apps":false,"features.plugins":false,
            "agents.enabled":false,"web_search":"disabled"}})
        .as_object()
        .unwrap()
        {
            assert_eq!(&p[k], v);
        }
        assert!(!start.to_string().contains("비공개 댓글") && !start.to_string().contains(SOURCE));
        json!({"thread":{"id":"t","cwd":self.root,"ephemeral":true},"cwd":self.root,
            "instructionSources":[],"isolatedDynamicTools":true,"approvalPolicy":"never",
            "sandbox":{"type":"readOnly","networkAccess":false,"writableRoots":[]}})
    }

    fn answer(&self, raw: &str) -> Output {
        self.exchange(|ws| {
            let result = self.thread(ws);
            send(ws, json!({"id":2,"result":result}));
            let turn = read(ws);
            assert_eq!(turn["method"],"turn/start");
            assert_eq!(turn["id"],3);
            assert_eq!(turn["params"]["threadId"],"t");
            assert_eq!(turn["params"]["environments"],json!([]));
            let text = turn["params"]["input"][0]["text"].as_str().unwrap();
            let (prompt, files) = text.rsplit_once('\n').unwrap();
            assert_eq!(prompt, format!("{PROMPT}\n명령 실행 없이 아래 원본과 미리 계산된 해시를 사용하세요."));
            assert_eq!(serde_json::from_str::<Value>(files).unwrap(),
                json!([{"path":FILE,"text":SOURCE,"sha256":format!("{:x}",Sha256::digest(SOURCE))}]));
            send(ws, json!({"id":3,"result":{"turn":{"id":"u"}}}));
            for (thread,turn,text) in [("t","u",raw),("other","u","bad"),("t","other","bad")] {
                send(ws, json!({"method":"item/completed","params":{"threadId":thread,"turnId":turn,
                    "item":{"type":"agentMessage","text":text}}}));
            }
            send(ws,json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}));
            let _ = ws.read();
        })
    }

    fn failed(&self, out: Output) {
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            "격리된 데몬 작업 실패. 연결과 원본, 격리 조건을 확인하세요.\n"
        );
        assert!(!self.dir.join("result.json").exists());
        self.private_file("failed", "데몬 작업 실패");
    }

    fn private_file(&self, name: &str, expected: &str) {
        let path = self.dir.join(name);
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}

fn read(ws: &mut Mock) -> Value {
    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
}

fn send(ws: &mut Mock, value: Value) {
    ws.send(Message::text(value.to_string())).unwrap();
}

#[test]
fn returns_exact_bytes_and_never_applies_changes() {
    for raw in [
        r#"{ "question": "어떤 색인가요?" }"#.to_owned(),
        json!({"path":FILE,"sha256":format!("{:x}",Sha256::digest(SOURCE)),
            "before":"false","after":"selected.length === 0"})
        .to_string(),
    ] {
        let job = Job::new();
        let out = job.answer(&raw);
        assert!(out.status.success());
        assert_eq!(out.stdout, "제안을 받았습니다.\n".as_bytes());
        job.private_file("result.json", &raw);
        assert!(!job.dir.join("failed").exists());
        assert_eq!(fs::read_to_string(job.root.join(FILE)).unwrap(), SOURCE);
    }
}

#[test]
fn accepts_supported_codex_versions_after_isolation() {
    for agent in [
        "codex-tui/0.179.0 mock",
        "codex-tui/0.179.12 mock",
        "codex-tui/0.180.0 (Mac OS; arm64) mock",
        "Codex Desktop/0.180.0 (Mac OS; arm64) dumb (...)",
        "codex-tui/0.300.7 mock",
    ] {
        let job = Job {
            agent,
            ..Job::new()
        };
        let raw = r#"{"question":"색상?"}"#;
        assert!(job.answer(raw).status.success(), "{agent}");
        job.private_file("result.json", raw);
    }
}

#[test]
fn rejects_incompatible_agents_before_source_access_with_safe_diagnostic() {
    let expected = "Codex 데몬 버전을 확인할 수 없거나 지원하지 않습니다. codex-tui 0.179.0 이상 1.0.0 미만의 정식 버전이 필요합니다.";
    for agent in ["codex-tui/0.178.99 mock", "codex-tui/0.179.01 private"] {
        let job = Job::new();
        fs::rename(job.root.join("src"), job.root.join("hidden")).unwrap();
        let out = job.exchange(|ws| {
            send(ws, json!({"id":1,"result":{"userAgent":agent}}));
            assert!(ws.read().is_err(), "{agent}");
        });
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(out.stderr, format!("{expected}\n").as_bytes());
        assert!(out.stdout.is_empty());
        assert!(!job.dir.join("result.json").exists());
        job.private_file("failed", expected);
    }
}

#[test]
fn future_minor_requires_explicit_isolation_before_reading_sources() {
    let job = Job {
        agent: "codex-tui/0.300.7 mock",
        ..Job::new()
    };
    fs::rename(job.root.join("src"), job.root.join("hidden")).unwrap();
    job.failed(job.exchange(|ws| {
        let mut result = job.thread(ws);
        result["sandbox"]
            .as_object_mut()
            .unwrap()
            .remove("networkAccess");
        fs::rename(job.root.join("hidden"), job.root.join("src")).unwrap();
        send(ws, json!({"id":2,"result":result}));
        assert!(ws.read().is_err());
    }));
}

#[test]
fn refuses_before_sharing() {
    for (key, bad) in [
        ("/thread/cwd", json!("/")),
        ("/cwd", json!("/")),
        ("/thread/ephemeral", json!(false)),
        ("/thread/id", json!("")),
        ("/instructionSources", json!(["AGENTS.md"])),
        ("/isolatedDynamicTools", json!(false)),
        ("/approvalPolicy", json!("on-request")),
        ("/sandbox/type", json!("workspaceWrite")),
        ("/sandbox/networkAccess", json!(true)),
        ("/sandbox/writableRoots", json!(["/"])),
        ("/sandbox/writableRoots", Value::Null),
    ] {
        let job = Job::new();
        job.failed(job.exchange(|ws| {
            let mut result = job.thread(ws);
            *result.pointer_mut(key).unwrap() = bad;
            send(ws, json!({"id":2,"result":result}));
            assert!(ws.read().is_err(), "{key}");
        }));
    }
}

#[test]
fn rejects_out_of_order_replies_and_permissions() {
    let job = Job::new();
    job.failed(job.exchange(|ws| {
        send(ws, json!({"id":2,"result":{"userAgent":job.agent}}));
        assert!(ws.read().is_err());
    }));
    let job = Job::new();
    job.failed(job.exchange(|ws| {
        job.thread(ws);
        send(
            ws,
            json!({"id":8,"method":"item/permissions/requestApproval"}),
        );
        assert_eq!(
            read(ws),
            json!({"id":8,"error":{"code":-32601,"message":"워커 권한 요청 거부"}})
        );
    }));
}

#[test]
fn failure_marker_only_for_invalid_proposal() {
    let job = Job::new();
    let edit = json!({"path":FILE,"sha256":"0".repeat(64),"before":"false","after":"true"});
    job.failed(job.answer(&edit.to_string()));
}

#[test]
fn symlinked_job_directory_receives_no_output() {
    let job = Job::new();
    let target = job.home.path().join("target");
    fs::rename(&job.dir, &target).unwrap();
    symlink(&target, &job.dir).unwrap();
    assert_eq!(job.command().output().unwrap().status.code(), Some(1));
    assert!(!target.join("failed").exists());
    assert!(!target.join("result.json").exists());
}

#[test]
fn never_overwrites_result_or_failure() {
    let job = Job::new();
    for name in ["result.json", "failed"] {
        fs::write(job.dir.join(name), "기존").unwrap();
    }
    assert!(!job.answer(r#"{"question":"색상?"}"#).status.success());
    for name in ["result.json", "failed"] {
        assert_eq!(fs::read_to_string(job.dir.join(name)).unwrap(), "기존");
    }
}

#[test]
fn rejects_unsafe_request_root_or_socket_before_connect() {
    for kind in ["cwd", "symlink", "hardlink", "request", "socket", "parent"] {
        let job = Job::new();
        let listener = job.listen();
        let mut cmd = job.command();
        let file = job.dir.join("request.txt");
        match kind {
            "cwd" => {
                cmd.current_dir(job.home.path());
            }
            "symlink" => {
                let other = job.dir.join("other");
                fs::rename(&file, &other).unwrap();
                symlink(other, &file).unwrap();
            }
            "hardlink" => fs::hard_link(&file, job.dir.join("other")).unwrap(),
            "request" => mode(&file, 0o644),
            "socket" => mode(&job.socket, 0o666),
            "parent" => mode(job.socket.parent().unwrap(), 0o755),
            _ => unreachable!(),
        }
        job.failed(cmd.output().unwrap());
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}

mod v2 {
    use super::*;
    use std::path::Path;

    const CSS_FILE: &str = "src/features/chat/ForwardMessagesModal.css";
    const CSS_SOURCE: &str = ".modal-note { color: gray; }\n";
    const TSX_SOURCE: &str = "const disabled = false; // 보내기\nconst label = \"전송\";\n";

    fn sha256(text: &str) -> String {
        format!("{:x}", Sha256::digest(text.as_bytes()))
    }

    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    struct V2Job {
        home: TempDir,
        root: PathBuf,
        task_dir: PathBuf,
        socket: PathBuf,
    }

    impl V2Job {
        fn new() -> Self {
            let home = tempfile::Builder::new()
                .prefix(".")
                .rand_bytes(4)
                .tempdir_in(env!("CARGO_MANIFEST_DIR"))
                .unwrap();
            let root = home.path().join("project");
            let task_dir = home.path().join("task");
            let socket = home
                .path()
                .join(".codex/app-server-control/app-server-control.sock");
            fs::create_dir_all(socket.parent().unwrap()).unwrap();
            mode(socket.parent().unwrap(), 0o700);
            fs::create_dir_all(root.join(FILE).parent().unwrap()).unwrap();
            fs::write(root.join(FILE), TSX_SOURCE).unwrap();
            fs::write(root.join(CSS_FILE), CSS_SOURCE).unwrap();
            fs::write(root.join("src/main.tsx"), "unrelated\n").unwrap();
            git(&root, &["init", "-q"]);
            git(&root, &["config", "user.email", "test@example.com"]);
            git(&root, &["config", "user.name", "Test"]);
            git(&root, &["add", "."]);
            git(&root, &["commit", "-q", "-m", "init"]);
            fs::create_dir(&task_dir).unwrap();
            mode(&task_dir, 0o700);
            Self {
                home,
                root,
                task_dir,
                socket,
            }
        }

        fn write_request(&self, dir: &Path, clarification: &str, execution: Value) {
            if !dir.exists() {
                fs::create_dir_all(dir).unwrap();
            }
            mode(dir, 0o700);
            let req = json!({
                "version": 2,
                "body": "비공개 댓글: 버튼 비활성화와 안내 색상 수정",
                "target": {"path": "/", "components": ["ForwardMessagesModal", "Button"]},
                "clarification": clarification,
                "execution": execution,
            })
            .to_string();
            let req_path = dir.join("request.txt");
            fs::write(&req_path, req).unwrap();
            mode(&req_path, 0o600);
        }

        fn command(&self, dir: &Path, extra_path: Option<&Path>) -> Command {
            let path_env = match extra_path {
                Some(bin) => format!("{}:/usr/bin:/bin", bin.display()),
                None => "/usr/bin:/bin".to_owned(),
            };
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ai-worker"));
            cmd.env_clear()
                .env("HOME", self.home.path())
                .env("PATH", path_env)
                .current_dir(&self.root)
                .arg(dir)
                .arg(&self.root)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            cmd
        }

        fn listen(&self) -> UnixListener {
            if self.socket.exists() {
                let _ = fs::remove_file(&self.socket);
            }
            let listener = UnixListener::bind(&self.socket).unwrap();
            mode(&self.socket, 0o600);
            listener.set_nonblocking(true).unwrap();
            listener
        }

        fn run_codex(&self, dir: &Path, interact: impl FnOnce(&mut Mock)) -> Output {
            let listener = self.listen();
            let mut child = self.command(dir, None).spawn().unwrap();
            let start = Instant::now();
            let socket = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        assert!(child.try_wait().unwrap().is_none(), "연결 전 워커 종료");
                        assert!(start.elapsed() < Duration::from_secs(5));
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut ws = tungstenite::accept(socket).unwrap();
            let init = read(&mut ws);
            assert_eq!(init["method"], "initialize");
            send(
                &mut ws,
                json!({"id": 1, "result": {"userAgent": "codex-tui/0.180.0 mock"}}),
            );
            assert_eq!(read(&mut ws), json!({"method": "initialized"}));
            interact(&mut ws);
            drop(ws);
            child.wait_with_output().unwrap()
        }

        fn codex_thread_reply(&self, model: &str) -> Value {
            json!({
                "thread": {"id": "t", "cwd": self.root, "ephemeral": true},
                "cwd": self.root,
                "model": model,
                "instructionSources": [],
                "isolatedDynamicTools": true,
                "approvalPolicy": "never",
                "sandbox": {"type": "readOnly", "networkAccess": false, "writableRoots": []}
            })
        }

        fn install_fake_agy(&self, body: &str) -> PathBuf {
            let bin = self.home.path().join("fake-bin");
            fs::create_dir_all(&bin).unwrap();
            let script = bin.join("agy");
            fs::write(&script, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
            mode(&script, 0o700);
            bin
        }
    }

    fn fixed_codex(model: &str, effort: &str) -> Value {
        json!({
            "orchestrator": {"agent": "codex", "model": "", "effort": ""},
            "mode": "fixed",
            "workers": [{"agent": "codex", "model": model, "effort": effort}],
            "backend": "herdr"
        })
    }

    fn fixed_gemini(model: &str) -> Value {
        json!({
            "orchestrator": {"agent": "codex", "model": "", "effort": ""},
            "mode": "fixed",
            "workers": [{"agent": "gemini", "model": model, "effort": ""}],
            "backend": "herdr"
        })
    }

    #[test]
    fn v2_codex_multi_file_direct_edit_with_model_and_effort() {
        let job = V2Job::new();
        job.write_request(&job.task_dir, "", fixed_codex("gpt-5.3-codex", "high"));

        let proposal = json!({
            "edits": [
                {
                    "path": FILE,
                    "sha256": sha256(TSX_SOURCE),
                    "before": "false",
                    "after": "selected.length === 0"
                },
                {
                    "path": FILE,
                    "sha256": sha256(TSX_SOURCE),
                    "before": "\"전송\"",
                    "after": "\"보내기\""
                },
                {
                    "path": CSS_FILE,
                    "sha256": sha256(CSS_SOURCE),
                    "before": "gray",
                    "after": "#2563eb"
                }
            ],
            "summary": "모달 버튼 비활성 조건과 안내 문구 색상을 수정했습니다."
        })
        .to_string();

        let out = job.run_codex(&job.task_dir, |ws| {
            let start = read(ws);
            assert_eq!(start["method"], "thread/start");
            assert_eq!(start["params"]["model"], "gpt-5.3-codex");
            assert_eq!(start["params"]["sandbox"], "read-only");
            assert_eq!(start["params"]["isolatedDynamicTools"], true);
            send(
                ws,
                json!({"id": 2, "result": job.codex_thread_reply("gpt-5.3-codex")}),
            );

            let turn = read(ws);
            assert_eq!(turn["method"], "turn/start");
            assert_eq!(turn["params"]["model"], "gpt-5.3-codex");
            assert_eq!(turn["params"]["effort"], "high");
            let text = turn["params"]["input"][0]["text"].as_str().unwrap();
            let (_, files_json) = text.rsplit_once('\n').unwrap();
            let files: Value = serde_json::from_str(files_json).unwrap();
            let paths: Vec<&str> = files
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["path"].as_str().unwrap())
                .collect();
            assert_eq!(paths, vec![CSS_FILE, FILE]);

            send(ws, json!({"id": 3, "result": {"turn": {"id": "u"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u", "item": {"type": "agentMessage", "text": proposal}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            );
            let _ = ws.read();
        });

        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, "변경을 적용하고 검증했습니다.\n".as_bytes());
        assert!(!job.task_dir.join("failed").exists());

        let updated_tsx = fs::read_to_string(job.root.join(FILE)).unwrap();
        assert_eq!(
            updated_tsx,
            "const disabled = selected.length === 0; // 보내기\nconst label = \"보내기\";\n"
        );
        let updated_css = fs::read_to_string(job.root.join(CSS_FILE)).unwrap();
        assert_eq!(updated_css, ".modal-note { color: #2563eb; }\n");

        let result: Value =
            serde_json::from_str(&fs::read_to_string(job.task_dir.join("result.json")).unwrap())
                .unwrap();
        assert_eq!(result["status"], "edited");
        assert_eq!(result["files"], json!([CSS_FILE, FILE]));
        assert_eq!(result["agent"], "codex");
        assert_eq!(result["model"], "gpt-5.3-codex");
        assert_eq!(
            result["summary"],
            "모달 버튼 비활성 조건과 안내 문구 색상을 수정했습니다."
        );
        assert!(!result["reason"].as_str().unwrap().is_empty());
        assert_eq!(result["checks"].as_array().unwrap().len(), 3);
        assert!(
            result["checks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["status"] == "passed")
        );
        assert!(
            result["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"].as_str().unwrap().contains("git diff --check"))
        );

        let receipt: Value =
            serde_json::from_str(&fs::read_to_string(job.task_dir.join("edits.json")).unwrap())
                .unwrap();
        assert_eq!(receipt["status"], "completed");
        assert_eq!(
            job.task_dir
                .join("edits.json")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn v2_gemini_agy_isolated_direct_edit_and_question() {
        let job = V2Job::new();
        let args_log = job.home.path().join("agy-args.txt");
        let stdin_log = job.home.path().join("agy-stdin.txt");
        let cwd_log = job.home.path().join("agy-cwd.txt");

        let result_event = json!({
            "event": "result",
            "result": {
                "conversation_id": "c1",
                "status": "SUCCESS",
                "response": "",
                "structured_output": {
                    "edits": [{
                        "path": CSS_FILE,
                        "sha256": sha256(CSS_SOURCE),
                        "before": "gray",
                        "after": "#111827"
                    }],
                    "summary": "안내 문구 색상을 진한 회색으로 변경했습니다."
                },
                "num_turns": 2
            }
        })
        .to_string();
        let resp_file = job.home.path().join("agy-result.json");
        fs::write(&resp_file, &result_event).unwrap();

        let script = format!(
            r#"CWD=$(pwd)
printf '%s\n' "$CWD" > "{cwd}"
test -z "$(ls -A .)"
test "$(stat -f %Lp .)" = "700"
printf '%s\n' "$@" > "{args}"
cat > "{stdin}"
printf '{{"event":"init","conversation_id":"c1","init":{{"model":"gemini-4-neon-high","cwd":"%s"}}}}\n' "$CWD"
printf '{{"event":"step_update","step_update":{{"step_index":0,"state":"DONE","step_type":"user_input"}}}}\n'
printf '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"agent_response"}}}}\n'
printf '{{"event":"step_update","step_update":{{"step_index":2,"state":"DONE","step_type":"finish"}}}}\n'
cat "{resp}"
printf '\n'"#,
            cwd = cwd_log.display(),
            args = args_log.display(),
            stdin = stdin_log.display(),
            resp = resp_file.display(),
        );
        let bin = job.install_fake_agy(&script);

        job.write_request(&job.task_dir, "", fixed_gemini("gemini-4-neon-high"));
        let out = job.command(&job.task_dir, Some(&bin)).output().unwrap();
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, "변경을 적용하고 검증했습니다.\n".as_bytes());

        let agy_cwd = fs::read_to_string(&cwd_log).unwrap();
        let agy_cwd = Path::new(agy_cwd.trim());
        assert!(!agy_cwd.starts_with(&job.root));
        assert!(!agy_cwd.starts_with(&job.task_dir));

        let recorded_args = fs::read_to_string(&args_log).unwrap();
        assert!(recorded_args.contains("--input-format\nstream-json\n"));
        assert!(recorded_args.contains("--output-format\nstream-json\n"));
        assert!(recorded_args.contains("--sandbox\n"));
        assert!(recorded_args.contains("--disable-slash-commands\n"));
        assert!(recorded_args.contains("--model\ngemini-4-neon-high\n"));
        assert!(recorded_args.contains("command(*)"));
        assert!(recorded_args.contains("read_file(*)"));
        assert!(recorded_args.contains("write_file(*)"));
        assert!(recorded_args.contains("mcp(*)"));
        assert!(!recorded_args.contains("\n-p\n"));
        assert!(!recorded_args.ends_with("\n-p\n"));
        assert!(!recorded_args.contains("비공개 댓글"));
        assert!(!recorded_args.contains(CSS_SOURCE));

        let recorded_stdin = fs::read_to_string(&stdin_log).unwrap();
        assert!(recorded_stdin.ends_with('\n'));
        assert_eq!(recorded_stdin.lines().count(), 1);
        let stdin_event: Value = serde_json::from_str(recorded_stdin.trim()).unwrap();
        assert_eq!(stdin_event["event"], "user");
        let content = stdin_event["message"]["content"].as_str().unwrap();
        assert!(content.contains(CSS_FILE));
        assert!(content.contains(&sha256(CSS_SOURCE)));

        assert_eq!(
            fs::read_to_string(job.root.join(CSS_FILE)).unwrap(),
            ".modal-note { color: #111827; }\n"
        );
        let result: Value =
            serde_json::from_str(&fs::read_to_string(job.task_dir.join("result.json")).unwrap())
                .unwrap();
        assert_eq!(result["status"], "edited");
        assert_eq!(result["agent"], "gemini");
        assert_eq!(result["model"], "gemini-4-neon-high");
        assert_eq!(result["files"], json!([CSS_FILE]));
        assert!(
            result["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["status"] == "passed"
                    && c["name"].as_str().unwrap().contains("git diff --check"))
        );

        // 질문 응답 테스트 (파일 미수정)
        let round1 = job.task_dir.join("round-1");
        fs::write(
            &resp_file,
            json!({
                "event": "result",
                "result": {
                    "status": "SUCCESS",
                    "response": r#"{"question":"보내기 버튼 테두리도 바꿀까요?"}"#,
                    "structured_output": null
                }
            })
            .to_string(),
        )
        .unwrap();
        job.write_request(&round1, "추가 확인", fixed_gemini("gemini-4-neon-high"));
        let out_q = job.command(&round1, Some(&bin)).output().unwrap();
        assert!(out_q.status.success());
        assert_eq!(out_q.stdout, "추가 확인이 필요합니다.\n".as_bytes());
        let q_res: Value =
            serde_json::from_str(&fs::read_to_string(round1.join("result.json")).unwrap()).unwrap();
        assert_eq!(q_res, json!({"question": "보내기 버튼 테두리도 바꿀까요?"}));
        assert!(!round1.join("edits.json").exists());
    }

    #[test]
    fn v2_rework_round_edits_own_file_and_rejects_external_tampering() {
        let job = V2Job::new();

        // Round 0: 첫 수정
        job.write_request(&job.task_dir, "", fixed_codex("", ""));
        let r0_edit = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(TSX_SOURCE),
                "before": "false",
                "after": "isEmpty"
            }]
        })
        .to_string();
        let out0 = job.run_codex(&job.task_dir, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": job.codex_thread_reply("")}));
            let _ = read(ws);
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u0"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u0", "item": {"type": "agentMessage", "text": r0_edit}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u0", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(out0.status.success());
        let after_r0 = "const disabled = isEmpty; // 보내기\nconst label = \"전송\";\n";
        assert_eq!(fs::read_to_string(job.root.join(FILE)).unwrap(), after_r0);

        // Round 1: 본인 이전 수정 파일 재작업 (git HEAD와 다르지만 이전 post-hash와 일치하므로 허용)
        let round1 = job.task_dir.join("round-1");
        job.write_request(&round1, "로딩 중에도 비활성화", fixed_codex("", ""));
        let r1_edit = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(after_r0),
                "before": "isEmpty",
                "after": "isEmpty || sending"
            }]
        })
        .to_string();
        let out1 = job.run_codex(&round1, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": job.codex_thread_reply("")}));
            let turn = read(ws);
            let text = turn["params"]["input"][0]["text"].as_str().unwrap();
            assert!(text.contains("previouslyEditedFiles"));
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u1"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u1", "item": {"type": "agentMessage", "text": r1_edit}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u1", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(out1.status.success());
        let after_r1 = "const disabled = isEmpty || sending; // 보내기\nconst label = \"전송\";\n";
        assert_eq!(fs::read_to_string(job.root.join(FILE)).unwrap(), after_r1);

        // Round 2: 외부에서 파일이 변경되면 post-hash 보호로 거부
        let tampered = "const disabled = externalChange; // 보내기\nconst label = \"전송\";\n";
        fs::write(job.root.join(FILE), tampered).unwrap();
        let round2 = job.task_dir.join("round-2");
        job.write_request(&round2, "추가 수정", fixed_codex("", ""));
        let r2_edit = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(tampered),
                "before": "externalChange",
                "after": "blocked"
            }]
        })
        .to_string();
        let out2 = job.run_codex(&round2, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": job.codex_thread_reply("")}));
            let _ = read(ws);
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u2"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u2", "item": {"type": "agentMessage", "text": r2_edit}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u2", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(!out2.status.success());
        assert!(round2.join("failed").exists());
        assert!(!round2.join("result.json").exists());
        assert_eq!(fs::read_to_string(job.root.join(FILE)).unwrap(), tampered);
    }

    #[test]
    fn v2_rejects_preexisting_dirty_target_and_concurrent_change() {
        // 1) 기존 미커밋 변경이 있는 대상 거부
        let dirty_job = V2Job::new();
        let dirty_text = "const disabled = dirty; // 보내기\nconst label = \"전송\";\n";
        fs::write(dirty_job.root.join(FILE), dirty_text).unwrap();
        dirty_job.write_request(&dirty_job.task_dir, "", fixed_codex("", ""));
        let edit_dirty = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(dirty_text),
                "before": "dirty",
                "after": "clean"
            }]
        })
        .to_string();
        let out = dirty_job.run_codex(&dirty_job.task_dir, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": dirty_job.codex_thread_reply("")}));
            let _ = read(ws);
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u", "item": {"type": "agentMessage", "text": edit_dirty}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(!out.status.success());
        assert!(dirty_job.task_dir.join("failed").exists());
        assert!(!dirty_job.task_dir.join("result.json").exists());
        assert_eq!(
            fs::read_to_string(dirty_job.root.join(FILE)).unwrap(),
            dirty_text
        );

        // 2) 스냅샷 이후 적용 전 동시 변경 감지 거부
        let race_job = V2Job::new();
        race_job.write_request(&race_job.task_dir, "", fixed_codex("", ""));
        let edit_race = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(TSX_SOURCE),
                "before": "false",
                "after": "true"
            }]
        })
        .to_string();
        let concurrent = "const disabled = false; // 동시 변경됨\nconst label = \"전송\";\n";
        let out_race = race_job.run_codex(&race_job.task_dir, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": race_job.codex_thread_reply("")}));
            let _ = read(ws);
            // 스냅샷 전송 직후 디스크 파일이 동시 변경된 상황 시뮬레이션
            fs::write(race_job.root.join(FILE), concurrent).unwrap();
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u", "item": {"type": "agentMessage", "text": edit_race}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(!out_race.status.success());
        assert!(race_job.task_dir.join("failed").exists());
        assert!(!race_job.task_dir.join("result.json").exists());
        assert_eq!(
            fs::read_to_string(race_job.root.join(FILE)).unwrap(),
            concurrent
        );
    }

    #[test]
    fn v2_rejects_non_allowed_path_escape_and_symlink_swap() {
        for bad_path in ["../outside.tsx", "package.json", "src/main.tsx"] {
            let job = V2Job::new();
            job.write_request(&job.task_dir, "", fixed_codex("", ""));
            let proposal = json!({
                "edits": [{
                    "path": bad_path,
                    "sha256": sha256("unrelated\n"),
                    "before": "unrelated",
                    "after": "hacked"
                }]
            })
            .to_string();
            let out = job.run_codex(&job.task_dir, |ws| {
                let _ = read(ws);
                send(ws, json!({"id": 2, "result": job.codex_thread_reply("")}));
                let _ = read(ws);
                send(ws, json!({"id": 3, "result": {"turn": {"id": "u"}}}));
                send(
                    ws,
                    json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u", "item": {"type": "agentMessage", "text": proposal}}}),
                );
                send(
                    ws,
                    json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
                );
                let _ = ws.read();
            });
            assert!(!out.status.success(), "{bad_path}");
            assert!(job.task_dir.join("failed").exists());
            assert!(!job.task_dir.join("result.json").exists());
        }

        // 스냅샷 이후 대상 파일이 심볼릭 링크로 교체되면 거부
        let sym_job = V2Job::new();
        sym_job.write_request(&sym_job.task_dir, "", fixed_codex("", ""));
        let proposal = json!({
            "edits": [{
                "path": FILE,
                "sha256": sha256(TSX_SOURCE),
                "before": "false",
                "after": "true"
            }]
        })
        .to_string();
        let out = sym_job.run_codex(&sym_job.task_dir, |ws| {
            let _ = read(ws);
            send(ws, json!({"id": 2, "result": sym_job.codex_thread_reply("")}));
            let _ = read(ws);
            let target = sym_job.root.join(FILE);
            let backup = sym_job.home.path().join("outside.tsx");
            fs::rename(&target, &backup).unwrap();
            symlink(&backup, &target).unwrap();
            send(ws, json!({"id": 3, "result": {"turn": {"id": "u"}}}));
            send(
                ws,
                json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "u", "item": {"type": "agentMessage", "text": proposal}}}),
            );
            send(
                ws,
                json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            );
            let _ = ws.read();
        });
        assert!(!out.status.success());
        assert!(sym_job.task_dir.join("failed").exists());
        assert!(!sym_job.task_dir.join("result.json").exists());
        assert_eq!(
            fs::read_to_string(sym_job.home.path().join("outside.tsx")).unwrap(),
            TSX_SOURCE
        );
    }

    #[test]
    fn v2_gemini_fail_closed_on_tool_calls_dirty_sandbox_and_secret_stderr() {
        // 1) 도구 단계(run_command) 또는 tool_calls 포함 시 거부
        let job1 = V2Job::new();
        let bin1 = job1.install_fake_agy(
            r#"CWD=$(pwd)
cat >/dev/null
printf '{"event":"init","init":{"model":"gemini-4-neon-high","cwd":"%s"}}\n' "$CWD"
printf '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"run_command"}}\n'
printf '{"event":"result","result":{"status":"SUCCESS","response":"{\"question\":\"x\"}"}}\n'"#,
        );
        job1.write_request(&job1.task_dir, "", fixed_gemini("gemini-4-neon-high"));
        let out1 = job1.command(&job1.task_dir, Some(&bin1)).output().unwrap();
        assert!(!out1.status.success());
        assert!(job1.task_dir.join("failed").exists());
        assert!(!job1.task_dir.join("result.json").exists());

        // 2) 격리 CWD에 파일 생성 시 거부
        let job2 = V2Job::new();
        let bin2 = job2.install_fake_agy(
            r#"CWD=$(pwd)
cat >/dev/null
touch leaked.txt
printf '{"event":"init","init":{"model":"gemini-4-neon-high","cwd":"%s"}}\n' "$CWD"
printf '{"event":"result","result":{"status":"SUCCESS","response":"{\"question\":\"x\"}"}}\n'"#,
        );
        job2.write_request(&job2.task_dir, "", fixed_gemini("gemini-4-neon-high"));
        let out2 = job2.command(&job2.task_dir, Some(&bin2)).output().unwrap();
        assert!(!out2.status.success());
        assert!(job2.task_dir.join("failed").exists());
        assert!(!job2.task_dir.join("result.json").exists());

        // 3) agy stderr에 비밀이 있어도 진단/failed 파일에 절대 노출되지 않음
        let job3 = V2Job::new();
        let bin3 = job3.install_fake_agy(
            r#"cat >/dev/null
echo "Authorization: Bearer SUPER_SECRET_LEAK_TOKEN_99999999" >&2
exit 1"#,
        );
        job3.write_request(&job3.task_dir, "", fixed_gemini("gemini-4-neon-high"));
        let out3 = job3.command(&job3.task_dir, Some(&bin3)).output().unwrap();
        assert!(!out3.status.success());
        let stderr = String::from_utf8_lossy(&out3.stderr);
        let failed = fs::read_to_string(job3.task_dir.join("failed")).unwrap();
        assert!(!stderr.contains("SUPER_SECRET_LEAK_TOKEN_99999999"));
        assert!(!failed.contains("SUPER_SECRET_LEAK_TOKEN_99999999"));
        assert!(!job3.task_dir.join("result.json").exists());
    }

    #[test]
    fn v2_rejects_model_mismatch_and_non_gemini_provider() {
        // 1) Codex 데몬이 요청 모델과 다른 모델을 반환하면 원본 전송 전 거부
        let codex_job = V2Job::new();
        codex_job.write_request(
            &codex_job.task_dir,
            "",
            fixed_codex("gpt-5.3-codex", "high"),
        );
        let out = codex_job.run_codex(&codex_job.task_dir, |ws| {
            let _ = read(ws);
            send(
                ws,
                json!({"id": 2, "result": codex_job.codex_thread_reply("gpt-4o")}),
            );
            assert!(ws.read().is_err());
        });
        assert!(!out.status.success());
        assert!(codex_job.task_dir.join("failed").exists());
        assert!(!codex_job.task_dir.join("result.json").exists());

        // 2) Gemini 워커에 비-Gemini 모델 요청 거부
        let non_gemini = V2Job::new();
        non_gemini.write_request(&non_gemini.task_dir, "", fixed_gemini("gpt-5.3-codex"));
        let out_bad = non_gemini
            .command(&non_gemini.task_dir, None)
            .output()
            .unwrap();
        assert!(!out_bad.status.success());
        assert!(non_gemini.task_dir.join("failed").exists());
        assert!(!non_gemini.task_dir.join("result.json").exists());

        // 3) agy init/result 이벤트가 요청 모델과 다른 모델을 보고하면 거부
        let mismatch = V2Job::new();
        let bin = mismatch.install_fake_agy(
            r#"CWD=$(pwd)
cat >/dev/null
printf '{"event":"init","init":{"model":"gemini-3-flash","cwd":"%s"}}\n' "$CWD"
printf '{"event":"result","result":{"status":"SUCCESS","response":"{\"question\":\"x\"}"}}\n'"#,
        );
        mismatch.write_request(&mismatch.task_dir, "", fixed_gemini("gemini-4-neon-high"));
        let out_mis = mismatch
            .command(&mismatch.task_dir, Some(&bin))
            .output()
            .unwrap();
        assert!(!out_mis.status.success());
        assert!(mismatch.task_dir.join("failed").exists());
        assert!(!mismatch.task_dir.join("result.json").exists());
    }
}
