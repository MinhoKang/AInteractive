use crate::catalog::{self, AgentCatalog, Catalog};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

const MAX_WORKERS: usize = 8;
pub(super) const DEFAULT_GEMINI_MODEL: &str = "gemini-4-neon-high";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Fixed,
    Priority,
    Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkerSpec {
    agent: String,
    model: String,
    effort: String,
}

impl WorkerSpec {
    fn codex_default() -> Self {
        Self {
            agent: "codex".to_owned(),
            model: String::new(),
            effort: String::new(),
        }
    }

    fn is_default_codex(&self) -> bool {
        self.agent == "codex" && self.model.is_empty() && self.effort.is_empty()
    }
}

#[derive(Debug, Clone)]
struct ParsedExecution {
    mode: Mode,
    workers: Vec<WorkerSpec>,
}

fn clean_field(value: Option<&Value>, max_len: usize, field: &str) -> Result<String> {
    let Some(v) = value else {
        return Ok(String::new());
    };
    if v.is_null() {
        return Ok(String::new());
    }
    let s = v
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("실행 설정 {field} 값이 문자열이 아닙니다."))?;
    let trimmed = s.trim();
    ensure!(
        trimmed.len() <= max_len && !trimmed.chars().any(char::is_control),
        "실행 설정 {field} 값이 올바르지 않습니다."
    );
    Ok(trimmed.to_owned())
}

fn parse_worker(value: &Value) -> Result<WorkerSpec> {
    ensure!(value.is_object(), "워커 설정 형식이 올바르지 않습니다.");
    let agent = clean_field(value.get("agent"), 16, "agent")?;
    ensure!(
        matches!(agent.as_str(), "codex" | "gemini"),
        "지원하지 않는 워커 에이전트입니다."
    );
    let mut model = clean_field(value.get("model"), 128, "model")?;
    let effort = clean_field(value.get("effort"), 32, "effort")?;
    if !model.is_empty() {
        ensure!(
            catalog::is_valid_model_id(&model),
            "모델 ID 형식이 올바르지 않습니다."
        );
    }
    if agent == "gemini" {
        ensure!(
            effort.is_empty(),
            "Gemini 워커는 모델 ID에 추론 강도가 포함되어 effort를 비워야 합니다."
        );
        if model.is_empty() {
            model = DEFAULT_GEMINI_MODEL.to_owned();
        }
        ensure!(
            model.to_ascii_lowercase().starts_with("gemini"),
            "Gemini 워커에는 Gemini 모델만 지정할 수 있습니다."
        );
    } else if !effort.is_empty() {
        ensure!(
            catalog::is_valid_effort(&effort),
            "지원하지 않는 추론 강도입니다."
        );
    }
    Ok(WorkerSpec {
        agent,
        model,
        effort,
    })
}

fn parse_execution(execution: &Value) -> Result<ParsedExecution> {
    if execution.is_null() {
        return Ok(ParsedExecution {
            mode: Mode::Fixed,
            workers: vec![WorkerSpec::codex_default()],
        });
    }
    let Some(obj) = execution.as_object() else {
        bail!("잘못된 실행 설정 형식입니다.");
    };
    let backend = clean_field(obj.get("backend"), 32, "backend")?;
    ensure!(
        backend.is_empty() || backend == "herdr",
        "지원하지 않는 실행 백엔드입니다."
    );
    let mode_raw = clean_field(obj.get("mode"), 16, "mode")?;
    let mode = match mode_raw.as_str() {
        "" | "fixed" => Mode::Fixed,
        "priority" => Mode::Priority,
        "usage" => Mode::Usage,
        _ => bail!("지원하지 않는 실행 모드입니다."),
    };
    let workers = match obj.get("workers") {
        None | Some(Value::Null) => vec![WorkerSpec::codex_default()],
        Some(Value::Array(items)) => {
            ensure!(
                (1..=MAX_WORKERS).contains(&items.len()),
                "실행 가능한 워커 설정이 없습니다."
            );
            ensure!(
                mode != Mode::Fixed || items.len() == 1,
                "고정 모드에는 워커를 1개만 지정해야 합니다."
            );
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                let spec = parse_worker(item)?;
                ensure!(
                    !list.contains(&spec),
                    "중복된 워커 설정이 포함되어 있습니다."
                );
                list.push(spec);
            }
            list
        }
        Some(_) => bail!("워커 목록 형식이 올바르지 않습니다."),
    };
    Ok(ParsedExecution { mode, workers })
}

