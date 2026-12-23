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

pub fn project(body: &Value, previous: Option<&Value>, ports: Ports) -> Result<Value> {
    fields(body, "name origin root threadId threadName")?;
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
    Ok(
        json!({"id":p["id"],"name":string(&p["name"],120)?,"threadName":string(&p["threadName"],256)?,
        "origin":origin,"threadId":thread,"root":repo_root(&p["root"])?}),
    )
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

pub fn report(e: &Value, root: &str) -> Result<()> {
    fields(e, "eventId status message terminalId files checks")?;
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
    if let Some(checks) = e.get("checks") {
        for c in checks.as_array().filter(|a| a.len() <= 64).ok_or(INVALID)? {
            fields(c, "name status")?;
            string(&c["name"], 256)?;
            if !matches!(c["status"].as_str(), Some("passed" | "failed" | "skipped")) {
                return Err(INVALID);
            }
        }
    }
    if let Some(files) = e.get("files") {
        for f in files.as_array().filter(|a| a.len() <= 128).ok_or(INVALID)? {
            let file = string(f, 512)?;
            if file != f || file.contains(['\\', ':', '\r', '\n']) {
                return Err(INVALID);
            }
            let mut path = PathBuf::from(root);
            for part in file.split('/') {
                if matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git") {
                    return Err(INVALID);
                }
                path.push(part);
                match path.symlink_metadata() {
                    Ok(meta) if meta.is_symlink() => return Err(INVALID),
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(INVALID),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
