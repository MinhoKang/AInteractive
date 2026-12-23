use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tiny_http::{Header, Method, Response, Server};

const AI: &str = env!("CARGO_BIN_EXE_ai");
const REF: &str = "11111111-2222-3333-4444-555555555555.1";
const TOKEN: &str = "1234567890abcdefghijklmnopqrstuvwxyzABCDEFG";
const ORIGINAL: &str = "button {color: gray}";
const UPDATED: &str = "button {color: black}";

fn sha(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn write(path: &Path, text: &str, mode: u32) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn proposal(path: &str) -> Value {
    json!({"path":path,"sha256":sha(ORIGINAL),"before":"gray","after":"black"})
}

#[derive(Default)]
enum Reply {
    #[default]
    Normal,
    DropBeforeSave,
    DropAfterSave,
    Redirect,
}

struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
    dir: PathBuf,
    root: PathBuf,
    server: Server,
    detail: Value,
    auth: Value,
    posts: Vec<Value>,
    reply: Reply,
    binary: PathBuf,
}

impl Fixture {
    fn new(project: &str) -> Self {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join(project);
        let dir = base.join("tasks").join(REF);
        fs::create_dir_all(root.join("src")).unwrap();
        write(&root.join("src/app.css"), ORIGINAL, 0o640);
        fs::create_dir_all(&dir).unwrap();
        for path in [&dir, dir.parent().unwrap()] {
            fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
        }
        let server = Server::http("127.0.0.1:0").unwrap();
        let id = &REF[..36];
        let auth = json!({"root":root, "projectId":"p", "id":id, "attempt":1,
            "token":TOKEN,"apiUrl":format!("http://{}",server.server_addr())});
        write(&dir.join("auth.json"), &auth.to_string(), 0o600);
        let detail = json!({"project":{"id":"p","root":root}, "attempt":1,
            "annotation":{"id":id,"projectId":"p","body":"$(명령) 색상","target":{"label":"전송"},
                "status":"dispatched","files":[],"events":[{"id":"initial","status":"dispatched"}]}});
        // Only these stand-ins are on PATH. They never start a worker or touch a Git repository.
        write(
            &base.join("hc"),
            r#"#!/usr/bin/perl
open(my $log, '>>', "$ENV{AINTERACTIVE_HOME}/hc.log") or die;
print $log join("\t", @ARGV), "\n";
print "ok";
"#,
            0o700,
        );
        write(
            &base.join("git"),
            r#"#!/usr/bin/perl
die unless join(" ", @ARGV[0,1,3,4]) eq "--no-pager -C show --no-textconv"
    && $ENV{GIT_NO_LAZY_FETCH} eq "1" && $ENV{GIT_OPTIONAL_LOCKS} eq "0";
my $ref = $ARGV[5] eq "HEAD:./src/app.css" ? "head" : $ARGV[5] eq ":./src/app.css" ? "index" : die;
open(my $file, '<', "$ARGV[2]/$ref") or die;
print while <$file>;
"#,
            0o700,
        );
        Self {
            _temp: temp,
            base,
            dir,
            root,
            server,
            detail,
            auth,
            posts: vec![],
            reply: Reply::Normal,
            binary: AI.into(),
        }
    }

    fn command(&self, cmd: &str, args: &[&str]) -> Command {
        let mut child = Command::new(&self.binary);
        child
            .env_clear()
            .current_dir(&self.base)
            .env("PATH", &self.base)
            .env("HOME", &self.base)
            .env("AINTERACTIVE_HOME", &self.base)
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .args([cmd, REF])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.root.ends_with("project-a") {
            child.env("AINTERACTIVE_ROOT", &self.base);
        }
        child
    }

