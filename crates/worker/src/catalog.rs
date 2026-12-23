use anyhow::{Context, Result, anyhow, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env,
    fs::Metadata,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{LazyLock, mpsc},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

const SOCKET_TIMEOUT: Duration = Duration::from_secs(4);
const CMD_TIMEOUT: Duration = Duration::from_secs(10);
const CMD_OUTPUT_LIMIT: u64 = 512 * 1024;
const MAX_MODELS: usize = 256;
const MAX_EFFORTS: usize = 6;
const MAX_PAGES: usize = 5;
const MAX_RESET_AT: i64 = 253_402_300_799;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub agents: Vec<AgentCatalog>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCatalog {
    pub agent: String,
    pub available: bool,
    pub models: Vec<ModelInfo>,
    pub remaining: Option<u8>,
    pub reset_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
}

impl AgentCatalog {
    pub fn unavailable(agent: &str) -> Self {
        Self {
            agent: agent.to_owned(),
            available: false,
            models: Vec::new(),
            remaining: None,
            reset_at: None,
        }
    }
}

#[allow(dead_code)]
pub fn collect() -> Catalog {
    let codex_socket = default_codex_socket();
    let agy_bin = find_agy_binary();
    collect_with_sources(true, true, codex_socket.as_deref(), agy_bin.as_deref())
}

pub(crate) fn collect_with_sources(
    want_codex: bool,
    want_gemini: bool,
    codex_socket: Option<&Path>,
    agy_bin: Option<&Path>,
) -> Catalog {
    let (codex, gemini) = thread::scope(|scope| {
        let codex_handle = want_codex.then(|| {
            scope.spawn(|| {
                codex_socket.map_or_else(
                    || AgentCatalog::unavailable("codex"),
                    |path| collect_codex_from_socket(path, SOCKET_TIMEOUT),
                )
            })
        });
        let gemini_handle = want_gemini.then(|| {
            scope.spawn(|| {
                agy_bin.map_or_else(
                    || AgentCatalog::unavailable("gemini"),
                    |bin| collect_gemini_from_bin(bin, CMD_TIMEOUT),
                )
            })
        });
        let codex = codex_handle.map(|h| {
            h.join()
                .unwrap_or_else(|_| AgentCatalog::unavailable("codex"))
        });
        let gemini = gemini_handle.map(|h| {
            h.join()
                .unwrap_or_else(|_| AgentCatalog::unavailable("gemini"))
        });
        (codex, gemini)
    });
    let mut agents = Vec::with_capacity(2);
    if let Some(c) = codex {
        agents.push(c);
    }
    if let Some(g) = gemini {
        agents.push(g);
    }
    Catalog { agents }
}

fn private(info: &Metadata) -> bool {
    info.uid() == rustix::process::getuid().as_raw() && info.mode() & 0o077 == 0
}

// Mirrors crates/server/src/validation.rs `sensitive` and `model` filters exactly so one
// unexpected upstream entry never invalidates the whole catalog.
fn is_sensitive(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)<[/!a-z][^>]*>|[a-z0-9_-]{43}|data:image|bearer\s+|(?:cookie|authorization|password|secret|token|api[_-]?key)\s*[:=]|(?:sk-|ghp_)[a-z0-9_-]{16,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.",
        )
        .unwrap()
    });
    s.chars().any(char::is_control) || RE.is_match(s)
}

pub(crate) fn is_valid_model_id(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]*(?:[/:][a-zA-Z0-9][a-zA-Z0-9._-]*)*$").unwrap()
    });
    !s.is_empty()
        && s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}') == s
        && s.encode_utf16().count() <= 128
        && !is_sensitive(s)
        && RE.is_match(s)
}

fn sanitize_model_id(raw: &str) -> Option<String> {
    let s = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    is_valid_model_id(s).then(|| s.to_owned())
}

pub(crate) fn is_valid_effort(s: &str) -> bool {
    matches!(s, "none" | "minimal" | "low" | "medium" | "high" | "xhigh")
}

fn sanitize_display(raw: &str) -> Option<String> {
    let s = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if s.is_empty() || s.encode_utf16().count() > 256 || is_sensitive(s) {
        return None;
    }
    Some(s.to_owned())
}

