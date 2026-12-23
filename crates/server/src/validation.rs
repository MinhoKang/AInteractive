use crate::{Error, INVALID, Ports, Result};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use uuid::Uuid;

macro_rules! matches_pattern {
    ($pattern:literal, $value:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        RE.is_match($value)
    }};
}

pub fn fields(obj: &Value, allowed: &str) -> Result<()> {
    let fields = obj.as_object().ok_or(INVALID)?;
    if fields
        .keys()
        .any(|k| !allowed.split_ascii_whitespace().any(|a| k == a))
    {
        return Err(INVALID);
    }
    Ok(())
}

fn sensitive(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        || matches_pattern!(
            r"(?i)<[/!a-z][^>]*>|[a-z0-9_-]{43}|data:image|bearer\s+|(?:cookie|authorization|password|secret|token|api[_-]?key)\s*[:=]|(?:sk-|ghp_)[a-z0-9_-]{16,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.",
            s
        )
}

pub fn string(input: &Value, max: usize) -> Result<&str> {
    let s = input.as_str().ok_or(INVALID)?;
    let trimmed = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.is_empty() || s.encode_utf16().count() > max || sensitive(s) {
        return Err(INVALID);
    }
    Ok(trimmed)
}

pub fn repo_root(value: &Value) -> Result<PathBuf> {
    let s = string(value, 1024)?;
    if !Path::new(s).is_absolute() || s.contains(['\r', '\n']) {
        return Err(INVALID);
    }
    let err = Error(400, "프로젝트 파일이 있는 저장소의 절대 경로를 입력하세요.");
    let root = fs::canonicalize(s).map_err(|_| err)?;
    if root.ancestors().count() < 3
        || std::env::home_dir().is_none_or(|h| h.starts_with(&root))
        || !root.is_dir()
        || root.to_str().is_none()
        || ![
            ".git",
            "package.json",
            "pnpm-workspace.yaml",
            "Cargo.toml",
            "pyproject.toml",
            "go.mod",
        ]
        .iter()
        .any(|f| root.join(f).exists())
    {
        return Err(err);
    }
    Ok(root)
}

pub fn valid_uuid(s: &str) -> bool {
    s.len() == 36 && Uuid::try_parse(s).is_ok()
}

pub fn local_port(origin: &str, ports: Ports) -> Result<u16> {
    let port = origin
        .strip_prefix("http://localhost:")
        .or_else(|| origin.strip_prefix("http://127.0.0.1:"))
        .filter(|s| !s.starts_with(['0', '+']))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_default();
    if port < 1024 || [4310, 4311, ports.web, ports.api].contains(&port) {
        return Err(Error(
            400,
            "개발 서버의 로컬 HTTP 출처와 포트를 확인하세요.",
        ));
    }
    Ok(port)
}

fn model(id: &Value, agent: &Value) -> Result<()> {
    let s = string(id, 128)?;
    if s != id
        || !matches_pattern!(r"^[a-zA-Z0-9][a-zA-Z0-9._-]*$", s)
        || (agent == "gemini" && !matches_pattern!(r"(?i)^gemini-[a-z0-9]", s))
        || (agent == "codex" && matches_pattern!(r"(?i)^gemini", s))
    {
        return Err(INVALID);
    }
    Ok(())
}

pub fn worker_model(worker: &Value) -> &str {
    match worker["model"].as_str().unwrap_or_default() {
        "" if worker["agent"] == "gemini" => "gemini-4-neon-high",
        id => id,
    }
}

fn effort(value: &Value) -> bool {
    matches!(
        value.as_str(),
        Some("none" | "minimal" | "low" | "medium" | "high" | "xhigh")
    )
}

pub(crate) fn agent(v: &Value) -> Result<()> {
    fields(v, "agent model effort")?;
    if v["model"] != "" {
        model(&v["model"], &v["agent"])?;
    }
    match v["agent"].as_str() {
        Some("codex") if v["effort"] == "" || effort(&v["effort"]) => Ok(()),
        Some("gemini") if v["effort"] == "" => Ok(()),
        _ => Err(INVALID),
    }
}

pub fn limit(v: &Value) -> Result<u64> {
    v.as_u64().filter(|n| (1..=8).contains(n)).ok_or(INVALID)
}