    fn invoke(&mut self, cmd: &str, args: &[&str], ok: bool) -> Value {
        let mut child = self.command(cmd, args).spawn().unwrap();
        let url = format!("/internal/tasks/{}", &REF[..36]);
        while child.try_wait().unwrap().is_none() {
            let Some(mut request) = self.server.recv_timeout(Duration::from_millis(15)).unwrap()
            else {
                continue;
            };
            assert!(
                request
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("Authorization")
                        && h.value.as_str() == format!("Bearer {TOKEN}"))
            );
            if matches!(self.reply, Reply::Redirect) {
                assert_eq!(request.url(), url);
                let location = Header::from_bytes("Location", "/forbidden").unwrap();
                request
                    .respond(
                        Response::from_string("{}")
                            .with_status_code(307)
                            .with_header(location),
                    )
                    .unwrap();
                continue;
            }
            let body = if request.method() == &Method::Get {
                assert_eq!(request.url(), url);
                self.detail.to_string()
            } else {
                assert_eq!(request.method(), &Method::Post);
                let v3 = self.detail["annotation"]["workflowVersion"] == 3;
                let action = if v3 { "delegate" } else { "events" };
                assert_eq!(request.url(), format!("{url}/{action}"));
                let event: Value = serde_json::from_reader(request.as_reader()).unwrap();
                assert!(!event.to_string().contains(TOKEN));
                self.posts.push(event.clone());
                let a = &mut self.detail["annotation"];
                if v3 {
                    a["status"] = json!("in_progress");
                } else if !matches!(self.reply, Reply::DropBeforeSave) {
                    if event["nextRound"] == true {
                        a["round"] = json!(a["round"].as_u64().unwrap_or(0) + 1);
                        for field in ["terminalId", "worker"] {
                            a.as_object_mut().unwrap().shift_remove(field);
                        }
                    }
                    for k in ["status", "files", "checks", "terminalId", "worker"] {
                        if !event[k].is_null() {
                            a[k] = event[k].clone();
                        }
                    }
                    a["events"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id":event["eventId"],"status":event["status"]}));
                }
                if matches!(self.reply, Reply::Normal) {
                    a.to_string()
                } else {
                    String::new()
                }
            };
            request.respond(Response::from_string(body)).unwrap();
        }
        let result = child.wait_with_output().unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(!stderr.contains(TOKEN));
        assert_eq!(result.status.success(), ok, "{cmd} {args:?} {stderr}");
        if ok {
            serde_json::from_slice(&result.stdout).unwrap()
        } else {
            assert!(result.stdout.is_empty());
            Value::Null
        }
    }

    fn ai(&mut self, cmd: &str, args: &[&str]) -> Value {
        self.invoke(cmd, args, true)
    }
    fn reject(&mut self, cmd: &str, args: &[&str]) {
        self.invoke(cmd, args, false);
    }
    fn attach(&mut self) {
        write(
            &self.dir.join("request.txt"),
            "제공된 UI 원본만 분석하세요.",
            0o600,
        );
        let a = &mut self.detail["annotation"];
        a["status"] = json!("in_progress");
        a["terminalId"] = json!(format!("ai-{}", &sha(REF)[..24]));
    }
    fn result(&self, proposal: Value) -> String {
        let raw = format!("{proposal}\n");
        write(&self.dir.join("result.json"), &raw, 0o600);
        sha(&raw)
    }
}

#[test]
fn launch_forwards_the_whole_selection_in_one_request() {
    let mut f = Fixture::new("project with spaces");
    f.detail["annotation"]["workflowVersion"] = json!(2);
    let button = |label: &str, component: &str, x: u32| {
        json!({
            "path":"/chat","viewport":{"width":800,"height":600},
            "rect":{"x":x,"y":10,"width":60,"height":20},
            "selector":format!("#button{x}"),"tag":"button","role":"button",
            "label":label,"context":"메시지 전달","attributes":{},"styles":{},
            "placeholder":{},"components":[component,"Dialog"]
        })
    };
    let mut target = button("전송", "Send", 0);
    target["additionalTargets"] = json!([button("취소", "Cancel", 80)]);
    f.detail["annotation"]["target"] = target.clone();
    assert_eq!(f.ai("claim", &[])["annotation"]["target"], target);
    f.ai("launch", &[]);
    let request = read(&f.dir.join("request.txt"));
    let data: Value = serde_json::from_str(&request).unwrap();
    assert_eq!(data["version"], 2);
    assert_eq!(data["target"], target);
    assert_eq!(read(&f.base.join("hc.log")).lines().count(), 1);
}