fn percent_from_fraction(value: f64) -> Option<u8> {
    value
        .is_finite()
        .then(|| (value.clamp(0.0, 1.0) * 100.0).round() as u8)
}

fn percent_from_used(value: f64) -> Option<u8> {
    value
        .is_finite()
        .then(|| (100.0 - value).clamp(0.0, 100.0).round() as u8)
}

#[derive(Debug, Clone, Copy)]
struct UsageWindow {
    remaining: u8,
    reset_at: Option<i64>,
}

fn combine_windows(windows: &[UsageWindow]) -> (Option<u8>, Option<i64>) {
    let mut best: Option<UsageWindow> = None;
    for &window in windows {
        best = match best {
            None => Some(window),
            Some(cur) if window.remaining < cur.remaining => Some(window),
            Some(cur) if window.remaining == cur.remaining => {
                let reset_at = match (cur.reset_at, window.reset_at) {
                    (Some(a), Some(b)) => {
                        if window.remaining == 0 {
                            Some(a.max(b))
                        } else {
                            Some(a.min(b))
                        }
                    }
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                Some(UsageWindow {
                    remaining: cur.remaining,
                    reset_at,
                })
            }
            Some(cur) => Some(cur),
        };
    }
    match best {
        Some(w) => (Some(w.remaining), w.reset_at),
        None => (None, None),
    }
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn parse_rfc3339(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 || s.len() > 64 || !s.is_ascii() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }
    let offset_secs: i64 = if matches!(rest, "Z" | "z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign: i64 = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let oh: i64 = rest[1..3].parse().ok()?;
        let om: i64 = rest[4..6].parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59)))?
        .checked_sub(offset_secs)?;
    (secs > 0 && secs <= MAX_RESET_AT).then_some(secs)
}

fn parse_unix_seconds(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return (n > 0 && n <= MAX_RESET_AT).then_some(n);
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n)
            .ok()
            .filter(|&s| s > 0 && s <= MAX_RESET_AT);
    }
    None
}

struct LocalStream {
    socket: UnixStream,
    deadline: Instant,
}

impl LocalStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(buf)
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

type Socket = WebSocket<LocalStream>;

enum RpcReply {
    Result(Value),
    Error,
}

fn connect_codex(socket_path: &Path, timeout: Duration) -> Result<Socket> {
    let path = socket_path.canonicalize()?;
    let info = path.metadata()?;
    let parent = path.parent().context("socket parent")?.metadata()?;
    ensure!(
        info.file_type().is_socket() && private(&info) && private(&parent),
        "unsafe codex socket"
    );
    let stream = LocalStream {
        socket: UnixStream::connect(path)?,
        deadline: Instant::now() + timeout,
    };
    let (ws, _) = tungstenite::client("ws://localhost:0/", stream)
        .map_err(|_| anyhow!("codex daemon connection failed"))?;
    Ok(ws)
}

fn ws_send(ws: &mut Socket, data: Value) -> Result<()> {
    ws.send(Message::text(data.to_string()))?;
    Ok(())
}

fn ws_receive(ws: &mut Socket) -> Result<Value> {
    loop {
        ws.get_ref().remaining()?;
        let data: Value = match ws.read()? {
            Message::Text(text) => serde_json::from_str(&text)?,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => bail!("codex daemon closed"),
        };
        ensure!(data.is_object(), "invalid daemon message");
        if !data["id"].is_null() && !data["method"].is_null() {
            let _ = ws_send(
                ws,
                json!({"id": data["id"], "error": {"code": -32601, "message": "워커 권한 요청 거부"}}),
            );
            bail!("server prompt rejected");
        }
        return Ok(data);
    }
}

fn ws_request(ws: &mut Socket, id: u32, method: &str, params: Value) -> Result<RpcReply> {
    ws_send(ws, json!({ "id": id, "method": method, "params": params }))?;
    loop {
        let mut reply = ws_receive(ws)?;
        if !reply["id"].is_null() {
            ensure!(reply["id"] == id, "mismatched daemon reply id");
            if !reply["error"].is_null() {
                return Ok(RpcReply::Error);
            }
            return Ok(RpcReply::Result(reply["result"].take()));
        }
    }
}