pub fn settings(project: &Value) -> Result<Value> {
    let codex = json!({"agent":"codex","model":"","effort":""});
    let mut v = project.get("execution").cloned().unwrap_or_else(
        || json!({"orchestrator":codex,"mode":"fixed","workers":[codex],"backend":"herdr"}),
    );
    execution(&v)?;
    let obj = v.as_object_mut().ok_or(INVALID)?;
    let lead = obj.entry("lead").or_insert(codex);
    if lead["agent"] == "gemini" && lead["model"] == "" {
        lead["model"] = json!("gemini-4-neon-high");
    }
    obj.entry("maxLeads").or_insert(json!(1));
    obj.entry("maxWorkersPerLead").or_insert(json!(1));
    Ok(v)
}

pub fn execution(v: &Value) -> Result<()> {
    fields(
        v,
        "orchestrator mode workers backend lead maxLeads maxWorkersPerLead",
    )?;
    if let Some(lead) = v.get("lead") {
        agent(lead)?;
    }
    for key in ["maxLeads", "maxWorkersPerLead"] {
        if let Some(n) = v.get(key) {
            limit(n)?;
        }
    }
    agent(&v["orchestrator"])?;
    let workers = v["workers"].as_array().ok_or(INVALID)?;
    if v["orchestrator"]["agent"] != "codex"
        || v["backend"] != "herdr"
        || !matches!(v["mode"].as_str(), Some("fixed" | "priority" | "usage"))
        || !(1..=8).contains(&workers.len())
        || (v["mode"] == "fixed" && workers.len() != 1)
    {
        return Err(INVALID);
    }
    for (i, worker) in workers.iter().enumerate() {
        agent(worker)?;
        if workers[..i].iter().any(|prev| {
            prev["agent"] == worker["agent"]
                && prev["effort"] == worker["effort"]
                && worker_model(prev) == worker_model(worker)
        }) {
            return Err(INVALID);
        }
    }
    Ok(())
}

pub fn catalog(v: &Value) -> Result<()> {
    fields(v, "agents")?;
    let agents = v["agents"]
        .as_array()
        .filter(|a| a.len() <= 2)
        .ok_or(INVALID)?;
    for (i, a) in agents.iter().enumerate() {
        fields(a, "agent available models remaining resetAt")?;
        if !matches!(a["agent"].as_str(), Some("codex" | "gemini"))
            || agents[..i].iter().any(|prev| prev["agent"] == a["agent"])
            || !a["available"].is_boolean()
            || a.get("remaining")
                .is_none_or(|n| !n.is_null() && n.as_u64().is_none_or(|n| n > 100))
            || a.get("resetAt")
                .is_none_or(|n| !n.is_null() && n.as_u64().is_none_or(|n| n > 253402300799))
        {
            return Err(INVALID);
        }
        for m in a["models"]
            .as_array()
            .filter(|m| m.len() <= 512)
            .ok_or(INVALID)?
        {
            fields(m, "id name efforts")?;
            model(&m["id"], &a["agent"])?;
            string(&m["name"], 256)?;
            let efforts = m["efforts"].as_array().ok_or(INVALID)?;
            if efforts.len() > 6 || !efforts.iter().all(effort) {
                return Err(INVALID);
            }
        }
    }
    Ok(())
}

pub fn project(body: &Value, previous: Option<&Value>, ports: Ports) -> Result<Value> {
    fields(body, "name origin root threadId threadName execution")?;
    let changes = body.as_object().ok_or(INVALID)?;
    if changes.is_empty() {
        return Err(INVALID);
    }
    let mut p = previous
        .cloned()
        .unwrap_or_else(|| json!({"id":Uuid::new_v4().to_string()}));
    p.as_object_mut().ok_or(INVALID)?.extend(changes.clone());
    let thread = string(&p["threadId"], 120)?;
    if !valid_uuid(thread) {
        return Err(Error(400, "기존 Codex 대화의 UUID를 입력하세요."));
    }
    let origin = string(&p["origin"], 120)?;
    let origin = origin.strip_suffix('/').unwrap_or(origin);
    local_port(origin, ports)?;
    let mut result = json!({"id":p["id"],"name":string(&p["name"],120)?,"threadName":string(&p["threadName"],256)?,
        "origin":origin,"threadId":thread,"root":repo_root(&p["root"])?});
    if let Some(settings) = p.get("execution") {
        execution(settings)?;
        result["execution"] = settings.clone();
    }
    Ok(result)
}

