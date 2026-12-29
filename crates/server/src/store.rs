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
mod scheduler;
pub use scheduler::Job;

const ACTIVE: &str =
    "('dispatched','uncertain','in_progress','needs_input','verifying','cancelling')";
const MISSING: Error = Error(404, "작업을 찾을 수 없습니다.");
fn orchestrator(project: &Value) -> &str {
    project["execution"]["orchestrator"]["agent"]
        .as_str()
        .unwrap_or("codex")
}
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
fn original_hash(
    project_id: &str,
    body: &str,
    selection: &Value,
    title: Option<&str>,
) -> Result<String> {
    let mut input = json!({"projectId":project_id,"body":body,"selection":selection});
    // Preserve the existing idempotency key for requests without a title.
    if let Some(title) = title {
        input["title"] = json!(title);
    }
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
    pub notice: Option<i64>,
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

fn version(a: &Value) -> Result<u8> {
    match a.get("workflowVersion") {
        None => Ok(1),
        Some(v) if v == 1 => Ok(1),
        Some(v) if v == 2 => Ok(2),
        Some(v) if v == 3 => Ok(3),
        _ => Err(Error(409, "지원하지 않는 작업 버전입니다.")),
    }
}

fn allowed_worker(project: &Value, w: &Value) -> bool {
    match project.get("execution") {
        None => w["agent"] == "codex",
        Some(settings) => settings["workers"].as_array().is_some_and(|workers| {
            workers.iter().any(|v| {
                v["agent"] == w["agent"]
                    && (worker_model(v).is_empty() || worker_model(v) == worker_model(w))
            })
        }),
    }
}

fn evidence(c: &Value) -> bool {
    c["name"].as_str().is_some_and(|name| {
        name.split_once(" | ")
            .is_some_and(|(test, evidence)| !test.trim().is_empty() && !evidence.trim().is_empty())
    })
}

fn direct_event(a: &mut Value, e: &Value, project: &Value, status: &str) -> Result<()> {
    let conflict = Error(409, "워커 실행과 변경 결과, 독립 검증 순서를 확인하세요.");
    let running = a["status"] == "in_progress";
    let edited = a.get("worker").is_some();
    let attached = a.get("terminalId").is_some();
    if e.get("round") != a.get("round") {
        return Err(Error(409, "현재 워커 회차의 보고만 허용합니다."));
    }
    if matches!(status, "verifying" | "review_required")
        && a["worker"]["checks"]
            .as_array()
            .is_some_and(|checks| checks.iter().any(|c| c["status"] == "failed"))
    {
        return Err(Error(
            409,
            "워커 검사에 실패했습니다. 재작업 후 다시 검증하세요.",
        ));
    }
    if e.get("checks").is_some() && !matches!(status, "failed" | "review_required")
        || e.get("terminalId").is_some() && status != "in_progress"
        || e.get("files").is_some() != e.get("worker").is_some()
        || status == "verifying" && (!edited || !attached)
        || status == "review_required" && (!edited || e.get("checks").is_none())
    {
        return Err(conflict);
    }
    if e["nextRound"] == true {
        if !attached
            || status != "in_progress"
            || e.get("terminalId").is_some()
            || e.get("worker").is_some()
            || !(a["status"] == "needs_input" || edited && (running || a["status"] == "verifying"))
        {
            return Err(conflict);
        }
        let data = a.as_object_mut().ok_or(INTERNAL)?;
        data.shift_remove("worker");
        data.shift_remove("terminalId");
        a["checks"] = json!([]);
        a["round"] = json!(a["round"].as_u64().unwrap_or(0) + 1);
    }
    if let Some(w) = e.get("worker") {
        if !running
            || status != "in_progress"
            || !attached
            || edited
            || e["files"].as_array().is_none_or(Vec::is_empty)
        {
            return Err(conflict);
        }
        if !allowed_worker(project, w) {
            return Err(Error(409, "등록한 워커와 실행 결과가 일치하지 않습니다."));
        }
        let files = a["files"].as_array_mut().ok_or(INTERNAL)?;
        for path in e["files"].as_array().ok_or(INVALID)? {
            if !files.contains(path) {
                files.push(path.clone());
            }
        }
        if files.len() > 128 {
            return Err(INVALID);
        }
        a["worker"] = w.clone();
    }
    if status == "review_required"
        && e["checks"]
            .as_array()
            .is_none_or(|checks| checks.iter().any(|c| !evidence(c)))
    {
        return Err(Error(409, "검사명과 실제 전후 근거가 필요합니다."));
    }
    Ok(())
}

pub struct Store(Connection, Ports, std::path::PathBuf);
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
        let store = Self(db, ports, home.to_owned());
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
            s.init_scheduler()?;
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
                    "작업이 있는 프로젝트의 경로나 출처를 바꾸려면 새 프로젝트를 등록하세요.",
                ));
            }
            if orchestrator(&old) != orchestrator(&p) && old["threadId"] == p["threadId"] {
                return Err(Error(
                    400,
                    "오케스트레이터를 변경할 때는 해당 에이전트의 대화 ID를 입력하세요.",
                ));
            }
            if old["threadId"] != p["threadId"] && self.0.prepare(
                "SELECT 1 FROM tasks WHERE projectId=? AND status NOT IN ('failed','resolved','cancelled')"
            )?.exists([id])? {
                return Err(Error(
                    409,
                    "대기 중이거나 진행 중인 작업을 처리한 뒤 연결 대화를 변경하세요.",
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
    #[cfg(test)]
    pub fn enqueue_v2(&self, project_id: &str, input: &Value) -> Result<Value> {
        let mut a = self.enqueue(project_id, input)?;
        a["workflowVersion"] = json!(2);
        self.save(a)
    }
    pub fn enqueue(&self, project_id: &str, input: &Value) -> Result<Value> {
        let project = self.project(project_id)?;
        fields(input, "id title body target")?;
        let id = string(&input["id"], 36)?;
        if !valid_uuid(id)
            || id.bytes().any(|c| c.is_ascii_uppercase())
            || id.as_bytes()[14] != b'4'
            || !b"89ab".contains(&id.as_bytes()[19])
        {
            return Err(INVALID);
        }
        let body = string(&input["body"], 4000)?;
        let title = input.get("title").map(|v| string(v, 120)).transpose()?;
        if title.is_some_and(|s| s.contains(['\r', '\n'])) {
            return Err(INVALID);
        }
        let selection = target(&input["target"])?;
        let original = original_hash(project_id, body, &selection, title)?;
        let old: Option<String> = self
            .0
            .query_row("SELECT original FROM tasks WHERE id=?", [id], |r| r.get(0))
            .optional()?;
        if let Some(old) = old {
            if old != original {
                return Err(Error(409, "이미 사용한 작업 ID입니다."));
            }
            return self.get(id);
        }
        let mut a = json!({"id":id,"projectId":project_id,"workflowVersion":3,"body":body,"target":selection,"status":"queued","createdAt":now(),"events":[],"files":[],"checks":[]});
        if let Some(title) = title {
            a["title"] = json!(title);
        }
        add(
            &mut a,
            "queued",
            "작업을 저장했습니다. 전달 대기 중입니다.",
            None,
        )?;
        self.0.execute(
            "INSERT INTO tasks(id,projectId,snapshot,original,data) VALUES(?,?,?,?,?)",
            params![id, project_id, project, original, a],
        )?;
        Ok(a)
    }
    fn same_thread(&self, a: &Value, project: &Value) -> Result<bool> {
        let current = self.project(a["projectId"].as_str().ok_or(INTERNAL)?)?;
        Ok(current["threadId"] == project["threadId"]
            && orchestrator(&current) == orchestrator(project))
    }
    pub fn claim(&self) -> Result<Claim> {
        self.transaction(|s| {
            let sql = format!(
                "SELECT snapshot,data,attempt FROM tasks q WHERE status='queued' AND NOT EXISTS
                 (SELECT 1 FROM tasks t WHERE t.status IN {ACTIVE} AND
                  (((t.root=q.root OR instr(t.root,q.root||'/')=1 OR instr(q.root,t.root||'/')=1)
                   AND (json_extract(q.data,'$.workflowVersion') IS NOT 3 OR
                    json_extract(t.data,'$.workflowVersion') IS NOT 3))
                   OR (t.status='dispatched' AND json_extract(t.snapshot,'$.threadId')=json_extract(q.snapshot,'$.threadId'))))
                 AND NOT EXISTS (SELECT 1 FROM deliveries WHERE task=q.id AND state='busy' AND retry_at>?)
                 ORDER BY q.rowid LIMIT 1"
            );
            let row: Option<(Value, Value, i64)> =
                s.0.query_row(&sql, [now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?;
            let Some((project, a, attempt)) = row else {
                return Ok(Claim::Empty);
            };
            if let Err(error) = version(&a) {
                s.change(a, "failed", error.1)?;
                return Ok(Claim::Skipped);
            }
            if !s.same_thread(&a, &project)? {
                s.change(
                    a,
                    "failed",
                    "연결 대화가 변경되어 전달하지 않았습니다. 새 작업을 추가하세요.",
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
                notice: None,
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
        let direct = match version(&detail["annotation"])? {
            3 => {
                return Err(Error(
                    409,
                    "서버가 관리하는 작업에는 직접 보고할 수 없습니다.",
                ));
            }
            v => v == 2,
        };
        report(e, detail["project"]["root"].as_str().ok_or(INTERNAL)?)?;
        let payload = e.to_string();
        if payload.contains(&auth[7..]) {
            return Err(INVALID);
        }
        let mut a = detail["annotation"].take();
        if !direct
            && ["worker", "nextRound", "round"]
                .iter()
                .any(|key| e.get(*key).is_some())
        {
            return Err(Error(
                409,
                "구버전 작업은 읽기 전용 워커만 사용할 수 있습니다.",
            ));
        }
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
            if old["status"] != e["status"]
                || old["message"] != e["message"]
                || old.get("reportHash").is_some_and(|v| v != &hash(&payload))
            {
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
        ) && !(direct
            && a["status"] == "verifying"
            && status == "in_progress"
            && e["nextRound"] == true)
        {
            return Err(Error(409, "현재 상태에서 처리할 수 없는 보고입니다."));
        }
        if direct {
            direct_event(&mut a, e, &detail["project"], status)?;
        } else if let Some(files) = e.get("files") {
            a["files"] = files.clone();
        }
        if status == "verifying" {
            a["checks"] = json!([])
        }
        for k in ["terminalId", "checks"] {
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
        a["events"]
            .as_array_mut()
            .and_then(|events| events.last_mut())
            .ok_or(INTERNAL)?["reportHash"] = json!(hash(&payload));
        self.save(a)
    }
    fn revoke(&self, id: &str) -> Result<()> {
        self.0
            .execute("UPDATE tasks SET digest=NULL WHERE id=?", [id])?;
        Ok(())
    }
    fn confirmed_task(&self, id: &str, input: &Value, missing: Error) -> Result<Value> {
        fields(input, "confirmed lastEventId")?;
        if input["confirmed"] != true || input["lastEventId"].as_str().is_none_or(str::is_empty) {
            return Err(missing);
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
        Ok(a)
    }
    pub fn cancel(&self, id: &str, input: &Value) -> Result<Value> {
        let a = self.confirmed_task(id, input, Error(400, "미접수 여부를 먼저 확인하세요."))?;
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
                self.change(a, "resolved", "사용자가 작업을 완료했습니다.")
            }
            ("reopen", "resolved") => {
                self.change(a, "review_required", "다시 확인을 요청했습니다.")
            }
            ("retry", "failed" | "cancelled") => {
                version(&a)?;
                let snapshot =
                    self.0
                        .query_row("SELECT snapshot FROM tasks WHERE id=?", [id], |r| r.get(0))?;
                if !self.same_thread(&a, &snapshot)? {
                    return Err(Error(
                        409,
                        "연결 대화가 변경되었습니다. 새 작업을 추가하세요.",
                    ));
                }
                self.revoke(id)?;
                self.0.execute("UPDATE deliveries SET state='obsolete' WHERE task=? AND state IN ('ready','unknown','busy')",[id])?;
                for key in ["terminalId", "worker", "round"] {
                    a.as_object_mut().ok_or(INTERNAL)?.shift_remove(key);
                }
                a["files"] = json!([]);
                a["checks"] = json!([]);
                self.change(a, "queued", "재시도 대기 중입니다.")
            }
            _ => Err(Error(409, "현재 상태에서는 요청을 처리할 수 없습니다.")),
        }
    }
}