fn extract_efforts(item: &Value) -> Vec<String> {
    let Some(list) = item
        .get("supportedReasoningEfforts")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in list {
        let raw = entry
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .or_else(|| entry.as_str());
        if let Some(effort) = raw.map(str::trim).filter(|s| is_valid_effort(s))
            && seen.insert(effort.to_owned())
        {
            out.push(effort.to_owned());
            if out.len() >= MAX_EFFORTS {
                break;
            }
        }
    }
    out
}

fn parse_codex_models_page(
    result: &Value,
    seen: &mut HashSet<String>,
    out: &mut Vec<ModelInfo>,
) -> Option<String> {
    if let Some(items) = result.get("data").and_then(Value::as_array) {
        for item in items {
            if out.len() >= MAX_MODELS {
                break;
            }
            if item.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let raw_id = item
                .get("id")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str);
            let Some(id) = raw_id.and_then(sanitize_model_id) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let name = item
                .get("displayName")
                .and_then(Value::as_str)
                .and_then(sanitize_display)
                .unwrap_or_else(|| id.clone());
            let efforts = extract_efforts(item);
            out.push(ModelInfo { id, name, efforts });
        }
    }
    result
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        .map(str::to_owned)
}

fn parse_codex_window(window: &Value) -> Option<UsageWindow> {
    let remaining = window
        .get("usedPercent")
        .and_then(Value::as_f64)
        .and_then(percent_from_used)?;
    let reset_at = window.get("resetsAt").and_then(parse_unix_seconds);
    Some(UsageWindow {
        remaining,
        reset_at,
    })
}

fn parse_codex_rate_limits(result: &Value) -> (Option<u8>, Option<i64>) {
    let Some(container) = result
        .get("rateLimits")
        .filter(|v| v.is_object())
        .or_else(|| {
            result
                .get("rateLimitsByLimitId")
                .and_then(|m| m.get("codex"))
                .filter(|v| v.is_object())
        })
    else {
        return (None, None);
    };
    let mut windows = Vec::with_capacity(2);
    for key in ["primary", "secondary"] {
        if let Some(w) = container.get(key).and_then(parse_codex_window) {
            windows.push(w);
        }
    }
    combine_windows(&windows)
}

pub(crate) fn default_codex_socket() -> Option<PathBuf> {
    let home = env::home_dir()?;
    home.is_absolute()
        .then(|| home.join(".codex/app-server-control/app-server-control.sock"))
}

fn collect_codex_from_socket(socket_path: &Path, timeout: Duration) -> AgentCatalog {
    let Ok(mut ws) = connect_codex(socket_path, timeout) else {
        return AgentCatalog::unavailable("codex");
    };
    let init = ws_request(
        &mut ws,
        1,
        "initialize",
        json!({
            "clientInfo": {"name": "ainteractive", "version": "1"},
            "capabilities": {"experimentalApi": true}
        }),
    );
    if !matches!(init, Ok(RpcReply::Result(_))) {
        let _ = ws.close(None);
        return AgentCatalog::unavailable("codex");
    }
    if ws_send(&mut ws, json!({"method": "initialized"})).is_err() {
        let _ = ws.close(None);
        return AgentCatalog::unavailable("codex");
    }

    let mut next_id: u32 = 2;
    let mut models = Vec::new();
    let mut seen_models = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = HashSet::new();
    let mut transport_error = false;

    for _ in 0..MAX_PAGES {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let id = next_id;
        next_id += 1;
        match ws_request(&mut ws, id, "model/list", params) {
            Ok(RpcReply::Result(res)) => {
                let next = parse_codex_models_page(&res, &mut seen_models, &mut models);
                match next {
                    Some(c) if models.len() < MAX_MODELS && seen_cursors.insert(c.clone()) => {
                        cursor = Some(c);
                    }
                    _ => break,
                }
            }
            Ok(RpcReply::Error) => break,
            Err(_) => {
                transport_error = true;
                break;
            }
        }
    }

    if transport_error {
        let _ = ws.close(None);
        return AgentCatalog::unavailable("codex");
    }

    let (remaining, reset_at) =
        match ws_request(&mut ws, next_id, "account/rateLimits/read", json!({})) {
            Ok(RpcReply::Result(res)) => parse_codex_rate_limits(&res),
            Ok(RpcReply::Error) => (None, None),
            Err(_) => {
                let _ = ws.close(None);
                return AgentCatalog::unavailable("codex");
            }
        };

    let _ = ws.close(None);
    AgentCatalog {
        agent: "codex".to_owned(),
        available: true,
        models,
        remaining,
        reset_at,
    }
}

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