fn dimensions(input: &Value, keys: &str) -> Result<Value> {
    fields(input, keys)?;
    let mut output = json!({});
    for key in keys.split_ascii_whitespace() {
        let n = input[key].as_f64().ok_or(INVALID)?;
        if n.abs() > 1e7 || (matches!(key, "width" | "height") && n < 0.) {
            return Err(INVALID);
        }
        output[key] = if n.fract() == 0. {
            json!(n as i64)
        } else {
            json!(n)
        };
    }
    Ok(output)
}

const STYLE: &str = "color fontSize fontWeight font-size font-weight opacity display visibility backgroundColor background-color";
const TARGET_FIELDS: &str =
    "path viewport rect selector tag role label context attributes styles placeholder components";
const BAD_TARGET: Error = Error(400, "선택한 요소 정보를 확인하세요.");

pub fn target(t: &Value) -> Result<Value> {
    let Some(extra) = t.get("additionalTargets") else {
        return flat_target(t, TARGET_FIELDS);
    };
    let extra = extra
        .as_array()
        .filter(|items| (1..=19).contains(&items.len()))
        .ok_or(BAD_TARGET)?;
    let mut result = flat_target(t, &format!("{TARGET_FIELDS} additionalTargets"))?;
    let mut normalized = Vec::with_capacity(extra.len());
    for item in extra {
        if item["path"] != result["path"] {
            return Err(BAD_TARGET);
        }
        normalized.push(flat_target(item, TARGET_FIELDS)?);
    }
    result["additionalTargets"] = Value::Array(normalized);
    Ok(result)
}

fn flat_target(t: &Value, allowed: &str) -> Result<Value> {
    const UNSAFE: Error = Error(400, "대상 정보에 허용되지 않는 값이 있습니다.");
    // Zod 필드 순서를 지켜 기존 댓글의 JSON.stringify 해시를 유지한다.
    fields(t, allowed).map_err(|_| BAD_TARGET)?;
    let mut result = json!({});
    for key in TARGET_FIELDS.split_ascii_whitespace() {
        result[key] = t.get(key).ok_or(BAD_TARGET)?.clone();
    }
    let viewport = dimensions(&t["viewport"], "width height").map_err(|_| BAD_TARGET)?;
    if viewport["width"] == 0 || viewport["height"] == 0 {
        return Err(UNSAFE);
    }
    result["viewport"] = viewport;
    result["rect"] = dimensions(&t["rect"], "x y width height").map_err(|_| BAD_TARGET)?;
    let path = t["path"].as_str().ok_or(BAD_TARGET)?;
    let selector = t["selector"].as_str().ok_or(BAD_TARGET)?;
    if path.len() > 512
        || !matches_pattern!(
            r"^/(?:[a-zA-Z0-9_-]{1,48}|:redacted)?(?:/(?:[a-zA-Z0-9_-]{1,48}|:redacted))*/?$",
            path
        )
        || t["tag"] == ""
        || selector.trim().is_empty()
        || selector.encode_utf16().count() > 256
        || selector.contains(['<', '>', '\\', '{', '}'])
        || selector
            .split('[')
            .skip(1)
            .any(|s| !matches_pattern!(r"(?i)^data-(?:ai-component|testid)\s*=", s))
        || sensitive(selector)
    {
        return Err(UNSAFE);
    }
    let components = t["components"].as_array().ok_or(BAD_TARGET)?;
    if components.len() > 12 {
        return Err(UNSAFE);
    }
    let mut values = vec![&t["tag"], &t["role"], &t["label"], &t["context"]];
    values.extend(components);
    for (key, allowed) in [
        (
            "attributes",
            "type disabled aria-disabled aria-busy display visibility data-testid data-ai-component role",
        ),
        ("styles", STYLE),
        ("placeholder", STYLE),
    ] {
        fields(&t[key], allowed)?;
        values.extend(t[key].as_object().ok_or(BAD_TARGET)?.values());
    }
    if t["attributes"]
        .get("aria-busy")
        .is_some_and(|v| v != "true" && v != "false")
    {
        return Err(INVALID);
    }
    let forbidden = |s: &str| {
        matches_pattern!(
            r"(?i)password|secret|token|cookie|bearer|api[_-]?key|[a-z0-9_-]{40,}",
            s
        )
    };
    if forbidden(path) || forbidden(selector) {
        return Err(UNSAFE);
    }
    for v in values {
        let s = v.as_str().ok_or(BAD_TARGET)?;
        if s.encode_utf16().count() > 120
            || sensitive(s)
            || forbidden(s)
            || matches_pattern!(r"(?i)@|url\(", s)
        {
            return Err(UNSAFE);
        }
    }
    Ok(result)
}