#[test]
fn claim_question_round_direct_edit_rework_verify() {
    let mut f = Fixture::new("project with spaces");
    f.detail["annotation"]["workflowVersion"] = json!(2);
    let initial = f.detail.clone();
    assert_eq!(f.ai("status", &[]), initial);
    assert_eq!(f.ai("claim", &[])["claimed"], true);
    assert_eq!(
        f.posts[0]["eventId"],
        sha(&format!(
            r#"["{REF}","initial",{{"status":"in_progress","message":"작업을 시작했습니다."}}]"#
        ))
    );
    f.detail = initial;
    assert_eq!(f.ai("claim", &[])["claimed"], false);
    assert_eq!(f.ai("start", &[])["claimed"], false);
    f.ai("needs_input", &[]);
    assert_eq!(f.ai("claim", &[])["claimed"], false);
    f.ai("start", &[]);
    let terminal = format!("ai-{}", &sha(REF)[..24]);
    assert_eq!(f.ai("launch", &[])["terminalId"], terminal);
    assert_eq!(f.ai("launch", &[])["started"], false);
    let request = read(&f.dir.join("request.txt"));
    assert!(!request.contains(TOKEN));
    assert_eq!(request.lines().count(), 1);
    let default = json!({"agent":"codex","model":"","effort":""});
    assert_eq!(
        serde_json::from_str::<Value>(&request).unwrap(),
        json!({
            "version":2,"body":"$(명령) 색상","target":{"label":"전송"},"clarification":"",
            "execution":{"mode":"fixed","backend":"herdr","orchestrator":default,"workers":[default]}
        })
    );
    for cmd in ["wait", "read"] {
        assert_eq!(f.ai(cmd, &[])["status"], "pending");
    }
    f.reject("verify", &[]);
    f.reject("complete", &["완료", "passed=화면 | gray=black"]);
    let question = json!({"question":"어떤 색인가요?"});
    f.result(question.clone());
    assert_eq!(f.ai("read", &[]), question);
    assert_eq!(f.detail["annotation"]["status"], "needs_input");
    assert!(!f.posts.last().unwrap().to_string().contains("어떤 색"));
    f.ai("needs_input", &[]);
    f.ai("needs_input", &[]);
    let last = f.posts.last().unwrap()["eventId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(f.ai("start", &[])["claimed"], true);
    assert_eq!(
        f.posts.last().unwrap()["eventId"],
        format!("{terminal}.answer.{}", sha(&last))
    );
    f.reject("proposal", &[]);
    f.reject("launch", &[]);
    f.ai("launch", &["검정으로 변경"]);
    assert_eq!(f.ai("launch", &["다른 답변"])["started"], false);
    f.ai("wait", &[]);
    f.ai("read", &[]);
    let round = f.dir.join("round-1");
    assert!(read(&round.join("request.txt")).contains("검정으로 변경"));
    let log = read(&f.base.join("hc.log"));
    assert!(!log.contains(TOKEN) && !log.contains("명령"));
    let worker = Path::new(AI).with_file_name("ai-worker");
    let root = f.root.display();
    let mut lines = log.lines();
    for (name, dir) in [(&terminal, &f.dir), (&format!("{terminal}-1"), &round)] {
        assert_eq!(
            lines.next().unwrap(),
            format!(
                "run\t--bg\t--outlive-parent\t--no-notify\t--name\t{name}\t--cwd\t{root}\t--\t{}\t{}\t{root}",
                worker.display(),
                dir.display()
            )
        );
        assert_eq!(
            lines.next().unwrap(),
            format!("wait\t--timeout\t25\t{name}")
        );
        assert_eq!(lines.next().unwrap(), format!("read\t--lines\t50\t{name}"));
    }
    assert_eq!(lines.next(), None);
    let file = f.root.join("src/app.css");
    let raw = proposal("src/app.css").to_string();
    write(&round.join("result.json"), &raw, 0o600);
    f.reject("proposal", &[]);
    f.reject("apply", &[&sha(&raw)]);
    f.reject("read", &[]);
    assert_eq!(read(&file), ORIGINAL);
    let mut edit = json!({"status":"edited","agent":"codex","model":"gpt-5","reason":"고정",
        "summary":"색상 수정","files":["src/app.css"],"checks":[{"name":"스타일","status":"failed"}]});
    write(&file, UPDATED, 0o640);
    write(&round.join("result.json"), &edit.to_string(), 0o600);
    f.reply = Reply::DropAfterSave;
    f.reject("wait", &[]);
    f.reply = Reply::Normal;
    let n = f.posts.len();
    assert_eq!(f.ai("read", &[]), edit);
    assert_eq!(f.posts.len(), n);
    assert_eq!(f.detail["annotation"]["worker"]["checks"], edit["checks"]);
    assert!(f.detail["annotation"]["checks"].is_null());
    f.reject("verify", &[]);
    f.reject("rework", &[]);
    let feedback = "대비를 더 높여 주세요";
    assert_eq!(
        f.ai("rework", &[feedback])["terminalId"],
        format!("{terminal}-2")
    );
    f.reject("verify", &[]);
    assert_eq!(f.ai("read", &[])["status"], "pending");
    f.reject("rework", &[feedback]);
    let round = f.dir.join("round-2");
    let req: Value = serde_json::from_str(&read(&round.join("request.txt"))).unwrap();
    assert_eq!(req["clarification"], feedback);
    edit["summary"] = json!("대비 추가 수정");
    edit["checks"][0]["status"] = json!("passed");
    write(&round.join("result.json"), &edit.to_string(), 0o600);
    assert_eq!(f.ai("read", &[]), edit);
    f.ai("verify", &[]);
    assert_eq!(
        f.ai("complete", &["완료", "passed=화면 | gray=black"])["status"],
        "review_required"
    );
    assert_eq!(read(&file), UPDATED);
    assert!(!f.dir.join("apply.json").exists());
}

#[test]
fn v3_only_delegates_or_answers_and_reads_without_claiming() {
    let mut f = Fixture::new("project");
    f.detail["annotation"]["workflowVersion"] = json!(3);
    for cmd in ["claim", "status", "get", "wait"] {
        assert_eq!(f.ai(cmd, &[]), f.detail);
    }
    assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 1);
    for cmd in [
        "start",
        "launch",
        "rework",
        "progress",
        "needs_input",
        "read",
        "proposal",
        "apply",
        "verify",
        "complete",
        "fail",
        "answer",
        "delegate",
    ] {
        f.reject(cmd, &["우회"]);
    }
    assert!(f.posts.is_empty());
    f.detail["annotation"]["status"] = json!("uncertain");
    assert_eq!(f.ai("delegate", &[])["status"], "in_progress");
    f.reject("delegate", &[]);
    f.reject("answer", &["답"]);
    f.detail["annotation"]["status"] = json!("needs_input");
    f.reject("answer", &[TOKEN]);
    f.reject("answer", &[" "]);
    f.reject("answer", &["a", "b"]);
    assert_eq!(f.ai("answer", &["선택 없음"])["status"], "in_progress");
    assert_eq!(f.posts, vec![json!({}), json!({"answer":"선택 없음"})]);
    assert!(!f.base.join("hc.log").exists());
}