pub(crate) fn find_agy_binary() -> Option<PathBuf> {
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join("agy");
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Some(home) = env::home_dir()
        && home.is_absolute()
    {
        let candidate = home.join(".local/bin/agy");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn run_bounded(bin: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().context("missing stdout")?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let res = stdout
            .take(CMD_OUTPUT_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = tx.send(res);
    });
    let result = (|| {
        let bytes = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
        ensure!(
            bytes.len() as u64 <= CMD_OUTPUT_LIMIT,
            "output limit exceeded"
        );
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "command exited with error");
                return Ok(String::from_utf8(bytes)?);
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(anyhow!("command timeout"))
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(crate) fn parse_agy_models(stdout: &str) -> Vec<ModelInfo> {
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for line in stdout.lines() {
        if models.len() >= MAX_MODELS {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(id) = parts.next().and_then(sanitize_model_id) else {
            continue;
        };
        if !id.to_ascii_lowercase().starts_with("gemini") {
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let name = parts
            .next()
            .and_then(sanitize_display)
            .unwrap_or_else(|| id.clone());
        models.push(ModelInfo {
            id,
            name,
            efforts: Vec::new(),
        });
    }
    models
}

pub(crate) fn parse_agy_usage(stdout: &str) -> (Option<u8>, Option<i64>) {
    let Ok(root) = serde_json::from_str::<Value>(stdout.trim()) else {
        return (None, None);
    };
    let Some(groups) = root
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    else {
        return (None, None);
    };
    let mut windows = Vec::new();
    for group in groups {
        if group.get("name").and_then(Value::as_str) != Some("Gemini Models") {
            continue;
        }
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(remaining) = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .and_then(percent_from_fraction)
            else {
                continue;
            };
            let reset_at = bucket.get("reset_time").and_then(|v| {
                v.as_str()
                    .and_then(parse_rfc3339)
                    .or_else(|| parse_unix_seconds(v))
            });
            windows.push(UsageWindow {
                remaining,
                reset_at,
            });
        }
    }
    combine_windows(&windows)
}

fn collect_gemini_from_bin(bin: &Path, timeout: Duration) -> AgentCatalog {
    let (models_res, usage_res) = thread::scope(|scope| {
        let models_handle = scope.spawn(|| run_bounded(bin, &["models"], timeout));
        let usage_handle = scope.spawn(|| run_bounded(bin, &["usage", "--json"], timeout));
        let models = models_handle.join().ok().and_then(Result::ok);
        let usage = usage_handle.join().ok().and_then(Result::ok);
        (models, usage)
    });
    let Some(models_out) = models_res else {
        return AgentCatalog::unavailable("gemini");
    };
    let models = parse_agy_models(&models_out);
    if models.is_empty() {
        return AgentCatalog::unavailable("gemini");
    }
    let (remaining, reset_at) = usage_res.map_or((None, None), |out| parse_agy_usage(&out));
    AgentCatalog {
        agent: "gemini".to_owned(),
        available: true,
        models,
        remaining,
        reset_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, Permissions},
        io::ErrorKind,
        os::unix::net::UnixListener,
    };

    #[test]
    fn parses_agy_models_matching_server_validation_without_discarding_catalog() {
        let sample = "\
claude-4-sonnet\tClaude 4 Sonnet\n\
gemini-4-neon-high\tGemini Neon (High)\n\
gemini/v2:fast\tGemini Fast\n\
-gemini-leading-dash\tBad\n\
gemini..bad/\tTrailing Slash\n\
gemini-bad-space id\tBad Space\n\
gemini-4-neon-high\tDuplicate\n\
gemini-sensitive\tsecret=abc123\n\
gemini-html\t<b>Unsafe</b>\n\
gemini-3-flash\n";
        let models = parse_agy_models(sample);
        let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "gemini-4-neon-high",
                "gemini/v2:fast",
                "gemini-sensitive",
                "gemini-html",
                "gemini-3-flash",
            ]
        );
        assert_eq!(models[0].name, "Gemini Neon (High)");
        assert!(models[0].efforts.is_empty());
        // Unsafe display strings fall back to safe id instead of discarding entry/catalog.
        assert_eq!(models[2].name, "gemini-sensitive");
        assert_eq!(models[3].name, "gemini-html");
        assert_eq!(models[4].name, "gemini-3-flash");
    }

    #[test]
    fn filters_unsupported_efforts_and_invalid_models_individually() {
        let page = json!({
            "data": [
                {"id": "bad id!", "displayName": "Invalid"},
                {
                    "id": "gpt-5.4",
                    "displayName": "GPT-5.4",
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "low"},
                        {"reasoningEffort": "future_tier"},
                        {"reasoningEffort": "high"},
                        {"reasoningEffort": "xhigh"}
                    ]
                }
            ]
        });
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        parse_codex_models_page(&page, &mut seen, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "gpt-5.4");
        assert_eq!(out[0].efforts, vec!["low", "high", "xhigh"]);
    }

    #[test]
    fn parses_agy_usage_min_over_gemini_buckets_and_rfc3339() {
        let sample = json!({
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Other Models",
                            "buckets": [
                                {"id": "other", "remaining_fraction": 0.05, "reset_time": "2026-12-23T01:00:00Z"}
                            ]
                        },
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "5h", "remaining_fraction": 0.80, "reset_time": "2026-12-23T15:00:00Z"},
                                {"id": "week", "remaining_fraction": 0.35, "reset_time": "2026-12-28T00:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        })
        .to_string();
        let (remaining, reset_at) = parse_agy_usage(&sample);
        assert_eq!(remaining, Some(35));
        assert_eq!(reset_at, parse_rfc3339("2026-12-28T00:00:00Z"));
    }

    #[test]
    fn handles_unknown_and_invalid_agy_usage_safely() {
        assert_eq!(parse_agy_usage("not-json"), (None, None));
        let unknown_reset = json!({
            "command": {
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [{"id": "5h", "remaining_fraction": 0.62, "reset_time": "invalid"}]
                    }]
                }
            }
        })
        .to_string();
        assert_eq!(parse_agy_usage(&unknown_reset), (Some(62), None));
    }

    #[test]
    fn parses_codex_rate_limits_min_of_5h_and_week() {
        let reply = json!({
            "rateLimits": {
                "primary": {"usedPercent": 20, "windowDurationMins": 300, "resetsAt": 1_800_000_000},
                "secondary": {"usedPercent": 65, "windowDurationMins": 10080, "resetsAt": 1_800_500_000}
            }
        });
        assert_eq!(
            parse_codex_rate_limits(&reply),
            (Some(35), Some(1_800_500_000))
        );

        let exhausted_tie = json!({
            "rateLimits": {
                "primary": {"usedPercent": 100, "resetsAt": 1_800_000_000},
                "secondary": {"usedPercent": 100, "resetsAt": 1_800_500_000}
            }
        });
        assert_eq!(
            parse_codex_rate_limits(&exhausted_tie),
            (Some(0), Some(1_800_500_000))
        );
    }

    fn accept_with_timeout(listener: &UnixListener, timeout: Duration) -> UnixStream {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(timeout)).unwrap();
                    stream.set_write_timeout(Some(timeout)).unwrap();
                    return stream;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "mock codex daemon accept timed out"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("mock codex daemon accept failed: {e}"),
            }
        }
    }

    #[test]
    fn collects_codex_catalog_from_mocked_secure_daemon() {
        let dir = tempfile::Builder::new()
            .prefix(".cat")
            .rand_bytes(4)
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let sock_dir = dir.path().join("ctl");
        fs::create_dir_all(&sock_dir).unwrap();
        fs::set_permissions(&sock_dir, Permissions::from_mode(0o700)).unwrap();
        let sock_path = sock_dir.join("control.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, Permissions::from_mode(0o600)).unwrap();

        let server = thread::spawn(move || {
            let stream = accept_with_timeout(&listener, Duration::from_secs(3));
            let mut ws = tungstenite::accept(stream).unwrap();
            let init: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(init["method"], "initialize");
            ws.send(Message::text(
                json!({"id": 1, "result": {"userAgent": "codex-tui/0.180.0 mock"}}).to_string(),
            ))
            .unwrap();
            let initialized: Value =
                serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(initialized["method"], "initialized");

            let list_req: Value =
                serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(list_req["method"], "model/list");
            ws.send(Message::text(
                json!({
                    "id": list_req["id"],
                    "result": {
                        "data": [
                            {
                                "id": "gpt-5.4",
                                "displayName": "GPT-5.4",
                                "supportedReasoningEfforts": [
                                    {"reasoningEffort": "low"},
                                    {"reasoningEffort": "medium"},
                                    {"reasoningEffort": "high"},
                                    {"reasoningEffort": "unknown_effort"}
                                ]
                            },
                            {"id": "hidden-model", "hidden": true}
                        ],
                        "nextCursor": null
                    }
                })
                .to_string(),
            ))
            .unwrap();

            let rl_req: Value =
                serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(rl_req["method"], "account/rateLimits/read");
            ws.send(Message::text(
                json!({
                    "id": rl_req["id"],
                    "result": {
                        "rateLimits": {
                            "primary": {"usedPercent": 40, "resetsAt": 1_800_001_000},
                            "secondary": {"usedPercent": 65, "resetsAt": 1_800_500_000}
                        }
                    }
                })
                .to_string(),
            ))
            .unwrap();
            let _ = ws.read();
        });

        let cat = collect_codex_from_socket(&sock_path, Duration::from_secs(3));
        server.join().unwrap();
        assert!(cat.available);
        assert_eq!(cat.agent, "codex");
        assert_eq!(cat.remaining, Some(35));
        assert_eq!(cat.reset_at, Some(1_800_500_000));
        assert_eq!(cat.models.len(), 1);
        assert_eq!(cat.models[0].id, "gpt-5.4");
        assert_eq!(cat.models[0].efforts, vec!["low", "medium", "high"]);
    }

    #[test]
    fn rejects_codex_server_prompt_and_insecure_socket() {
        let dir = tempfile::Builder::new()
            .prefix(".cat")
            .rand_bytes(4)
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let sock_dir = dir.path().join("ctl");
        fs::create_dir_all(&sock_dir).unwrap();
        fs::set_permissions(&sock_dir, Permissions::from_mode(0o700)).unwrap();
        let sock_path = sock_dir.join("control.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, Permissions::from_mode(0o666)).unwrap();
        listener.set_nonblocking(true).unwrap();

        let insecure = collect_codex_from_socket(&sock_path, Duration::from_secs(1));
        assert!(!insecure.available);
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);

        fs::set_permissions(&sock_path, Permissions::from_mode(0o600)).unwrap();
        let server = thread::spawn(move || {
            let stream = accept_with_timeout(&listener, Duration::from_secs(3));
            let mut ws = tungstenite::accept(stream).unwrap();
            let _ = ws.read().unwrap();
            ws.send(Message::text(
                json!({"id": 9, "method": "item/permissions/requestApproval"}).to_string(),
            ))
            .unwrap();
            let reply: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(reply["id"], 9);
            assert_eq!(reply["error"]["code"], -32601);
        });
        let prompted = collect_codex_from_socket(&sock_path, Duration::from_secs(2));
        server.join().unwrap();
        assert!(!prompted.available);
    }

    #[test]
    fn collects_gemini_from_mock_agy_script() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agy");
        fs::write(
            &script,
            "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\n  printf 'gemini-4-neon-high\\tGemini Neon (High)\\nclaude-4\\tClaude\\n'\nelif [ \"$1\" = \"usage\" ]; then\n  printf '{\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"5h\",\"remaining_fraction\":0.75,\"reset_time\":\"2026-12-23T18:00:00Z\"}]}]}}}'\nfi\n",
        )
        .unwrap();
        fs::set_permissions(&script, Permissions::from_mode(0o700)).unwrap();

        let cat = collect_gemini_from_bin(&script, Duration::from_secs(3));
        assert!(cat.available);
        assert_eq!(cat.agent, "gemini");
        assert_eq!(cat.models.len(), 1);
        assert_eq!(cat.models[0].id, "gemini-4-neon-high");
        assert_eq!(cat.remaining, Some(75));
        assert_eq!(cat.reset_at, parse_rfc3339("2026-12-23T18:00:00Z"));
    }
}