fn agent_label(agent: &str) -> &str {
    match agent {
        "codex" => "Codex",
        "gemini" => "Gemini",
        other => other,
    }
}

fn decision(worker: &WorkerSpec, reason: String) -> Value {
    json!({
        "agent": worker.agent,
        "model": worker.model,
        "effort": if worker.agent == "gemini" { "" } else { worker.effort.as_str() },
        "reason": reason,
    })
}

fn evaluate<'a>(
    worker: &WorkerSpec,
    catalog: &'a Catalog,
) -> Result<(Option<u8>, Option<i64>), &'static str> {
    let Some(info): Option<&'a AgentCatalog> =
        catalog.agents.iter().find(|a| a.agent == worker.agent)
    else {
        return Err("사용 불가");
    };
    if !info.available {
        return Err("사용 불가");
    }
    if info.remaining == Some(0) {
        return Err("사용 한도 소진");
    }
    if !worker.model.is_empty() && !info.models.is_empty() {
        let Some(model) = info.models.iter().find(|m| m.id == worker.model) else {
            return Err("요청 모델 미지원");
        };
        if !worker.effort.is_empty()
            && !model.efforts.is_empty()
            && !model.efforts.iter().any(|e| e == &worker.effort)
        {
            return Err("요청 추론 강도 미지원");
        }
    }
    Ok((info.remaining, info.reset_at))
}

fn better_usage_candidate(
    cand_rem: u8,
    cand_reset: Option<i64>,
    cur_rem: u8,
    cur_reset: Option<i64>,
) -> bool {
    if cand_rem != cur_rem {
        return cand_rem > cur_rem;
    }
    match (cand_reset, cur_reset) {
        (Some(cand), Some(cur)) => cand < cur,
        (Some(_), None) => true,
        _ => false,
    }
}

fn fixed_decision(worker: &WorkerSpec) -> Value {
    let reason = if worker.is_default_codex() {
        "고정 실행: Codex 기본 설정".to_owned()
    } else {
        format!("고정 실행: {}", agent_label(&worker.agent))
    };
    decision(worker, reason)
}

#[cfg(test)]
fn select_with_catalog(execution: &Value, catalog: &Catalog) -> Result<Value> {
    let parsed = parse_execution(execution)?;
    select_parsed(&parsed, catalog)
}

fn select_parsed(parsed: &ParsedExecution, catalog: &Catalog) -> Result<Value> {
    match parsed.mode {
        Mode::Fixed => Ok(fixed_decision(&parsed.workers[0])),
        Mode::Priority => {
            let mut skipped = Vec::new();
            for (idx, worker) in parsed.workers.iter().enumerate() {
                match evaluate(worker, catalog) {
                    Ok((Some(rem), _)) => {
                        let reason = if idx == 0 {
                            format!(
                                "우선순위 선택: {} (잔여 {rem}%)",
                                agent_label(&worker.agent)
                            )
                        } else {
                            format!(
                                "우선순위 대체 선택: {} (앞선 워커 제외, 잔여 {rem}%)",
                                agent_label(&worker.agent)
                            )
                        };
                        return Ok(decision(worker, reason));
                    }
                    Ok((None, _)) => {
                        let reason = if idx == 0 {
                            format!(
                                "우선순위 선택: {} (잔여량 확인 불가)",
                                agent_label(&worker.agent)
                            )
                        } else {
                            format!(
                                "우선순위 대체 선택: {} (앞선 워커 제외, 잔여량 확인 불가)",
                                agent_label(&worker.agent)
                            )
                        };
                        return Ok(decision(worker, reason));
                    }
                    Err(why) => skipped.push(format!("{}: {why}", agent_label(&worker.agent))),
                }
            }
            bail!("사용 가능한 워커가 없습니다 ({}).", skipped.join(", "))
        }
        Mode::Usage => {
            let mut eligible = Vec::new();
            let mut skipped = Vec::new();
            for worker in &parsed.workers {
                match evaluate(worker, catalog) {
                    Ok((rem, reset_at)) => eligible.push((worker, rem, reset_at)),
                    Err(why) => skipped.push(format!("{}: {why}", agent_label(&worker.agent))),
                }
            }
            if eligible.is_empty() {
                bail!("사용 가능한 워커가 없습니다 ({}).", skipped.join(", "));
            }
            let mut best_known: Option<(&WorkerSpec, u8, Option<i64>)> = None;
            for &(worker, rem, reset_at) in &eligible {
                if let Some(pct) = rem {
                    let replace = match best_known {
                        None => true,
                        Some((_, cur_pct, cur_reset)) => {
                            better_usage_candidate(pct, reset_at, cur_pct, cur_reset)
                        }
                    };
                    if replace {
                        best_known = Some((worker, pct, reset_at));
                    }
                }
            }
            if let Some((worker, pct, _)) = best_known {
                return Ok(decision(
                    worker,
                    format!(
                        "잔여량 우선 선택: {} (잔여 {pct}%)",
                        agent_label(&worker.agent)
                    ),
                ));
            }
            let (worker, _, _) = eligible[0];
            Ok(decision(
                worker,
                format!(
                    "잔여량 확인 불가로 우선순위 기본 선택: {}",
                    agent_label(&worker.agent)
                ),
            ))
        }
    }
}

