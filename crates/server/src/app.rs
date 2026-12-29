use crate::{
    Config, Error, INTERNAL, Result, dispatch, random,
    store::{Claim, Store},
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    fs::OpenOptions,
    io::Write,
    net::SocketAddr,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, OnceCell, watch};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

const NOT_FOUND: Error = Error(404, "경로를 찾을 수 없습니다.");
const FORMAT: &str = "요청 형식을 확인하세요.";
const SEND_FAILED: &str = "전달 명령에 실패했습니다. 기존 대화에서 접수 여부를 확인하세요.";
const RESUME_FAILED: &str =
    "Codex 대화 자동 재개에 실패했습니다. 기존 대화에서 접수 여부를 확인하세요.";
const CLAIM_TIMEOUT: &str =
    "전달 후 90초 동안 작업 시작 회신이 없습니다. 기존 대화에서 접수 여부를 확인하세요.";
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"message":self.1})),
        )
            .into_response()
    }
}

fn hex<const N: usize>() -> Result<String> {
    Ok(random::<N>()?.iter().map(|b| format!("{b:02x}")).collect())
}
fn show_code(code: &str) -> std::io::Result<()> {
    writeln!(
        OpenOptions::new().write(true).open("/dev/tty")?,
        "\n[로컬 API] 프로젝트 승인 코드 (5분, 1회용) {code}"
    )
}

#[derive(Default)]
struct Approval(Option<(String, Instant)>);
impl Approval {
    fn check(&mut self, body: &mut Value, display: fn(&str) -> std::io::Result<()>) -> Result<()> {
        let supplied = body
            .as_object_mut()
            .and_then(|v| v.shift_remove("approvalCode"));
        if let Some((code, expires)) = &self.0
            && *expires > Instant::now()
        {
            if supplied.as_ref().and_then(Value::as_str) == Some(code.as_str()) {
                self.0 = None;
                return Ok(());
            }
        } else {
            let code = hex::<16>()?;
            display(&code).map_err(|_| {
                Error(
                    503,
                    "승인 코드를 표시할 수 없습니다. 로컬 터미널에서 API를 실행해 주세요.",
                )
            })?;
            self.0 = Some((code, Instant::now() + Duration::from_secs(300)));
        }
        Err(Error(
            403,
            "프로젝트 승인 코드가 필요합니다. 로컬 API 터미널의 최신 코드를 복사해 5분 안에 다시 제출하세요.",
        ))
    }
}

