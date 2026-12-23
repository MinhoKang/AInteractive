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