pub fn checks(value: &Value) -> Result<()> {
    for c in value.as_array().filter(|a| a.len() <= 64).ok_or(INVALID)? {
        fields(c, "name status")?;
        string(&c["name"], 256)?;
        if !matches!(c["status"].as_str(), Some("passed" | "failed" | "skipped")) {
            return Err(INVALID);
        }
    }
    Ok(())
}

pub fn report(e: &Value, root: &str) -> Result<()> {
    fields(
        e,
        "eventId status message terminalId files checks worker nextRound round",
    )?;
    if !matches_pattern!(
        r"^[a-zA-Z0-9_.-]{1,128}$",
        e["eventId"].as_str().ok_or(INVALID)?
    ) || !matches!(
        e["status"].as_str(),
        Some(
            "queued"
                | "dispatched"
                | "in_progress"
                | "needs_input"
                | "verifying"
                | "failed"
                | "uncertain"
                | "review_required"
                | "resolved"
        )
    ) {
        return Err(INVALID);
    }
    if let Some(id) = e.get("terminalId")
        && !matches_pattern!(r"^[a-zA-Z0-9_.:-]{1,96}$", id.as_str().ok_or(INVALID)?)
    {
        return Err(INVALID);
    }
    string(&e["message"], 4000)?;
    if let Some(values) = e.get("checks") {
        checks(values)?;
    }
    if let Some(w) = e.get("worker") {
        fields(w, "agent model reason summary checks")?;
        if !matches!(w["agent"].as_str(), Some("codex" | "gemini")) {
            return Err(INVALID);
        }
        if w["model"] != "" {
            model(&w["model"], &w["agent"])?;
        }
        string(&w["reason"], 1024)?;
        string(&w["summary"], 4000)?;
        checks(&w["checks"])?;
    }
    if e.get("nextRound").is_some_and(|v| v != true) || e.get("round").is_some_and(|v| !v.is_u64())
    {
        return Err(INVALID);
    }
    if let Some(files) = e.get("files") {
        paths(files, root, e.get("worker").is_some())?;
    }
    Ok(())
}

pub fn paths(files: &Value, root: &str, ui: bool) -> Result<()> {
    let files = files.as_array().filter(|a| a.len() <= 128).ok_or(INVALID)?;
    for (i, f) in files.iter().enumerate() {
        let file = string(f, 512)?;
        if file != f
            || file.contains(['\\', ':', '\r', '\n'])
            || files[..i].contains(f)
            || (ui
                && (!matches_pattern!(
                    r"^src/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*\.(?:tsx?|jsx?|css|vue|svelte)$",
                    file
                ) || matches_pattern!(
                    r"(?i)(^|/)(node_modules|env|secrets?|credentials?|token|auth|password|config|key)([./]|$)",
                    file
                )))
        {
            return Err(INVALID);
        }
        let mut path = PathBuf::from(root);
        for part in file.split('/') {
            if matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git") {
                return Err(INVALID);
            }
            path.push(part);
            match path.symlink_metadata() {
                Ok(meta)
                    if meta.is_symlink()
                        || (meta.is_file()
                            && std::os::unix::fs::MetadataExt::nlink(&meta) != 1) =>
                {
                    return Err(INVALID);
                }
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(INVALID),
                _ => {}
            }
        }
    }
    Ok(())
}