pub struct App {
    config: Config,
    db: Mutex<Store>,
    csrf: String,
    approval: Mutex<Approval>,
    health: Mutex<Weak<OnceCell<(bool, bool)>>>,
    catalog: tokio::sync::Mutex<Option<(Instant, Value)>>,
    sampler: Arc<Mutex<crate::resource::Sampler>>,
    launches: AtomicU64,
    sampled: AtomicU64,
    updates: watch::Sender<()>,
    wake: Notify,
    cancel: Notify,
}
impl App {
    pub fn new(config: Config) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            db: Mutex::new(Store::open(&config.home, config.ports)?),
            config,
            csrf: hex::<32>()?,
            approval: Mutex::default(),
            health: Mutex::default(),
            catalog: Default::default(),
            sampler: Default::default(),
            launches: AtomicU64::new(1),
            sampled: AtomicU64::new(0),
            updates: watch::channel(()).0,
            wake: Notify::new(),
            cancel: Notify::new(),
        }))
    }
    pub fn router(self: &Arc<Self>, web: bool) -> Router {
        Router::new()
            .fallback(handle)
            .with_state((self.clone(), web))
    }
    fn store(&self) -> Result<MutexGuard<'_, Store>> {
        self.db.lock().map_err(|_| INTERNAL)
    }
    fn mark_uncertain(&self, id: &str, attempt: i64, reason: &str) -> Result<()> {
        if self.store()?.uncertain(id, attempt, reason)? {
            self.updates.send_replace(());
        }
        Ok(())
    }
    fn watch_claim(self: &Arc<Self>, id: String, attempt: i64) -> tokio::task::JoinHandle<()> {
        let app = Arc::downgrade(self);
        // 전달 명령 실행 시간도 접수 대기 시간에 포함한다.
        let timeout = tokio::time::sleep(Duration::from_secs(90));
        tokio::spawn(async move {
            timeout.await;
            if let Some(app) = app.upgrade()
                && app.mark_uncertain(&id, attempt, CLAIM_TIMEOUT).is_err()
            {
                eprintln!("작업 시작 회신 대기 시간 초과를 기록하지 못했습니다.");
            }
        })
    }
    async fn drain_once(
        self: &Arc<Self>,
        send: impl AsyncFn(&Config, &crate::store::Work) -> Result<dispatch::Delivery>,
    ) -> Result<()> {
        loop {
            let notice = self.store()?.claim_notice()?;
            if let Some(work) = notice {
                let result = send(&self.config, &work).await;
                self.store()?
                    .sent_notice(work.notice.ok_or(INTERNAL)?, result)?;
                self.updates.send_replace(());
                continue;
            }
            let claim = self.store()?.claim()?;
            match claim {
                Claim::Empty => return Ok(()),
                Claim::Skipped => self.updates.send_replace(()),
                Claim::Send(work) => {
                    let id = work.annotation["id"].as_str().ok_or(INTERNAL)?;
                    let timer = self.watch_claim(id.to_owned(), work.attempt);
                    self.updates.send_replace(());
                    let reason = match send(&self.config, &work).await {
                        Ok(dispatch::Delivery::Delegate) => {
                            timer.abort();
                            let auth = format!("Bearer {}", work.token);
                            if self
                                .store()?
                                .transaction(|s| s.delegate(id, &auth, &json!({})))
                                .is_ok()
                            {
                                self.updates.send_replace(());
                                continue;
                            }
                            "위임을 확인할 수 없습니다. 연결된 대화에서 접수 여부를 확인하세요."
                        }
                        Ok(dispatch::Delivery::Queued) => continue,
                        Ok(dispatch::Delivery::ResumeFailed) => RESUME_FAILED,
                        Ok(dispatch::Delivery::Busy) if work.annotation["workflowVersion"] == 3 => {
                            timer.abort();
                            self.store()?.busy(id, work.attempt)?;
                            self.updates.send_replace(());
                            continue;
                        }
                        Ok(dispatch::Delivery::Busy) => {
                            "기존 대화가 작업 중이라 전달하지 않았습니다. 대화가 끝난 뒤 미접수를 확인하고 재시도하세요."
                        }
                        Err(_) => SEND_FAILED,
                    };
                    timer.abort();
                    self.mark_uncertain(id, work.attempt, reason)?;
                }
            }
        }
    }
    pub async fn drain(self: &Arc<Self>) -> std::io::Result<()> {
        tokio::select! {
            _=self.deliveries()=>(),
            _=self.sample_resources()=>(),
            _=self.schedule()=>(),
            _=self.recover()=>(),
        }
        Ok(())
    }
    async fn deliveries(self: &Arc<Self>) {
        loop {
            if self.drain_once(dispatch::send).await.is_err() {
                eprintln!("전달 대기열 처리에 실패했습니다.")
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), self.wake.notified()).await;
        }
    }
    fn resources(&self) -> Value {
        let mut value = self
            .sampler
            .try_lock()
            .map(|sampler| sampler.status())
            .unwrap_or_else(|_| {
                json!({"ready":false,"reason":"시스템 자원 측정 중","pressure":"unknown",
                "cpuPercent":null,"availableMb":null,"swapMb":null,"swapDeltaMb":null})
            });
        if self.sampled.load(Ordering::Acquire) != self.launches.load(Ordering::Acquire) {
            value["ready"] = json!(false);
            value["reason"] = json!("새 자원 측정값 대기");
        }
        value
    }
    async fn sample_resources(&self) {
        loop {
            let sampler = self.sampler.clone();
            // A sample already in flight at launch completion cannot admit another job.
            let generation = self.launches.load(Ordering::Acquire);
            if let Ok(true) = tokio::task::spawn_blocking(move || {
                let Ok(mut sampler) = sampler.lock() else {
                    return false;
                };
                sampler.sample();
                true
            })
            .await
            {
                self.sampled.store(generation, Ordering::Release);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    async fn schedule(&self) {
        loop {
            if self.schedule_once().await.is_err() {
                eprintln!("작업 대기열 처리에 실패했습니다.");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    async fn recover(&self) {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            let cancelling = tokio::select! {
                _ = interval.tick() => false,
                _ = self.cancel.notified() => true,
            };
            let Ok(jobs) = self.store().and_then(|s| s.running()) else {
                continue;
            };
            for job in jobs
                .iter()
                .filter(|job| job.cancelling && job.kind == "worker")
            {
                if dispatch::jobs::mark_cancel(&self.config, job).is_err() {
                    eprintln!("워커에 취소 요청을 기록하지 못했습니다.");
                }
            }
            for job in jobs.into_iter().filter(|job| !cancelling || job.cancelling) {
                if dispatch::jobs::stopped(&self.config, &job)
                    .await
                    .unwrap_or(false)
                {
                    // A worker may publish between the previous poll and its exit.
                    if self.finish_exited(&job).is_ok() {
                        self.updates.send_replace(());
                        self.wake.notify_one();
                    }
                }
            }
        }
    }
    fn finish_exited(&self, job: &crate::store::Job) -> Result<()> {
        let result = dispatch::read_result(&self.config, job)
            .ok()
            .flatten()
            .unwrap_or(Err(INTERNAL));
        self.store()?.complete(job, result)
    }
    async fn schedule_once(&self) -> Result<()> {
        let running = self.store()?.running()?;
        for job in running {
            match dispatch::read_result(&self.config, &job) {
                Ok(None) => continue,
                Ok(Some(result)) => self.store()?.complete(&job, result)?,
                Err(_) => {
                    if !self.store()?.transaction(|s| s.ambiguous(&job.id))? {
                        continue;
                    }
                }
            }
            self.updates.send_replace(());
            self.wake.notify_one();
        }
        if self.store()?.transaction(Store::expire_jobs)? {
            self.updates.send_replace(());
        }
        let resource = self.resources();
        if resource["ready"] == true {
            let job = self.store()?.reserve(&resource)?;
            if let Some(job) = job {
                self.updates.send_replace(());
                let outcome = dispatch::launch_job(&self.config, &job).await;
                self.launches.fetch_add(1, Ordering::AcqRel);
                match outcome {
                    Ok(true) => return Ok(()),
                    Ok(false) => {
                        self.store()?.transaction(|s| s.ambiguous(&job.id))?;
                    }
                    Err(e) => self.store()?.complete(&job, Err(e))?,
                }
                self.updates.send_replace(());
                self.wake.notify_one();
            }
        }
        Ok(())
    }
    async fn health(&self) -> Result<Response> {
        let probe = {
            let mut weak = self.health.lock().map_err(|_| INTERNAL)?;
            weak.upgrade().unwrap_or_else(|| {
                let cell = Arc::new(OnceCell::new());
                *weak = Arc::downgrade(&cell);
                cell
            })
        };
        let (codex, herdr) = probe.get_or_init(dispatch::health).await;
        Ok(Json(json!({"codex":codex,"herdr":herdr,"csrf":self.csrf})).into_response())
    }
    async fn agents(&self) -> Value {
        let mut cache = self.catalog.lock().await;
        if let Some((at, data)) = &*cache
            && at.elapsed() < Duration::from_secs(10)
        {
            return data.clone();
        }
        let data = dispatch::catalog(&self.config.cli.with_file_name("ai-catalog"))
            .await
            .unwrap_or_else(|_| json!({"agents":[]}));
        *cache = Some((Instant::now(), data.clone()));
        data
    }
    fn events(&self) -> Response {
        let events = stream::unfold(
            (self.updates.subscribe(), true),
            |(mut rx, first)| async move {
                let text = if first {
                    "retry: 2000\ndata: {}\n\n"
                } else {
                    match tokio::time::timeout(Duration::from_secs(15), rx.changed()).await {
                        Ok(Ok(())) => "data: {}\n\n",
                        Ok(Err(_)) => return None,
                        Err(_) => ": ping\n\n",
                    }
                };
                Some((Ok::<_, Infallible>(text), (rx, false)))
            },
        );
        (
            [
                (header::CONTENT_TYPE.as_str(), "text/event-stream"),
                ("x-accel-buffering", "no"),
            ],
            Body::from_stream(events),
        )
            .into_response()
    }
    fn authorize(&self, peer: SocketAddr, web: bool, req: &Request) -> Result<()> {
        let headers = req.headers();
        let host = single(headers, "host");
        let ports = self.config.ports;
        let local = host == format!("127.0.0.1:{}", ports.api)
            || host == format!("localhost:{}", ports.api);
        let ui = host == format!("localhost:{}", ports.web);
        let allowed = if web {
            ui || host == format!("127.0.0.1:{}", ports.web)
        } else {
            ui || local
        };
        if !peer.ip().is_loopback() || !allowed {
            return Err(Error(403, "로컬에서만 접근할 수 있습니다."));
        }
        if req.uri().path().starts_with("/internal/") {
            if web || !local || headers.contains_key("origin") {
                return Err(Error(403, "로컬 작업 회신만 허용합니다."));
            }
            return Ok(());
        }
        let mutation = !matches!(*req.method(), Method::GET | Method::HEAD);
        if (mutation || headers.contains_key("origin"))
            && single(headers, "origin") != format!("http://localhost:{}", ports.web)
        {
            return Err(Error(403, "요청 출처를 확인하세요."));
        }
        if mutation && single(headers, "x-csrf-token") != self.csrf {
            return Err(Error(403, "새로고침 후 다시 시도하세요."));
        }
        Ok(())
    }
    async fn route(&self, web: bool, peer: SocketAddr, req: Request) -> Result<Response> {
        self.authorize(peer, web, &req)?;
        let (parts, body) = req.into_parts();
        let path = parts.uri.path().strip_prefix('/').ok_or(NOT_FOUND)?;
        let segments: Vec<_> = path.split('/').collect();
        let auth = single(&parts.headers, "authorization");
        if matches!(parts.method, Method::GET | Method::HEAD) {
            let value = match segments.as_slice() {
                ["api", "health"] => return self.health().await,
                ["api", "events"] if parts.method == Method::GET => return Ok(self.events()),
                ["api", "projects"] => self.store()?.projects()?,
                ["api", "agents"] => self.agents().await,
                ["api", "scheduler"] => self.store()?.scheduler(&self.resources())?,
                ["api", "projects", id, "annotations"] => self.store()?.list(id)?,
                ["api", "annotations", id] => self.store()?.get(id)?,
                ["internal", "tasks", id] if !web => self.store()?.authenticate(id, auth)?,
                ["api" | "internal", ..] => return Err(NOT_FOUND),
                _ if web => return asset(&self.config.root, path),
                _ => return Err(NOT_FOUND),
            };
            return Ok(Json(value).into_response());
        }
        let mut input = parse_body(&parts.headers, body).await?;
        let route = (parts.method.as_str(), segments.as_slice());
        if let ("POST", ["api", "projects", id, "preview"]) = route {
            if !web || !input.is_null() {
                return Err(crate::INVALID);
            }
            let projects = self.store()?.projects()?;
            let preview = crate::preview::launch(&self.config, &projects, Some(id)).await?;
            tokio::spawn(async move {
                if let Err(error) = preview.await {
                    eprintln!("{}", error.1);
                }
            });
            return Ok(Json(json!({"opened":true})).into_response());
        }
        if matches!(
            route,
            ("POST", ["api", "projects"]) | ("PATCH", ["api", "projects", _])
        ) {
            self.approval
                .lock()
                .map_err(|_| INTERNAL)?
                .check(&mut input, show_code)?;
        }
        let value = self.store()?.transaction(|db| match route {
            ("PATCH", ["api", "scheduler"]) => {
                db.limits(&input)?;
                db.scheduler(&self.resources())
            }
            ("POST", ["api", "projects"]) => db.configure(&input, None),
            ("PATCH", ["api", "projects", id]) => db.configure(&input, Some(id)),
            ("POST", ["api", "projects", id, "annotations"]) => db.enqueue(id, &input),
            ("PATCH", ["api", "annotations", id]) => db.retarget(id, &input),
            ("POST", ["api", "annotations", id, "cancel-delivery"]) => db.cancel(id, &input),
            ("POST", ["api", "annotations", id, "cancel-task"]) => db.cancel_task(id, &input),
            (
                "POST",
                [
                    "api",
                    "annotations",
                    id,
                    action @ ("retry" | "reopen" | "resolve"),
                ],
            ) => db.action(id, action),
            ("POST", ["internal", "tasks", id, "events"]) if !web => db.event(id, auth, &input),
            ("POST", ["internal", "tasks", id, "delegate"]) if !web => {
                db.delegate(id, auth, &input)
            }
            _ => Err(NOT_FOUND),
        })?;
        if value["status"] == "cancelling" {
            self.cancel.notify_one();
        }
        self.updates.send_replace(());
        self.wake.notify_one();
        Ok(Json(value).into_response())
    }
}
fn single<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    let mut all = headers.get_all(name).iter();
    let value = all.next().and_then(|s| s.to_str().ok()).unwrap_or("");
    if all.next().is_some() { "" } else { value }
}
async fn parse_body(headers: &HeaderMap, body: Body) -> Result<Value> {
    let bytes = to_bytes(body, 65536)
        .await
        .map_err(|_| Error(413, FORMAT))?;
    if bytes.is_empty() && !headers.contains_key(header::CONTENT_TYPE) {
        return Ok(Value::Null);
    }
    let mime = single(headers, "content-type")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !mime.eq_ignore_ascii_case("application/json") {
        return Err(Error(415, FORMAT));
    }
    serde_json::from_slice(&bytes).map_err(|_| Error(400, FORMAT))
}
async fn handle(
    State((app, web)): State<(Arc<App>, bool)>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let mut response = app
        .route(web, peer, req)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn asset(root: &Path, path: &str) -> Result<Response> {
    if path.starts_with('/')
        || path.contains(['\\', '%'])
        || path.split('/').any(|part| part.starts_with('.'))
    {
        return Err(NOT_FOUND);
    }
    let public = root.join("public");
    let mut file = public.join(path);
    if file.extension().is_none() && !file.is_file() {
        file = public.join("index.html")
    }
    if file.canonicalize().map_err(|_| NOT_FOUND)? != file {
        return Err(NOT_FOUND);
    }
    let mime = match file.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    let mut handle = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .map_err(|_| NOT_FOUND)?;
    let meta = handle.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(NOT_FOUND);
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut handle, &mut bytes)?;
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}