#[test]
fn unknown_versions_do_not_launch() {
    let mut f = Fixture::new("project");
    f.detail["annotation"]["status"] = json!("in_progress");
    for version in [Value::Null, json!("2"), json!(0), json!(4)] {
        f.detail["annotation"]["workflowVersion"] = version;
        f.reject("launch", &[]);
    }
    assert!(!f.dir.join("request.txt").exists() && !f.base.join("hc.log").exists());
    assert!(f.posts.is_empty());
    f.detail["annotation"]["workflowVersion"] = json!(1);
    f.ai("launch", &[]);
    assert!(read(&f.dir.join("request.txt")).starts_with("제공된 UI 원본만 분석하세요."));
}

#[test]
fn legacy_apply_retry_verify() {
    let mut f = Fixture::new("project");
    assert_eq!(f.ai("claim", &[])["claimed"], true);
    let terminal = format!("ai-{}", &sha(REF)[..24]);
    assert_eq!(f.ai("launch", &[])["terminalId"], terminal);
    assert_eq!(f.ai("launch", &[])["started"], false);
    assert_eq!(f.ai("wait", &[]), "ok");
    let question = json!({"question":"어떤 색인가요?"});
    f.result(question.clone());
    assert_eq!(f.ai("read", &[]), question);
    assert_eq!(f.detail["annotation"]["status"], "in_progress");
    f.ai("needs_input", &[]);
    let last = f.posts.last().unwrap()["eventId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(f.ai("start", &[])["claimed"], true);
    assert_eq!(
        f.posts.last().unwrap()["eventId"],
        format!("{terminal}.answer.{}", sha(&last))
    );
    f.reject("launch", &[]);
    assert_eq!(f.ai("launch", &["검정"])["terminalId"], terminal);
    assert_eq!(f.ai("launch", &["다른 답변"])["started"], false);
    assert!(
        f.posts
            .iter()
            .all(|e| e.get("nextRound").is_none() && e.get("round").is_none())
    );
    let round = f.dir.join("round-1");
    for (path, answer) in [(&f.dir, ""), (&round, "검정")] {
        let prompt = read(&path.join("request.txt"));
        assert!(prompt.starts_with("제공된 UI 원본만 분석하세요."));
        assert_eq!(
            serde_json::from_str::<Value>(prompt.lines().last().unwrap()).unwrap(),
            json!({"body":"$(명령) 색상","target":{"label":"전송"},"clarification":answer})
        );
    }
    assert!(read(&f.base.join("hc.log")).contains(&format!("--name\t{terminal}-1\t")));
    f.reject("rework", &["검토"]);
    let patch = proposal("src/app.css");
    let raw = format!("{patch}\n");
    write(&round.join("result.json"), &raw, 0o600);
    let digest = sha(&raw);
    assert_eq!(
        f.ai("proposal", &[]),
        json!({"proposal":patch,"digest":digest})
    );
    f.reject("apply", &[&"0".repeat(64)]);
    let file = f.root.join("src/app.css");
    write(&f.root.join("head"), ORIGINAL, 0o600);
    write(&f.root.join("index"), ORIGINAL, 0o600);
    f.reply = Reply::DropBeforeSave;
    f.reject("apply", &[&digest]);
    assert_eq!(read(&file), UPDATED);
    let receipt = f.dir.join("apply.json");
    assert_eq!(receipt.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o640);
    fs::set_permissions(&receipt, Permissions::from_mode(0o644)).unwrap();
    f.reject("apply", &[&digest]);
    fs::set_permissions(&receipt, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read(&receipt)).unwrap(),
        json!({"digest":digest,"path":"src/app.css","before":sha(ORIGINAL),"after":sha(UPDATED)})
    );
    let expected = sha(&format!(r#"["{REF}","apply","{digest}"]"#));
    assert_eq!(f.posts.last().unwrap()["eventId"], expected);
    for changed in [ORIGINAL, "사용자 변경"] {
        write(&file, changed, 0o640);
        f.reject("apply", &[&digest]);
        assert_eq!(read(&file), changed);
    }
    write(&file, UPDATED, 0o640);
    let inode = file.metadata().unwrap().ino();
    f.reply = Reply::Normal;
    f.ai("progress", &["회신 상태 확인"]);
    f.reply = Reply::DropAfterSave;
    f.reject("apply", &[&digest]);
    f.reply = Reply::Normal;
    assert_eq!(f.ai("apply", &[&digest])["files"], json!(["src/app.css"]));
    assert_eq!(file.metadata().unwrap().ino(), inode);
    assert_eq!(
        f.posts.iter().filter(|e| e["eventId"] == expected).count(),
        2
    );
    f.reject("complete", &["완료", "passed=검사 | 전후"]);
    f.ai("verify", &[]);
    for check in [
        "passed=테스트",
        "failed=테스트 | 실패",
        "skipped=검사 | 미실행",
    ] {
        f.reject("complete", &["완료", check]);
    }
    assert_eq!(
        f.ai("complete", &["색상 변경", "passed=화면 | gray=black"])["status"],
        "review_required"
    );
}

#[test]
fn credentials_scope_redirect_and_failures() {
    let mut f = Fixture::new("project");
    let auth = f.dir.join("auth.json");
    let valid = f.auth.to_string();
    write(&auth, &valid, 0o644);
    f.reject("claim", &[]);
    write(&auth, &valid, 0o600);
    let link = f.dir.join("auth-link");
    fs::hard_link(&auth, &link).unwrap();
    f.reject("claim", &[]);
    fs::remove_file(&link).unwrap();
    let local = f.server.server_addr().to_string();
    for bad in [
        format!("http://{}", local.replace("127.0.0.1", "localhost")),
        format!("http://{local}/extra"),
        format!("http://{local}@{local}"),
    ] {
        f.auth["apiUrl"] = json!(bad);
        write(&auth, &f.auth.to_string(), 0o600);
        f.reject("get", &[]);
    }
    write(&auth, &valid, 0o600);
    f.reply = Reply::Redirect;
    f.reject("claim", &[]);
    f.reply = Reply::Normal;
    f.detail["attempt"] = json!(2);
    f.reject("get", &[]);
    f.detail["attempt"] = json!(1);
    f.detail["project"]["root"] = json!(f.base);
    f.reject("claim", &[]);
    assert!(f.posts.is_empty());
    f.detail["project"]["root"] = json!(f.root);
    f.detail["annotation"]["status"] = json!("uncertain");
    assert_eq!(f.ai("claim", &[])["claimed"], true);
    f.reject("progress", &[TOKEN]);
    f.reject("launch", &[TOKEN]);
    f.reject("fail", &["실패", "unknown=실패"]);
    let a = f.ai("fail", &["실패", "failed=검사 | a=b", "skipped=보류"]);
    assert_eq!(a["status"], "failed");
    assert_eq!(
        a["checks"][0],
        json!({"name":"검사 | a=b","status":"failed"})
    );
}

#[test]
fn failed_worker_and_ambiguous_launch_are_not_retried() {
    let mut f = Fixture::new("project");
    f.detail["annotation"]["workflowVersion"] = json!(2);
    f.ai("claim", &[]);
    fs::remove_file(f.base.join("hc")).unwrap();
    f.reject("launch", &[]);
    assert!(f.dir.join("request.txt").exists());
    f.reject("launch", &[]);
    assert_eq!(f.posts.len(), 1);
    f.detail["annotation"]["terminalId"] = json!(format!("ai-{}", &sha(REF)[..24]));
    write(&f.dir.join("failed"), "데몬 작업 실패", 0o600);
    assert_eq!(f.ai("read", &[])["status"], "failed");
}

#[test]
fn only_private_exact_version_failures_get_a_specific_message() {
    let diagnostic = "Codex 데몬 버전을 확인할 수 없거나 지원하지 않습니다. codex-tui 0.179.0 이상 1.0.0 미만의 정식 버전이 필요합니다.";
    let version = "Codex 데몬 버전을 확인하세요. 0.179.0 이상 1.0.0 미만의 정식 버전이 필요합니다.";
    let generic = "워커 작업에 실패했습니다. 연결과 실행 권한, 실제 변경 사항을 확인하세요.";
    let altered = format!("{diagnostic} private");
    for (cmd, marker, mode, expected) in [
        ("read", diagnostic, 0o600, version),
        ("wait", diagnostic, 0o600, version),
        ("read", altered.as_str(), 0o600, generic),
        ("wait", diagnostic, 0o644, generic),
    ] {
        let mut f = Fixture::new("project");
        f.attach();
        write(&f.dir.join("request.txt"), "fixture", 0o600);
        write(&f.dir.join("failed"), marker, mode);
        assert_eq!(f.ai(cmd, &[])["status"], "failed");
        assert_eq!(f.posts.last().unwrap()["message"], expected);
    }
}

#[test]
fn linked_worker_result_or_round_is_never_read() {
    let mut f = Fixture::new("project");
    f.attach();
    let result = f.dir.join("result.json");
    symlink("auth.json", &result).unwrap();
    f.reject("proposal", &[]);
    fs::remove_file(&result).unwrap();
    fs::hard_link(f.dir.join("auth.json"), &result).unwrap();
    f.reject("proposal", &[]);
    let terminal = f.detail["annotation"]["terminalId"].as_str().unwrap();
    let answer =
        json!({"id":format!("{terminal}.answer.{}", sha("question")), "status":"in_progress"});
    f.detail["annotation"]["events"]
        .as_array_mut()
        .unwrap()
        .push(answer);
    symlink(&f.base, f.dir.join("round-1")).unwrap();
    f.reject("launch", &["확인"]);
    assert!(!f.base.join("request.txt").exists());
    assert!(f.posts.is_empty());
}

#[test]
fn scope_digest_links_and_both_git_baselines() {
    let mut f = Fixture::new("project");
    f.attach();
    let file = f.root.join("src/app.css");
    let head = f.root.join("head");
    let index = f.root.join("index");
    for (h, i) in [("dirty", ORIGINAL), (ORIGINAL, "dirty")] {
        write(&head, h, 0o600);
        write(&index, i, 0o600);
        let digest = f.result(proposal("src/app.css"));
        f.reject("apply", &[&digest]);
    }
    write(&index, ORIGINAL, 0o600);
    symlink("../src", f.root.join("src/linked")).unwrap();
    symlink("app.css", f.root.join("src/sym.css")).unwrap();
    for path in [
        "../app.css",
        "src/../app.css",
        "src/.git/app.ts",
        "src/.env",
        "src/env.ts",
        "src/file.sh",
        "src/linked/app.css",
        "src/sym.css",
        "link/app.css",
        "/tmp/app.ts",
        "src/credentials.test.ts",
    ] {
        let digest = f.result(proposal(path));
        f.reject("apply", &[&digest]);
    }
    for (key, val) in [
        ("extra", "unknown"),
        ("before", "t"),
        ("after", "gray"),
        ("after", "\0"),
        ("sha256", "bad"),
    ] {
        let mut p = proposal("src/app.css");
        p[key] = json!(val);
        let digest = f.result(p);
        f.reject("apply", &[&digest]);
    }
    let digest = f.result(proposal("src/app.css"));
    let copy = f.root.join("src/copy.css");
    fs::hard_link(&file, &copy).unwrap();
    f.reject("apply", &[&digest]);
    fs::remove_file(copy).unwrap();
    assert_eq!(read(&file), ORIGINAL);
    assert!(f.posts.is_empty() && !f.dir.join("apply.json").exists());
    f.ai("apply", &[&digest]);
    assert_eq!(read(&file), UPDATED);
}

#[test]
fn fixture_exception_is_bound_to_the_installed_binary() {
    for name in ["project-a", "project-b", "project-c"] {
        let mut f = Fixture::new(&format!("fixtures/{name}"));
        f.attach();
        let digest = f.result(proposal("src/app.css"));
        f.reject("apply", &[&digest]);
        let bin = f.base.join(if name == "project-b" {
            "target/release/ai"
        } else {
            "target/debug/ai"
        });
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::copy(AI, &bin).unwrap();
        f.binary = bin;
        fs::create_dir(f.base.join(".git")).unwrap();
        f.reject("apply", &[&digest]);
        fs::remove_dir(f.base.join(".git")).unwrap();
        if name == "project-c" {
            f.reject("apply", &[&digest]);
        } else {
            f.ai("apply", &[&digest]);
            assert_eq!(read(&f.root.join("src/app.css")), UPDATED);
        }
    }
}

#[test]
fn execution_snapshot_lost_launch_reply_and_invalid_worker() {
    let mut f = Fixture::new("project");
    let execution = json!({"mode":"fixed","backend":"herdr",
        "orchestrator":{"agent":"codex","model":"gpt-5","effort":"medium"},
        "workers":[{"agent":"gemini","model":"gemini-4-neon-high","effort":""}]});
    f.detail["project"]["execution"] = execution.clone();
    f.detail["annotation"]["workflowVersion"] = json!(2);
    f.ai("claim", &[]);
    f.reply = Reply::DropBeforeSave;
    f.reject("launch", &[]);
    f.reply = Reply::Normal;
    f.ai("launch", &[]);
    let req: Value = serde_json::from_str(&read(&f.dir.join("request.txt"))).unwrap();
    assert_eq!(req["execution"], execution);
    assert_eq!(read(&f.base.join("hc.log")).lines().count(), 1);
    let valid = json!({"status":"edited","agent":"gemini","model":"gemini-4-neon-high",
        "reason":"고정","summary":"대비 조정","checks":[],"files":["src/app.css"]});
    for (key, value) in [
        ("agent", json!("codex")),
        ("model", json!("wrong")),
        ("checks", json!([{"status":"passed"}])),
        ("files", json!(["src/../Cargo.toml"])),
        ("files", json!([])),
        ("other", json!("unexpected")),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        f.result(bad);
        f.reject("read", &[]);
    }
    f.result(valid.clone());
    assert_eq!(f.ai("read", &[]), valid);
    assert_eq!(f.detail["annotation"]["worker"]["agent"], "gemini");
}
