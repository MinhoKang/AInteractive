use crate::{Error, INTERNAL, INVALID, Ports, Result, random, validation::*};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{DirBuilder, OpenOptions},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const ACTIVE: &str = "('dispatched','uncertain','in_progress','needs_input','verifying')";
const MISSING: Error = Error(404, "댓글을 찾을 수 없습니다.");
fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}
// JSON.stringify는 10⁻⁶부터 소수 표기, 그 미만은 지수 표기를 쓴다.
struct JsNumbers;
impl serde_json::ser::Formatter for JsNumbers {
    fn write_f64<W: ?Sized + std::io::Write>(&mut self, w: &mut W, n: f64) -> std::io::Result<()> {
        if (1e-6..1e-5).contains(&n.abs()) {
            write!(w, "{n}")
        } else {
            serde_json::ser::CompactFormatter.write_f64(w, n)
        }
    }
}
fn original_hash(project_id: &str, body: &str, selection: &Value) -> Result<String> {
    let input = json!({"projectId":project_id,"body":body,"selection":selection});
    let mut buf = Vec::new();
    input
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut buf, JsNumbers,
        ))
        .map_err(|_| INTERNAL)?;
    Ok(format!("{:x}", Sha256::digest(buf)))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn add(a: &mut Value, status: &str, message: &str, id: Option<&str>) -> Result<()> {
    a["status"] = json!(status);
    a["events"].as_array_mut().ok_or(INTERNAL)?.push(json!({
        "id":id.map(str::to_owned).unwrap_or_else(||Uuid::new_v4().to_string()),
        "status":status,"message":message,"at":now()
    }));
    Ok(())
}

pub struct Work {
    pub project: Value,
    pub annotation: Value,
    pub token: String,
    pub attempt: i64,
}

pub enum Claim {
    Empty,
    Skipped,
    Send(Work),
}