fn select_with_sources(
    execution: &Value,
    codex_socket: Option<&Path>,
    agy_bin: Option<&Path>,
) -> Result<Value> {
    let parsed = parse_execution(execution)?;
    if parsed.mode == Mode::Fixed {
        return Ok(fixed_decision(&parsed.workers[0]));
    }
    let want_codex = parsed.workers.iter().any(|w| w.agent == "codex");
    let want_gemini = parsed.workers.iter().any(|w| w.agent == "gemini");
    let catalog = catalog::collect_with_sources(want_codex, want_gemini, codex_socket, agy_bin);
    select_parsed(&parsed, &catalog)
}

pub fn select(execution: &Value) -> Result<Value> {
    let codex_socket = catalog::default_codex_socket();
    let agy_bin = catalog::find_agy_binary();
    select_with_sources(execution, codex_socket.as_deref(), agy_bin.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ModelInfo;
    use std::{
        fs::{self, Permissions},
        io::ErrorKind,
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        thread,
        time::{Duration, Instant},
    };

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
    use tungstenite::Message;

    fn sample_catalog(
        codex: (bool, Option<u8>, Option<i64>),
        gemini: (bool, Option<u8>, Option<i64>),
    ) -> Catalog {
        Catalog {
            agents: vec![
                AgentCatalog {
                    agent: "codex".into(),
                    available: codex.0,
                    models: vec![ModelInfo {
                        id: "gpt-5.4".into(),
                        name: "GPT-5.4".into(),
                        efforts: vec!["low".into(), "medium".into(), "high".into()],
                    }],
                    remaining: codex.1,
                    reset_at: codex.2,
                },
                AgentCatalog {
                    agent: "gemini".into(),
                    available: gemini.0,
                    models: vec![ModelInfo {
                        id: "gemini-4-neon-high".into(),
                        name: "Gemini Neon (High)".into(),
                        efforts: vec![],
                    }],
                    remaining: gemini.1,
                    reset_at: gemini.2,
                },
            ],
        }
    }

    #[test]
    fn default_missing_execution_bypasses_catalog_for_mocked_codex_compat() {
        let picked = select(&Value::Null).unwrap();
        assert_eq!(picked["agent"], "codex");
        assert_eq!(picked["model"], "");
        assert_eq!(picked["effort"], "");
        assert!(!picked["reason"].as_str().unwrap().is_empty());

        let fixed_default = json!({
            "orchestrator": {"agent": "codex", "model": "", "effort": ""},
            "mode": "fixed",
            "workers": [{"agent": "codex", "model": "", "effort": ""}],
            "backend": "herdr"
        });
        let picked_fixed = select(&fixed_default).unwrap();
        assert_eq!(picked_fixed["agent"], "codex");
        assert_eq!(picked_fixed["model"], "");
        assert_eq!(picked_fixed["effort"], "");
    }

    #[test]
    fn fixed_mode_enforces_single_worker_and_uses_explicit_choice_without_probe() {
        let multi_fixed = json!({
            "mode": "fixed",
            "workers": [
                {"agent": "gemini", "model": "gemini-4-neon-high", "effort": ""},
                {"agent": "codex", "model": "", "effort": ""}
            ],
            "backend": "herdr"
        });
        let empty_catalog = Catalog { agents: Vec::new() };
        assert!(select_with_catalog(&multi_fixed, &empty_catalog).is_err());

        // Empty Gemini model resolves to gemini-4-neon-high without probing catalog,
        // matching production select_with_sources identically.
        let fixed_gemini = json!({
            "mode": "fixed",
            "workers": [{"agent": "gemini", "model": "", "effort": ""}],
            "backend": "herdr"
        });
        let picked_cat = select_with_catalog(&fixed_gemini, &empty_catalog).unwrap();
        let picked_prod = select_with_sources(&fixed_gemini, None, None).unwrap();
        assert_eq!(picked_cat, picked_prod);
        assert_eq!(picked_cat["agent"], "gemini");
        assert_eq!(picked_cat["model"], "gemini-4-neon-high");
        assert_eq!(picked_cat["effort"], "");

        // Explicit Codex fixed model/effort returns exact requested values without probing.
        let fixed_codex = json!({
            "mode": "fixed",
            "workers": [{"agent": "codex", "model": "gpt-5.4", "effort": "high"}],
            "backend": "herdr"
        });
        let picked_codex_cat = select_with_catalog(&fixed_codex, &empty_catalog).unwrap();
        let picked_codex_prod = select_with_sources(&fixed_codex, None, None).unwrap();
        assert_eq!(picked_codex_cat, picked_codex_prod);
        assert_eq!(picked_codex_cat["agent"], "codex");
        assert_eq!(picked_codex_cat["model"], "gpt-5.4");
        assert_eq!(picked_codex_cat["effort"], "high");

        // Non-Gemini model for Gemini worker and invalid Codex effort are still rejected.
        let non_gemini = json!({
            "mode": "fixed",
            "workers": [{"agent": "gemini", "model": "gpt-5.4", "effort": ""}]
        });
        assert!(select_with_catalog(&non_gemini, &empty_catalog).is_err());
        let bad_effort = json!({
            "mode": "fixed",
            "workers": [{"agent": "codex", "model": "gpt-5.4", "effort": "ultra"}]
        });
        assert!(select_with_catalog(&bad_effort, &empty_catalog).is_err());
    }

    #[test]
    fn priority_mode_skips_unavailable_exhausted_and_missing_models() {
        let exec = json!({
            "mode": "priority",
            "workers": [
                {"agent": "codex", "model": "gpt-5.4", "effort": "high"},
                {"agent": "gemini", "model": "gemini-4-neon-high", "effort": ""}
            ]
        });

        let both_ok = sample_catalog((true, Some(20), Some(1000)), (true, Some(95), Some(2000)));
        let picked = select_with_catalog(&exec, &both_ok).unwrap();
        assert_eq!(picked["agent"], "codex");
        assert_eq!(picked["model"], "gpt-5.4");
        assert_eq!(picked["effort"], "high");

        let codex_exhausted =
            sample_catalog((true, Some(0), Some(1000)), (true, Some(50), Some(2000)));
        let fallback = select_with_catalog(&exec, &codex_exhausted).unwrap();
        assert_eq!(fallback["agent"], "gemini");
        assert_eq!(fallback["model"], "gemini-4-neon-high");
        assert_eq!(fallback["effort"], "");

        let missing_model_exec = json!({
            "mode": "priority",
            "workers": [
                {"agent": "codex", "model": "gpt-missing", "effort": "high"},
                {"agent": "gemini", "model": "gemini-4-neon-high", "effort": ""}
            ]
        });
        let skipped = select_with_catalog(&missing_model_exec, &both_ok).unwrap();
        assert_eq!(skipped["agent"], "gemini");
        assert_eq!(skipped["model"], "gemini-4-neon-high");
    }

    #[test]
    fn usage_mode_uses_reset_at_tie_break_then_stable_priority_and_unknown_fallback() {
        let exec = json!({
            "mode": "usage",
            "workers": [
                {"agent": "codex", "model": "gpt-5.4", "effort": "medium"},
                {"agent": "gemini", "model": "gemini-4-neon-high", "effort": ""}
            ]
        });

        let gemini_higher =
            sample_catalog((true, Some(35), Some(1000)), (true, Some(70), Some(2000)));
        assert_eq!(
            select_with_catalog(&exec, &gemini_higher).unwrap()["agent"],
            "gemini"
        );

        // Equal remaining -> sooner resetAt wins (Gemini resets earlier).
        let sooner_reset =
            sample_catalog((true, Some(60), Some(2000)), (true, Some(60), Some(1000)));
        assert_eq!(
            select_with_catalog(&exec, &sooner_reset).unwrap()["agent"],
            "gemini"
        );

        // Equal remaining & equal resetAt -> stable priority order (Codex first).
        let same_reset = sample_catalog((true, Some(60), Some(1500)), (true, Some(60), Some(1500)));
        assert_eq!(
            select_with_catalog(&exec, &same_reset).unwrap()["agent"],
            "codex"
        );

        // Equal remaining & one known resetAt -> known resetAt wins.
        let one_known_reset = sample_catalog((true, Some(60), None), (true, Some(60), Some(1500)));
        assert_eq!(
            select_with_catalog(&exec, &one_known_reset).unwrap()["agent"],
            "gemini"
        );

        // Unknown vs known > 0 -> known wins.
        let unknown_vs_known = sample_catalog((true, None, None), (true, Some(40), Some(2000)));
        assert_eq!(
            select_with_catalog(&exec, &unknown_vs_known).unwrap()["agent"],
            "gemini"
        );

        // Both unknown -> priority fallback.
        let both_unknown = sample_catalog((true, None, None), (true, None, None));
        let fallback = select_with_catalog(&exec, &both_unknown).unwrap();
        assert_eq!(fallback["agent"], "codex");
        assert!(fallback["reason"].as_str().unwrap().contains("확인 불가"));

        // Known exhausted + other unknown -> unknown wins.
        let exhausted_vs_unknown = sample_catalog((true, None, None), (true, Some(0), Some(2000)));
        assert_eq!(
            select_with_catalog(&exec, &exhausted_vs_unknown).unwrap()["agent"],
            "codex"
        );
    }

    #[test]
    fn enforces_max_eight_workers_and_rejects_duplicates_or_bad_efforts() {
        let too_many: Vec<Value> = (0..9)
            .map(|i| json!({"agent": "codex", "model": format!("gpt-{i}"), "effort": ""}))
            .collect();
        assert!(parse_execution(&json!({"mode": "priority", "workers": too_many})).is_err());

        let exact_eight: Vec<Value> = (0..8)
            .map(|i| json!({"agent": "codex", "model": format!("gpt-{i}"), "effort": ""}))
            .collect();
        assert_eq!(
            parse_execution(&json!({"mode": "priority", "workers": exact_eight}))
                .unwrap()
                .workers
                .len(),
            8
        );

        let dup = json!({
            "mode": "priority",
            "workers": [
                {"agent": "codex", "model": "gpt-5.4", "effort": "high"},
                {"agent": "codex", "model": "gpt-5.4", "effort": "high"}
            ]
        });
        assert!(parse_execution(&dup).is_err());

        let bad_gemini = json!({
            "mode": "fixed",
            "workers": [{"agent": "gemini", "model": "gemini-4-neon-high", "effort": "high"}]
        });
        assert!(select(&bad_gemini).is_err());
    }

    #[test]
    fn production_select_path_avoids_fixed_probes_and_uses_real_quota_formats() {
        let dir = tempfile::Builder::new()
            .prefix(".sel")
            .rand_bytes(4)
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let sock_dir = dir.path().join("ctl");
        fs::create_dir_all(&sock_dir).unwrap();
        fs::set_permissions(&sock_dir, Permissions::from_mode(0o700)).unwrap();
        let sock_path = sock_dir.join("control.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, Permissions::from_mode(0o600)).unwrap();
        listener.set_nonblocking(true).unwrap();

        // 1) Fixed explicit Codex and fixed Gemini (including empty model -> gemini-4-neon-high)
        // must NOT probe socket/agy while preserving exact requested model/effort.
        let fixed_codex = json!({
            "mode": "fixed",
            "workers": [{"agent": "codex", "model": "gpt-5.4", "effort": "high"}],
            "backend": "herdr"
        });
        let picked_codex = select_with_sources(&fixed_codex, Some(&sock_path), None).unwrap();
        assert_eq!(picked_codex["agent"], "codex");
        assert_eq!(picked_codex["model"], "gpt-5.4");
        assert_eq!(picked_codex["effort"], "high");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );

        let fixed_gemini_default = json!({
            "mode": "fixed",
            "workers": [{"agent": "gemini", "model": "", "effort": ""}],
            "backend": "herdr"
        });
        let picked_gemini =
            select_with_sources(&fixed_gemini_default, Some(&sock_path), None).unwrap();
        assert_eq!(picked_gemini["agent"], "gemini");
        assert_eq!(picked_gemini["model"], "gemini-4-neon-high");
        assert_eq!(picked_gemini["effort"], "");

        let agy_script = dir.path().join("agy");
        fs::write(
            &agy_script,
            "#!/bin/sh\nif [ \"$1\" = \"models\" ]; then\n  printf 'claude-4\\tClaude\\ngemini-4-neon-high\\tGemini Neon (High)\\n'\nelif [ \"$1\" = \"usage\" ]; then\n  printf '{\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"5h\",\"remaining_fraction\":0.85,\"reset_time\":\"2026-12-23T18:00:00Z\"},{\"id\":\"week\",\"remaining_fraction\":0.50,\"reset_time\":\"2026-12-24T00:00:00Z\"}]}]}}}'\nfi\n",
        )
        .unwrap();
        fs::set_permissions(&agy_script, Permissions::from_mode(0o700)).unwrap();

        // Spawn mock Codex daemon serving 2 sequential probes:
        // 2) priority mode skips missing Codex model (no silent change),
        // 3) usage mode real quota tie-break by resetsAt.
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let stream = accept_with_timeout(&listener, Duration::from_secs(3));
                let mut ws = tungstenite::accept(stream).unwrap();
                let _init: Value =
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                ws.send(Message::text(
                    json!({"id": 1, "result": {"userAgent": "codex-tui/0.180.0 mock"}}).to_string(),
                ))
                .unwrap();
                let _initialized = ws.read().unwrap();
                let list_req: Value =
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                ws.send(Message::text(
                    json!({
                        "id": list_req["id"],
                        "result": {
                            "data": [{
                                "id": "gpt-5.4",
                                "displayName": "GPT-5.4",
                                "supportedReasoningEfforts": [
                                    {"reasoningEffort": "medium"},
                                    {"reasoningEffort": "high"}
                                ]
                            }]
                        }
                    })
                    .to_string(),
                ))
                .unwrap();
                let rl_req: Value =
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
                // Codex min remaining = 50% (secondary usedPercent=50), resetsAt = 2026-12-26T00:00:00Z (1798243200),
                // later than Gemini's 2026-12-24T00:00:00Z (1798070400).
                ws.send(Message::text(
                    json!({
                        "id": rl_req["id"],
                        "result": {
                            "rateLimits": {
                                "primary": {"usedPercent": 10, "windowDurationMins": 300, "resetsAt": 1_798_050_000},
                                "secondary": {"usedPercent": 50, "windowDurationMins": 10080, "resetsAt": 1_798_243_200}
                            }
                        }
                    })
                    .to_string(),
                ))
                .unwrap();
                let _ = ws.read();
            }
        });

        // 2) Priority mode with missing Codex model skips to Gemini without silent model change.
        let priority_missing = json!({
            "mode": "priority",
            "workers": [
                {"agent": "codex", "model": "gpt-unknown", "effort": "high"},
                {"agent": "gemini", "model": "", "effort": ""}
            ],
            "backend": "herdr"
        });
        let picked_priority =
            select_with_sources(&priority_missing, Some(&sock_path), Some(&agy_script)).unwrap();
        assert_eq!(picked_priority["agent"], "gemini");
        assert_eq!(picked_priority["model"], "gemini-4-neon-high");
        assert_eq!(picked_priority["effort"], "");

        // 3) Usage mode with equal 50% min remaining -> Gemini wins tie-break because resetAt is sooner.
        let usage_exec = json!({
            "mode": "usage",
            "workers": [
                {"agent": "codex", "model": "gpt-5.4", "effort": "high"},
                {"agent": "gemini", "model": "", "effort": ""}
            ],
            "backend": "herdr"
        });
        let chosen = select_with_sources(&usage_exec, Some(&sock_path), Some(&agy_script)).unwrap();
        server.join().unwrap();
        assert_eq!(chosen["agent"], "gemini");
        assert_eq!(chosen["model"], "gemini-4-neon-high");
        assert_eq!(chosen["effort"], "");
    }
}
