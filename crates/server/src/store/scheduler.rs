use super::*;
use std::{collections::BTreeSet, io::Read};

const AMBIGUOUS: &str = "실행 여부를 확인할 수 없어 재실행하지 않습니다. 작업 결과를 기다립니다.";
const FAILED: &str =
    "작업이 실패했거나 결과를 확인할 수 없습니다. 변경 파일과 실행 기록을 확인하세요.";

pub struct Job {
    pub id: String,
    pub task: String,
    pub attempt: i64,
    pub root: String,
    pub kind: String,
    pub request: Value,
    pub cancelling: bool,
}

impl Job {
    pub fn name(&self) -> String {
        format!(
            "ai-{}",
            self.id
                .chars()
                .filter(|&c| c != '-')
                .take(24)
                .collect::<String>()
        )
    }
}

impl Store {
    pub(super) fn init_scheduler(&self) -> Result<()> {
        self.0.execute_batch(&format!("
            DROP INDEX IF EXISTS busy;
            CREATE UNIQUE INDEX IF NOT EXISTS legacy_busy ON tasks(root)
              WHERE status IN {ACTIVE} AND json_extract(data,'$.workflowVersion') IS NOT 3;
            CREATE TABLE IF NOT EXISTS scheduler(
              id INTEGER PRIMARY KEY CHECK(id=1), maxLeads INTEGER NOT NULL CHECK(maxLeads BETWEEN 1 AND 8),
              maxWorkers INTEGER NOT NULL CHECK(maxWorkers BETWEEN 1 AND 8));
            INSERT OR IGNORE INTO scheduler VALUES(1,2,3);
            CREATE TABLE IF NOT EXISTS leads(
              task TEXT PRIMARY KEY REFERENCES tasks(id), admitted INTEGER NOT NULL DEFAULT 0,
              answer TEXT NOT NULL, question TEXT NOT NULL DEFAULT '', scope TEXT NOT NULL DEFAULT '[]', held INTEGER NOT NULL DEFAULT 0,
              hashes TEXT NOT NULL DEFAULT '{{}}', failures TEXT NOT NULL DEFAULT '{{}}', stop TEXT, reason TEXT);
            CREATE TABLE IF NOT EXISTS jobs(
              id TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id), attempt INTEGER NOT NULL,
              kind TEXT NOT NULL, payload TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'waiting',
              started INTEGER, completed INTEGER);
            CREATE INDEX IF NOT EXISTS job_state ON jobs(state);
            CREATE INDEX IF NOT EXISTS job_task ON jobs(task,attempt);
            CREATE TABLE IF NOT EXISTS deliveries(
              task TEXT NOT NULL REFERENCES tasks(id), attempt INTEGER NOT NULL, status TEXT NOT NULL,
              state TEXT NOT NULL DEFAULT 'ready', retry_at INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS delivery_state ON deliveries(state);
            UPDATE deliveries SET state='unknown' WHERE state='sending';
        "))?;
        for id in self.rows("SELECT json_quote(id) FROM jobs WHERE state='running'", [])? {
            self.ambiguous(id.as_str().ok_or(INTERNAL)?)?;
        }
        Ok(())
    }

    pub fn claim_notice(&self) -> Result<Option<Work>> {
        self.transaction(|s| {
            let work =
                s.0.query_row(
                    "SELECT d.rowid,t.snapshot,t.data,t.attempt FROM deliveries d
                 JOIN tasks t ON t.id=d.task AND t.attempt=d.attempt AND t.status=d.status
                 JOIN projects p ON p.id=t.projectId
                 WHERE d.state='ready' AND d.retry_at<=? AND t.digest IS NOT NULL
                   AND json_extract(p.data,'$.threadId')=json_extract(t.snapshot,'$.threadId')
                   AND coalesce(json_extract(p.data,'$.execution.orchestrator.agent'),'codex')=coalesce(json_extract(t.snapshot,'$.execution.orchestrator.agent'),'codex')
                 ORDER BY d.rowid LIMIT 1",
                    [now()],
                    |r| {
                        Ok(Work {
                            notice: Some(r.get(0)?),
                            project: r.get(1)?,
                            annotation: r.get(2)?,
                            attempt: r.get(3)?,
                            token: String::new(),
                        })
                    },
                )
                .optional()?;
            if let Some(w) = &work {
                s.0.execute(
                    "UPDATE deliveries SET state='sending' WHERE rowid=?",
                    [w.notice],
                )?;
            }
            Ok(work)
        })
    }

    pub fn sent_notice(&self, seq: i64, result: Result<crate::dispatch::Delivery>) -> Result<()> {
        use crate::dispatch::Delivery;
        let state = match result {
            Ok(Delivery::Queued) => "sent",
            Ok(Delivery::Busy) => "ready",
            _ => "unknown",
        };
        self.0.execute(
            "UPDATE deliveries SET state=?,retry_at=? WHERE rowid=? AND state='sending'",
            params![state, now() + 5000, seq],
        )?;
        Ok(())
    }

    pub fn busy(&self, id: &str, attempt: i64) -> Result<()> {
        self.transaction(|s| {
            if s.0.execute(
                "UPDATE tasks SET digest=NULL WHERE id=? AND attempt=? AND status='dispatched'",
                params![id,attempt],
            )? == 0 {
                return Ok(());
            }
            let a=s.get(id)?;
            let retries:u64=s.0.query_row(
                "SELECT count(*) FROM deliveries WHERE task=? AND state='busy'",
                [id],|r|r.get(0),
            )?;
            if retries>=2 {
                s.change(a,"failed","기존 대화가 계속 작업 중입니다. 대화 종료 후 다시 시도하세요.")?;
            } else {
                s.0.execute(
                    "INSERT INTO deliveries(task,attempt,status,state,retry_at) VALUES(?,?,'queued','busy',?)",
                    params![id,attempt,now()+5000*(retries+1)],
                )?;
                s.change(a,"queued","기존 대화가 끝나면 전달을 다시 시도합니다.")?;
            }
            Ok(())
        })
    }

    pub fn delegate(&self, id: &str, auth: &str, input: &Value) -> Result<Value> {
        let mut detail = self.authenticate(id, auth)?;
        let a = detail["annotation"].take();
        let conflict = Error(409, "현재 상태에서는 위임할 수 없습니다.");
        if version(&a)? != 3 {
            return Err(conflict);
        }
        fields(input, "answer")?;
        let answer = match (a["status"].as_str(), input.get("answer")) {
            (Some("dispatched" | "uncertain"), None) => "",
            (Some("needs_input"), Some(v)) => string(v, 4000)?,
            _ => return Err(conflict),
        };
        if answer.contains(&auth[7..]) {
            return Err(INVALID);
        }
        let attempt = detail["attempt"].as_i64().ok_or(INTERNAL)?;
        let mut phase = "plan";
        if answer.is_empty() {
            self.0.execute("DELETE FROM leads WHERE task=?", [id])?;
            self.0
                .execute("INSERT INTO leads(task,answer) VALUES(?,'')", [id])?;
        } else {
            self.0.execute(
                "UPDATE deliveries SET state='obsolete' WHERE task=? AND state IN ('ready','sending','unknown')",
                [id],
            )?;
            if self.0.execute(
                "UPDATE leads SET answer=?,question=reason,stop=NULL,reason=NULL WHERE task=? AND stop='needs_input'",
                params![answer,id],
            )? != 1 {
                return Err(conflict)
            }
            if self.0.query_row(
                "SELECT kind='review' FROM jobs WHERE task=? AND attempt=? AND state='needs_input' ORDER BY rowid DESC LIMIT 1",
                params![id,attempt],|r|r.get::<_,bool>(0),
            )? {
                phase="review";
            }
        }
        self.enqueue_job(id, attempt, phase, &json!({}))?;
        self.change(a, "in_progress", "리드 작업을 대기열에 등록했습니다.")
    }

    fn enqueue_job(&self, task: &str, attempt: i64, kind: &str, payload: &Value) -> Result<()> {
        self.0.execute(
            "INSERT INTO jobs(id,task,attempt,kind,payload) VALUES(?,?,?,?,?)",
            params![Uuid::new_v4().to_string(), task, attempt, kind, payload],
        )?;
        Ok(())
    }

    pub fn limits(&self, input: &Value) -> Result<()> {
        fields(input, "maxLeads maxWorkers")?;
        self.0.execute(
            "UPDATE scheduler SET maxLeads=?,maxWorkers=?",
            params![limit(&input["maxLeads"])?, limit(&input["maxWorkers"])?],
        )?;
        Ok(())
    }

    pub fn scheduler(&self, resource: &Value) -> Result<Value> {
        let mut snapshot = self.queue(resource, false)?.0;
        let mut active = Vec::new();
        let mut stmt=self.0.prepare(
            "SELECT j.id,j.task,j.attempt,j.kind,j.state,t.snapshot,t.status='cancelling' FROM jobs j
             JOIN tasks t ON t.id=j.task AND j.attempt=t.attempt JOIN leads l ON l.task=t.id
             WHERE l.admitted AND (j.state IN ('running','unknown') OR j.rowid=(
               SELECT max(k.rowid) FROM jobs k WHERE k.task=t.id AND k.attempt=t.attempt AND k.kind!='worker' AND k.started IS NOT NULL))
             ORDER BY j.rowid")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let task: String = row.get(1)?;
            let kind: String = row.get(3)?;
            let state: String = row.get(4)?;
            let project: Value = row.get(5)?;
            let execution = settings(&project)?;
            let worker = kind == "worker";
            let lead = &execution["lead"];
            let choices = if worker {
                execution["workers"].as_array().ok_or(INTERNAL)?.as_slice()
            } else {
                std::slice::from_ref(lead)
            };
            let selected = crate::dispatch::jobs::selected(&self.2, &task, row.get(2)?, &id)
                .ok()
                .filter(|v| {
                    choices.iter().any(|choice| {
                        choice["agent"] == v["agent"]
                            && choice["effort"] == v["effort"]
                            && (worker_model(choice).is_empty()
                                || worker_model(choice) == worker_model(v))
                    })
                });
            let status = match (state.as_str(), kind.as_str()) {
                _ if row.get::<_, bool>(6)? => "취소 중",
                ("unknown", _) => "실행 여부 확인 대기",
                ("running", "worker") if selected.is_none() => "워커 선택 대기",
                ("running", "worker") => "수정 중",
                ("running", "plan") => "계획 수립 중",
                ("running", "review") => "변경 검토 중",
                _ => "워커 결과 대기",
            };
            let choice = selected.unwrap_or_else(|| {
                if worker {
                    json!({"agent":"","model":"","effort":""})
                } else {
                    lead.clone()
                }
            });
            active.push(json!({"projectId":project["id"],"annotationId":task,"jobId":id,"role":if worker {"worker"} else {"lead"},
                "agent":choice["agent"],"model":worker_model(&choice),"effort":choice["effort"],"status":status}));
        }
        snapshot["active"] = Value::Array(active);
        Ok(snapshot)
    }

    pub fn reserve(&self, resource: &Value) -> Result<Option<Job>> {
        self.transaction(|s| Ok(s.queue(resource, true)?.1))
    }

    // Selection and the whole batch reservation share one IMMEDIATE transaction.
    fn queue(&self, resource: &Value, reserve: bool) -> Result<(Value, Option<Job>)> {
        let (max_leads,max_workers,active_leads,active_workers):(u64,u64,u64,u64)=self.0.query_row(
            "SELECT maxLeads,maxWorkers,(SELECT count(*) FROM leads WHERE admitted),
             (SELECT count(*) FROM jobs WHERE kind='worker' AND state IN ('running','unknown')) FROM scheduler",
            [],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        let mut queue = Vec::new();
        let mut pending=self.0.prepare(
            "SELECT j.id,j.task,j.attempt,j.kind,j.payload,t.root,t.snapshot,t.projectId,l.admitted,l.answer,l.scope,l.held,
              (SELECT count(*) FROM leads x JOIN tasks y ON y.id=x.task WHERE x.admitted AND y.projectId=t.projectId),
              (SELECT count(*) FROM jobs b WHERE b.task=j.task AND b.state IN ('running','unknown') AND b.kind='worker'),
              EXISTS(SELECT 1 FROM jobs b WHERE b.task=j.task AND b.state='unknown'), l.question
             FROM jobs j JOIN tasks t ON t.id=j.task AND t.attempt=j.attempt JOIN leads l ON l.task=t.id
             WHERE j.state='waiting' ORDER BY j.rowid")?;
        let mut rows = pending.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let task: String = row.get(1)?;
            let kind: String = row.get(3)?;
            let root: String = row.get(5)?;
            let project: Value = row.get(6)?;
            let pid: String = row.get(7)?;
            let admitted: bool = row.get(8)?;
            let scope: Value = row.get(10)?;
            let held: bool = row.get(11)?;
            let workers: u64 = row.get(13)?;
            let mut execution = settings(&project)?;
            let live = settings(&self.project(&pid)?)?;
            for key in ["maxLeads", "maxWorkersPerLead"] {
                execution[key] = live[key].clone();
            }
            let per_lead = limit(&execution["maxWorkersPerLead"])?;
            let worker = kind == "worker";
            let role = if worker { "worker" } else { "lead" };
            let reason = if row.get::<_, bool>(14)? {
                Some(AMBIGUOUS)
            } else if resource["ready"] != true {
                Some(
                    resource["reason"]
                        .as_str()
                        .unwrap_or("시스템 자원 확인 대기"),
                )
            } else if !admitted && active_leads >= max_leads {
                Some("전체 리드 한도 대기")
            } else if !admitted && row.get::<_, u64>(12)? >= limit(&execution["maxLeads"])? {
                Some("프로젝트 리드 한도 대기")
            } else if worker && active_workers >= max_workers {
                Some("전체 워커 한도 대기")
            } else if worker && workers >= per_lead {
                Some("리드별 워커 한도 대기")
            } else if worker && workers > 0 && exclusive(&scope) {
                Some("공용 파일 순차 작업 대기")
            } else if !held
                && !scope.as_array().ok_or(INTERNAL)?.is_empty()
                && self.conflict(&root, &scope)?
            {
                Some("다른 작업의 파일 사용 종료 대기")
            } else {
                None
            };
            if !reserve || reason.is_some() {
                if !reserve {
                    queue.push(json!({"projectId":pid,"annotationId":task,"role":role,"reason":reason.unwrap_or("실행 대기")}));
                }
                continue;
            }
            let attempt = row.get(2)?;
            let answer: String = row.get(9)?;
            let question: String = row.get(15)?;
            let payload: Value = row.get(4)?;
            drop(rows);
            let mut a = self.get(&task)?;
            let prior=self.rows("SELECT json_quote(id) FROM jobs WHERE task=? AND attempt=? AND state='edited' ORDER BY completed,rowid",params![task,attempt])?;
            let mut request = json!({"version":3,"role":role,"body":a["body"],"target":a["target"],"clarification":answer,
                "execution":execution,"priorJobs":prior});
            if worker {
                request["instruction"] = payload["instruction"].clone();
                request["files"] = payload["files"].clone();
            } else {
                request["phase"] = json!(kind);
                if !question.is_empty() {
                    request["clarification"] = json!(format!("질문: {question}\n답변: {answer}"));
                }
                request["resource"] = resource.clone();
                request["maxWorkers"] = json!(max_workers.min(per_lead));
            }
            let job = Job {
                id,
                task,
                attempt,
                kind,
                root,
                request,
                cancelling: false,
            };
            self.0.execute(
                "UPDATE leads SET admitted=1,held=(scope!='[]') WHERE task=?",
                [&job.task],
            )?;
            self.0.execute(
                "UPDATE jobs SET state='running',started=? WHERE id=?",
                params![now(), job.id],
            )?;
            let verify = if held && worker {
                &job.request["files"]
            } else {
                &scope
            };
            if !repo_root(&project["root"]).is_ok_and(|p| p == Path::new(&job.root))
                || self.verify_scope(&job, verify).is_err()
            {
                self.stop_job(
                    &job,
                    a,
                    "failed",
                    "저장소 경로나 이전 수정 내용이 바뀌어 실행을 중단했습니다.",
                )?;
                return Ok((Value::Null, None));
            }
            if worker || a.get("worker").is_none() {
                a["terminalId"] = json!(job.name());
            }
            let message = match job.kind.as_str() {
                "plan" => "리드가 작업 범위를 확인합니다.",
                "worker" => "워커가 배정된 파일을 수정합니다.",
                _ => "리드가 변경 결과를 검토합니다.",
            };
            let status = if job.kind == "review" {
                "verifying"
            } else {
                "in_progress"
            };
            self.change(a, status, message)?;
            return Ok((Value::Null, Some(job)));
        }
        if !reserve {
            queue.extend(self.rows(
                "SELECT json_object('projectId',t.projectId,'annotationId',t.id,'role',
                CASE WHEN j.kind='worker' THEN 'worker' ELSE 'lead' END,'reason',?)
                FROM jobs j JOIN tasks t ON j.task=t.id WHERE j.state='unknown'",
                [AMBIGUOUS],
            )?);
            queue.extend(self.rows("SELECT json_object('projectId',t.projectId,'annotationId',t.id,'role','supervisor','reason',
                CASE WHEN d.state='unknown' THEN '대화 알림 전달 여부가 불명확합니다. 대화를 확인하세요.'
                     WHEN json_extract(p.data,'$.threadId')<>json_extract(t.snapshot,'$.threadId')
                       OR coalesce(json_extract(p.data,'$.execution.orchestrator.agent'),'codex')<>coalesce(json_extract(t.snapshot,'$.execution.orchestrator.agent'),'codex') THEN '연결 대화 변경으로 알림을 보류했습니다.'
                     ELSE '기존 대화에 알림 전달 대기' END)
                FROM deliveries d JOIN tasks t ON d.task=t.id AND d.attempt=t.attempt AND d.status=t.status
                JOIN projects p ON p.id=t.projectId WHERE d.state IN ('ready','unknown','busy') ORDER BY d.rowid",[])?);
        }
        Ok((
            json!({"maxLeads":max_leads,"maxWorkers":max_workers,"activeLeads":active_leads,
            "activeWorkers":active_workers,"resource":resource,"queue":queue}),
            None,
        ))
    }

    fn conflict(&self, root: &str, scope: &Value) -> Result<bool> {
        let root = Path::new(root);
        let held=self.rows(
            "SELECT json_object('root',t.root,'files',json(scope)) FROM leads l JOIN tasks t ON t.id=l.task WHERE held",
            [],
        )?;
        for lock in held {
            let base = Path::new(lock["root"].as_str().ok_or(INTERNAL)?);
            let other = &lock["files"];
            if !root.starts_with(base) && !base.starts_with(root) {
                continue;
            }
            if exclusive(scope)
                || exclusive(other)
                || names(scope).any(|a| {
                    let file = root.join(a);
                    names(other).any(|b| {
                        file.as_os_str()
                            .eq_ignore_ascii_case(base.join(b).as_os_str())
                    })
                })
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn verify_scope(&self, job: &Job, scope: &Value) -> Result<()> {
        paths(scope, &job.root, true)?;
        let hashes: Value =
            self.0
                .query_row("SELECT hashes FROM leads WHERE task=?", [&job.task], |r| {
                    r.get(0)
                })?;
        for path in names(scope) {
            let file = Path::new(&job.root).join(path);
            let meta = file.symlink_metadata()?;
            if !meta.is_file() || meta.nlink() != 1 || file.canonicalize()? != file {
                return Err(INVALID);
            }
            if let Some(expected) = hashes.get(path)
                && file_hash(&job.root, path)? != *expected
            {
                return Err(INVALID);
            }
        }
        Ok(())
    }

    pub fn cancel_task(&self, id: &str, input: &Value) -> Result<Value> {
        let a = self.confirmed_task(id, input, INVALID)?;
        let cancellable = match a["status"].as_str() {
            Some("queued" | "dispatched") => a.get("terminalId").is_none(),
            Some("in_progress" | "verifying" | "needs_input") => true,
            _ => false,
        };
        if version(&a)? != 3 || !cancellable {
            return Err(Error(409, "현재 상태에서는 요청을 처리할 수 없습니다."));
        }
        self.revoke(id)?;
        self.0.execute(
            "UPDATE jobs SET state='skipped' WHERE task=? AND state='waiting'",
            [id],
        )?;
        self.cancel_progress(id, a)
    }

    fn cancel_progress(&self, id: &str, a: Value) -> Result<Value> {
        if self
            .0
            .prepare("SELECT 1 FROM jobs WHERE task=? AND state IN ('running','unknown')")?
            .exists([id])?
        {
            if a["status"] == "cancelling" {
                return self.save(a);
            }
            return self.change(a, "cancelling", "실행 중인 작업이 종료되기를 기다립니다.");
        }
        self.0
            .execute("UPDATE leads SET admitted=0,held=0 WHERE task=?", [id])?;
        self.change(
            a,
            "cancelled",
            "작업을 취소했습니다. 이미 적용된 변경 사항은 유지됩니다.",
        )
    }

    pub fn running(&self) -> Result<Vec<Job>> {
        Ok(self
            .0
            .prepare(
                "SELECT j.id,j.task,j.attempt,t.root,j.kind,j.payload,t.status='cancelling' FROM jobs j
             JOIN tasks t ON t.id=j.task AND t.attempt=j.attempt
             WHERE j.state IN ('running','unknown') ORDER BY j.rowid",
            )?
            .query_map([], |r| {
                Ok(Job {
                    id: r.get(0)?,
                    task: r.get(1)?,
                    attempt: r.get(2)?,
                    root: r.get(3)?,
                    kind: r.get(4)?,
                    request: r.get(5)?,
                    cancelling: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn ambiguous(&self, id: &str) -> Result<bool> {
        if self.0.execute(
            "UPDATE jobs SET state='unknown' WHERE id=? AND state='running'",
            [id],
        )? == 1
        {
            let a: Value = self.0.query_row(
                "SELECT t.data FROM tasks t JOIN jobs j ON j.task=t.id WHERE j.id=?",
                [id],
                |r| r.get(0),
            )?;
            if a["status"] == "cancelling" {
                return Ok(true);
            }
            let status = if a["status"] == "verifying" {
                "verifying"
            } else {
                "in_progress"
            };
            self.change(a, status, AMBIGUOUS)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn expire_jobs(&self) -> Result<bool> {
        let ids = self.rows(
            "SELECT json_quote(id) FROM jobs WHERE state='running' AND started<?",
            [now().saturating_sub(30 * 60 * 1000)],
        )?;
        for id in &ids {
            self.ambiguous(id.as_str().ok_or(INTERNAL)?)?;
        }
        Ok(!ids.is_empty())
    }

    pub fn complete(&self, job: &Job, result: Result<Value>) -> Result<()> {
        self.transaction(|s| {
            if s.0.execute(
                "UPDATE jobs SET state='done' WHERE id=? AND task=? AND attempt=? AND state IN ('running','unknown')",
                params![job.id,job.task,job.attempt],
            )?!=1 {
                return Ok(())
            }
            let mut a=s.get(&job.task)?;
            let (project,scope):(Value,Value)=s.0.query_row(
                "SELECT t.snapshot,l.scope FROM tasks t JOIN leads l ON l.task=t.id WHERE t.id=? AND t.attempt=?",
                params![job.task,job.attempt],|r|Ok((r.get(0)?,r.get(1)?)),
            )?;
            let outcome=result.and_then(|v| validate_result(job,v,&project,scope.clone()));
            // Keep the file list for edits that finished during cancellation, but never advance.
            if a["status"] == "cancelling" {
                if let Ok(Outcome::Edited(_, hashes)) = outcome {
                    record_files(&mut a, &hashes)?;
                }
                s.cancel_progress(&job.task, a)?;
                return Ok(());
            }
            match outcome {
                Err(_) => s.stop_job(job,a,"failed",FAILED),
                Ok(Outcome::Question(q))=>s.stop_job(job,a,"needs_input",&q),
                Ok(Outcome::Batch(tasks,new_scope))=>{
                    let round=a["round"].as_u64().unwrap_or(0);
                    if round>=3 {
                        return s.stop_job(job,a,"failed","리드의 재작업 한도에 도달했습니다.")
                    }
                    a["round"]=json!(round+1);
                    // Release before expanding the scope. The next worker rechecks all prior hashes.
                    s.0.execute(
                        "UPDATE leads SET scope=?,held=0 WHERE task=?",
                        params![new_scope,job.task],
                    )?;
                    for payload in tasks {
                        s.enqueue_job(&job.task,job.attempt,"worker",&payload)?;
                    }
                    s.change(a,"in_progress","리드가 워커별 수정 범위를 배정했습니다.")?;
                    Ok(())
                }
                Ok(Outcome::Edited(worker,hashes))=>{
                    let mut failures:Value=s.0.query_row(
                        "SELECT failures FROM leads WHERE task=?",[&job.task],|r|r.get(0),
                    )?;
                    update_failures(&mut failures,&hashes,&worker["checks"])?;
                    record_files(&mut a,&hashes)?;
                    a["terminalId"]=json!(job.name());
                    a["worker"]=worker;
                    s.0.execute(
                        "UPDATE jobs SET state='edited',completed=(
                            SELECT count(*) FROM jobs WHERE task=? AND attempt=? AND state='edited'
                        ) WHERE id=?",
                        params![job.task,job.attempt,job.id],
                    )?;
                    s.0.execute(
                        "UPDATE leads SET hashes=json_patch(hashes,?),failures=? WHERE task=?",
                        params![hashes,failures,job.task],
                    )?;
                    s.advance(job,a)
                }
                Ok(Outcome::Review(summary,checks))=>{
                    let outstanding=s.0.prepare("SELECT 1 FROM leads WHERE task=? AND failures!='{}'")?
                        .exists([&job.task])?;
                    if outstanding {
                        return s.stop_job(job,a,"failed","실패한 워커 검사를 재작업으로 통과해야 합니다.")
                    }
                    if s.verify_scope(job,&scope).is_err() {
                        return s.stop_job(job,a,"failed","검토 중 파일이 변경되었습니다.")
                    }
                    a["checks"]=checks;
                    s.finish(job,a,"review_required",&summary)
                }
            }
        })
    }

    fn stop_job(&self, job: &Job, a: Value, status: &str, message: &str) -> Result<()> {
        self.0.execute(
            "UPDATE jobs SET state=? WHERE id=?",
            params![status, job.id],
        )?;
        self.0.execute(
            "UPDATE jobs SET state='skipped' WHERE task=? AND state='waiting'",
            [&job.task],
        )?;
        self.0.execute(
            "UPDATE leads SET stop=?,reason=? WHERE task=? AND (stop IS NULL OR ?='failed')",
            params![status, message, job.task, status],
        )?;
        self.advance(job, a)
    }

    fn advance(&self, job: &Job, a: Value) -> Result<()> {
        let stop: Option<(String, String)> = self
            .0
            .query_row(
                "SELECT stop,reason FROM leads WHERE task=? AND stop IS NOT NULL",
                [&job.task],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if self
            .0
            .prepare(
                "SELECT 1 FROM jobs WHERE task=? AND state IN ('running','unknown','waiting')",
            )?
            .exists([&job.task])?
        {
            let message = if stop.is_some() {
                "실행 중인 다른 워커가 끝나기를 기다립니다."
            } else {
                "워커의 수정 결과를 저장했습니다."
            };
            self.change(a, "in_progress", message)?;
        } else if let Some((status, message)) = stop {
            self.finish(job, a, &status, &message)?;
        } else {
            self.enqueue_job(&job.task, job.attempt, "review", &json!({}))?;
            self.change(
                a,
                "verifying",
                "수정 결과를 리드 검토 대기열에 등록했습니다.",
            )?;
        }
        Ok(())
    }

    fn finish(&self, job: &Job, a: Value, status: &str, message: &str) -> Result<()> {
        self.0.execute(
            "UPDATE leads SET admitted=0,held=0 WHERE task=?",
            [&job.task],
        )?;
        self.0.execute(
            "INSERT INTO deliveries(task,attempt,status) VALUES(?,?,?)",
            params![job.task, job.attempt, status],
        )?;
        self.change(a, status, message)?;
        Ok(())
    }
}

enum Outcome {
    Question(String),
    Batch(Vec<Value>, Value),
    Edited(Value, Value),
    Review(String, Value),
}

fn record_files(a: &mut Value, hashes: &Value) -> Result<()> {
    let files = a["files"].as_array_mut().ok_or(INTERNAL)?;
    for path in hashes.as_object().ok_or(INTERNAL)?.keys() {
        if !files.contains(&json!(path)) {
            files.push(json!(path));
        }
    }
    Ok(())
}

fn validate_result(job: &Job, mut v: Value, project: &Value, mut scope: Value) -> Result<Outcome> {
    if let Some(q) = v.get("question") {
        fields(&v, "question")?;
        return Ok(Outcome::Question(string(q, 4000)?.to_owned()));
    }
    if job.kind == "worker" {
        fields(&v, "status files agent model reason summary checks")?;
        let files = v["files"].take();
        let assigned = job.request["files"].as_array().ok_or(INVALID)?;
        if v["status"] != "edited"
            || !allowed_worker(project, &v)
            || files
                .as_array()
                .is_none_or(|f| f.is_empty() || f.iter().any(|path| !assigned.contains(path)))
        {
            return Err(INVALID);
        }
        let obj = v.as_object_mut().ok_or(INVALID)?;
        obj.shift_remove("files");
        obj.shift_remove("status");
        report(
            &json!({"eventId":"worker","status":"in_progress","message":"수정 완료","files":files,"worker":v}),
            &job.root,
        )?;
        let mut hashes = json!({});
        for path in names(&files) {
            hashes[path] = json!(file_hash(&job.root, path)?);
        }
        return Ok(Outcome::Edited(v, hashes));
    }
    if let Some(tasks) = v.get("tasks") {
        fields(&v, "tasks")?;
        let tasks = tasks
            .as_array()
            .filter(|t| (1..=8).contains(&t.len()))
            .ok_or(INVALID)?;
        let all = scope.as_array_mut().ok_or(INVALID)?;
        let mut seen = BTreeSet::new();
        for task in tasks {
            fields(task, "instruction files")?;
            string(&task["instruction"], 4000)?;
            let files = &task["files"];
            paths(files, &job.root, true)?;
            for path in files
                .as_array()
                .filter(|a| (1..=16).contains(&a.len()))
                .ok_or(INVALID)?
            {
                let name = path.as_str().ok_or(INVALID)?;
                if !seen.insert(name.to_ascii_lowercase()) {
                    return Err(INVALID);
                }
                if !all.contains(path) {
                    if all
                        .iter()
                        .any(|p| p.as_str().is_some_and(|p| p.eq_ignore_ascii_case(name)))
                    {
                        return Err(INVALID);
                    }
                    all.push(path.clone());
                }
            }
        }
        paths(&scope, &job.root, true)?;
        return Ok(Outcome::Batch(tasks.clone(), scope));
    }
    fields(&v, "summary checks")?;
    checks(&v["checks"])?;
    if job.kind != "review"
        || v["checks"].as_array().is_none_or(|a| {
            a.is_empty() || a.iter().any(|c| c["status"] != "passed" || !evidence(c))
        })
    {
        return Err(INVALID);
    }
    Ok(Outcome::Review(
        string(&v["summary"], 4000)?.to_owned(),
        v["checks"].take(),
    ))
}

fn names(scope: &Value) -> impl Iterator<Item = &str> {
    scope
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn exclusive(scope: &Value) -> bool {
    names(scope).any(|path| {
        path.to_ascii_lowercase()
            .split(['/', '.', '-', '_'])
            .any(|part| {
                matches!(
                    part,
                    "app"
                        | "main"
                        | "index"
                        | "global"
                        | "globals"
                        | "shared"
                        | "common"
                        | "styles"
                        | "theme"
                        | "layout"
                        | "unknown"
                )
            })
    })
}

fn file_hash(root: &str, path: &str) -> Result<String> {
    let path = Path::new(root).join(path);
    if path.canonicalize()? != path {
        return Err(INVALID);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    if file.take(1048577).read_to_end(&mut bytes)? > 1048576 {
        return Err(INVALID);
    }
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

// A sibling passing the same check cannot clear another file's failed result.
fn update_failures(failures: &mut Value, hashes: &Value, checks: &Value) -> Result<()> {
    let failures = failures.as_object_mut().ok_or(INTERNAL)?;
    let checks = checks.as_array().ok_or(INTERNAL)?;
    for path in hashes.as_object().ok_or(INTERNAL)?.keys() {
        let mut names = failures.shift_remove(path).unwrap_or_else(|| json!([]));
        let pending = names.as_array_mut().ok_or(INTERNAL)?;
        for status in ["passed", "failed"] {
            for c in checks.iter().filter(|c| c["status"] == status) {
                let name = c["name"]
                    .as_str()
                    .ok_or(INTERNAL)?
                    .split(" | ")
                    .next()
                    .ok_or(INTERNAL)?
                    .trim();
                pending.retain(|n| n != name);
                if status == "failed" {
                    pending.push(json!(name));
                }
            }
        }
        if !pending.is_empty() {
            failures.insert(path.clone(), names);
        }
    }
    Ok(())
}