pub struct Store(Connection, Ports);
impl Store {
    pub fn open(home: &Path, ports: Ports) -> Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(home)?;
        let path = home.join("tasks.sqlite");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)?;
        let info = file.metadata()?;
        if !info.is_file()
            || info.nlink() != 1
            || info.mode() & 0o077 != 0
            || info.uid() != unsafe { libc::getuid() }
        {
            return Err(Error(500, "데이터베이스 소유자와 파일 권한을 확인하세요."));
        }
        drop(file);
        let db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch("PRAGMA busy_timeout=3000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
        let store = Self(db, ports);
        store.transaction(|s| {
            match s
                .0
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?
            {
                0 => s.0.execute_batch(&format!(
                    "
                    CREATE TABLE projects(id TEXT PRIMARY KEY, data TEXT NOT NULL);
                    CREATE TABLE tasks(
                      id TEXT PRIMARY KEY, projectId TEXT NOT NULL REFERENCES projects(id),
                      snapshot TEXT NOT NULL, original TEXT NOT NULL, data TEXT NOT NULL,
                      attempt INTEGER NOT NULL DEFAULT 0, digest TEXT,
                      root TEXT GENERATED ALWAYS AS (json_extract(snapshot,'$.root')),
                      status TEXT GENERATED ALWAYS AS (json_extract(data,'$.status'))
                    );
                    CREATE INDEX by_project ON tasks(projectId);
                    CREATE INDEX outbox ON tasks(status);
                    CREATE UNIQUE INDEX busy ON tasks(root) WHERE status IN {ACTIVE};
                    PRAGMA user_version=1;"
                ))?,
                1 => {}
                _ => return Err(Error(500, "지원하지 않는 데이터베이스 버전입니다.")),
            }
            for a in s.rows("SELECT data FROM tasks WHERE status='dispatched'", [])? {
                s.change(a, "uncertain", "재시작 후 전달 여부를 확인해야 합니다.")?;
            }
            Ok(())
        })?;
        Ok(store)
    }

    pub fn transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        let result = f(self)?;
        tx.commit()?;
        Ok(result)
    }
    fn rows(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Value>> {
        Ok(self
            .0
            .prepare(sql)?
            .query_map(params, |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn projects(&self) -> Result<Value> {
        Ok(Value::Array(
            self.rows("SELECT data FROM projects ORDER BY rowid", [])?,
        ))
    }
    fn project(&self, id: &str) -> Result<Value> {
        self.0
            .query_row("SELECT data FROM projects WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .ok_or(Error(404, "프로젝트를 찾을 수 없습니다."))
    }
    pub fn configure(&self, body: &Value, id: Option<&str>) -> Result<Value> {
        let previous = id.map(|id| self.project(id)).transpose()?;
        let p = project(body, previous.as_ref(), self.1)?;
        let id = p["id"].as_str().ok_or(INTERNAL)?;
        if let Some(old) = previous {
            if (old["root"] != p["root"] || old["origin"] != p["origin"])
                && self
                    .0
                    .prepare("SELECT 1 FROM tasks WHERE projectId=?")?
                    .exists([id])?
            {
                return Err(Error(
                    409,
                    "댓글이 있는 프로젝트의 경로나 출처를 바꾸려면 새 프로젝트를 등록하세요.",
                ));
            }
            if old["threadId"] != p["threadId"] && self.0.prepare(
                "SELECT 1 FROM tasks WHERE projectId=? AND status NOT IN ('failed','resolved')"
            )?.exists([id])? {
                return Err(Error(
                    409,
                    "대기 중이거나 진행 중인 댓글을 처리한 뒤 연결 대화를 변경하세요.",
                ));
            }
        }
        self.0.execute(
            "INSERT INTO projects VALUES(?,?) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            params![id, p],
        )?;
        Ok(p)
    }
    pub fn list(&self, id: &str) -> Result<Value> {
        self.project(id)?;
        Ok(Value::Array(self.rows(
            "SELECT data FROM tasks WHERE projectId=? ORDER BY rowid",
            [id],
        )?))
    }
    pub fn get(&self, id: &str) -> Result<Value> {
        self.0
            .query_row("SELECT data FROM tasks WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .ok_or(MISSING)
    }
    fn save(&self, a: Value) -> Result<Value> {
        self.0.execute(
            "UPDATE tasks SET data=? WHERE id=?",
            params![a, a["id"].as_str().ok_or(INTERNAL)?],
        )?;
        Ok(a)
    }
    fn change(&self, mut a: Value, status: &str, message: &str) -> Result<Value> {
        add(&mut a, status, message, None)?;
        self.save(a)
    }
    pub fn retarget(&self, id: &str, input: &Value) -> Result<Value> {
        let mut a = self.get(id)?;
        fields(input, "target")?;
        a["target"] = target(&input["target"])?;
        self.save(a)
    }
    pub fn enqueue(&self, project_id: &str, input: &Value) -> Result<Value> {
        let project = self.project(project_id)?;
        fields(input, "id body target")?;
        let id = string(&input["id"], 36)?;
        if !valid_uuid(id)
            || id.bytes().any(|c| c.is_ascii_uppercase())
            || id.as_bytes()[14] != b'4'
            || !b"89ab".contains(&id.as_bytes()[19])
        {
            return Err(INVALID);
        }
        let body = string(&input["body"], 4000)?;
        let selection = target(&input["target"])?;
        let original = original_hash(project_id, body, &selection)?;
        let old: Option<String> = self
            .0
            .query_row("SELECT original FROM tasks WHERE id=?", [id], |r| r.get(0))
            .optional()?;
        if let Some(old) = old {
            if old != original {
                return Err(Error(409, "이미 사용한 댓글 ID입니다."));
            }
            return self.get(id);
        }
        let mut a = json!({"id":id,"projectId":project_id,"body":body,"target":selection,"status":"queued","createdAt":now(),"events":[],"files":[],"checks":[]});
        add(
            &mut a,
            "queued",
            "댓글을 저장했습니다. 전달 대기 중입니다.",
            None,
        )?;
        self.0.execute(
            "INSERT INTO tasks(id,projectId,snapshot,original,data) VALUES(?,?,?,?,?)",
            params![id, project_id, project, original, a],
        )?;
        Ok(a)
    }
    fn same_thread(&self, a: &Value, project: &Value) -> Result<bool> {
        Ok(
            self.project(a["projectId"].as_str().ok_or(INTERNAL)?)?["threadId"]
                == project["threadId"],
        )
    }
    pub fn claim(&self) -> Result<Claim> {
        self.transaction(|s| {
            let sql = format!(
                "SELECT snapshot,data,attempt FROM tasks q WHERE status='queued' AND NOT EXISTS
                 (SELECT 1 FROM tasks t WHERE t.root=q.root AND t.status IN {ACTIVE})
                 ORDER BY rowid LIMIT 1"
            );
            let row: Option<(Value, Value, i64)> =
                s.0.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
            let Some((project, a, attempt)) = row else {
                return Ok(Claim::Empty);
            };
            if !s.same_thread(&a, &project)? {
                s.change(
                    a,
                    "failed",
                    "연결 대화가 변경되어 전달하지 않았습니다. 새 댓글을 등록하세요.",
                )?;
                return Ok(Claim::Skipped);
            }
            if !repo_root(&project["root"])
                .is_ok_and(|path| path.to_str() == project["root"].as_str())
            {
                s.change(a, "failed", "저장소 경로를 확인할 수 없습니다.")?;
                return Ok(Claim::Skipped);
            }
            let token = URL_SAFE_NO_PAD.encode(random::<32>()?);
            s.0.execute(
                "UPDATE tasks SET attempt=attempt+1,digest=? WHERE id=?",
                params![hash(&token), a["id"].as_str().ok_or(INTERNAL)?],
            )?;
            let annotation = s.change(
                a,
                "dispatched",
                "전달을 시도했습니다. 작업 시작 회신을 기다립니다.",
            )?;
            Ok(Claim::Send(Work {
                project,
                annotation,
                token,
                attempt: attempt + 1,
            }))
        })
    }
    pub fn uncertain(&self, id: &str, attempt: i64, reason: &str) -> Result<bool> {
        self.transaction(|s| {
            let Some(a) =
                s.0.query_row(
                    "SELECT data FROM tasks WHERE id=? AND attempt=? AND status='dispatched'",
                    params![id, attempt],
                    |r| r.get(0),
                )
                .optional()?
            else {
                return Ok(false);
            };
            s.change(a, "uncertain", reason)?;
            Ok(true)
        })
    }
    pub fn authenticate(&self, id: &str, auth: &str) -> Result<Value> {
        let token = auth
            .strip_prefix("Bearer ")
            .filter(|s| {
                s.len() == 43
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            })
            .ok_or(Error(401, "인증이 필요합니다."))?;
        let (project, a, attempt, digest): (Value, Value, i64, Option<String>) = self
            .0
            .query_row(
                "SELECT snapshot,data,attempt,digest FROM tasks WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(MISSING)?;
        if digest != Some(hash(token)) {
            return Err(Error(401, "유효하지 않은 작업 인증입니다."));
        }
        Ok(json!({"project":project,"annotation":a,"attempt":attempt}))
    }
    pub fn event(&self, id: &str, auth: &str, e: &Value) -> Result<Value> {
        let mut detail = self.authenticate(id, auth)?;
        report(e, detail["project"]["root"].as_str().ok_or(INTERNAL)?)?;
        if e.to_string().contains(&auth[7..]) {
            return Err(INVALID);
        }
        let mut a = detail["annotation"].take();
        if e.get("terminalId").is_some()
            && a.get("terminalId").is_some()
            && e["terminalId"] != a["terminalId"]
        {
            return Err(Error(409, "이미 연결된 워커가 있습니다."));
        }
        if let Some(old) = a["events"]
            .as_array()
            .ok_or(INTERNAL)?
            .iter()
            .find(|v| v["id"] == e["eventId"])
        {
            if old["status"] != e["status"] || old["message"] != e["message"] {
                return Err(Error(409, "이미 사용한 이벤트 ID입니다."));
            }
            return Ok(a);
        }
        let status = e["status"].as_str().ok_or(INVALID)?;
        if !matches!(
            (a["status"].as_str().ok_or(INTERNAL)?, status),
            ("dispatched", "uncertain")
                | (
                    "dispatched" | "uncertain",
                    "in_progress" | "needs_input" | "failed"
                )
                | (
                    "in_progress",
                    "in_progress" | "needs_input" | "verifying" | "failed"
                )
                | ("needs_input", "in_progress" | "failed")
                | ("verifying", "review_required" | "failed")
        ) {
            return Err(Error(409, "현재 상태에서 처리할 수 없는 보고입니다."));
        }
        if status == "verifying" {
            a["checks"] = json!([])
        }
        for k in ["terminalId", "files", "checks"] {
            if let Some(v) = e.get(k) {
                a[k] = v.clone()
            }
        }
        if status == "review_required"
            && a["checks"].as_array().is_none_or(|checks| {
                checks.is_empty() || checks.iter().any(|c| c["status"] != "passed")
            })
        {
            return Err(Error(409, "검증 통과 결과가 필요합니다."));
        }
        add(
            &mut a,
            status,
            e["message"].as_str().ok_or(INVALID)?,
            e["eventId"].as_str(),
        )?;
        self.save(a)
    }
    fn revoke(&self, id: &str) -> Result<()> {
        self.0
            .execute("UPDATE tasks SET digest=NULL WHERE id=?", [id])?;
        Ok(())
    }
    pub fn cancel(&self, id: &str, input: &Value) -> Result<Value> {
        fields(input, "confirmed lastEventId")?;
        if input["confirmed"] != true || input["lastEventId"].as_str().is_none_or(str::is_empty) {
            return Err(Error(400, "미접수 여부를 먼저 확인하세요."));
        }
        let a = self.get(id)?;
        if a["events"]
            .as_array()
            .and_then(|v| v.last())
            .is_none_or(|v| v["id"] != input["lastEventId"])
        {
            return Err(Error(
                409,
                "진행 기록이 변경되었습니다. 최신 상태를 확인하세요.",
            ));
        }
        if !matches!(a["status"].as_str(), Some("dispatched" | "uncertain"))
            || a.get("terminalId").is_some()
        {
            return Err(Error(409, "접수 전인 전달만 취소할 수 있습니다."));
        }
        self.revoke(id)?;
        self.change(
            a,
            "failed",
            "미접수를 확인해 전달을 취소했습니다. 필요하면 재시도하세요.",
        )
    }
    pub fn action(&self, id: &str, action: &str) -> Result<Value> {
        let mut a = self.get(id)?;
        match (action, a["status"].as_str().ok_or(INTERNAL)?) {
            ("resolve", "review_required") => {
                self.change(a, "resolved", "사용자가 해결을 확인했습니다.")
            }
            ("reopen", "resolved") => {
                self.change(a, "review_required", "다시 확인을 요청했습니다.")
            }
            ("retry", "failed") => {
                let snapshot =
                    self.0
                        .query_row("SELECT snapshot FROM tasks WHERE id=?", [id], |r| r.get(0))?;
                if !self.same_thread(&a, &snapshot)? {
                    return Err(Error(
                        409,
                        "연결 대화가 변경되었습니다. 새 댓글을 등록하세요.",
                    ));
                }
                self.revoke(id)?;
                a.as_object_mut()
                    .ok_or(INTERNAL)?
                    .shift_remove("terminalId");
                a["files"] = json!([]);
                a["checks"] = json!([]);
                self.change(a, "queued", "재시도 대기 중입니다.")
            }
            _ => Err(Error(409, "현재 상태에서는 요청을 처리할 수 없습니다.")),
        }
    }
}
