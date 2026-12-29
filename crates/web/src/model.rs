use crate::i18n::{self, t};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize, Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
}

impl AgentConfig {
    pub fn gemini_default() -> Self {
        Self {
            agent: "gemini".into(),
            model: FALLBACK_GEMINI_MODEL.into(),
            effort: String::new(),
        }
    }

    pub fn codex_default() -> Self {
        Self {
            agent: "codex".into(),
            model: String::new(),
            effort: String::new(),
        }
    }

    pub fn is_codex_default(&self) -> bool {
        self.agent == "codex" && self.model.is_empty() && self.effort.is_empty()
    }
}

#[derive(Deserialize, Serialize, Clone, PartialEq, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Execution {
    pub orchestrator: AgentConfig,
    pub lead: AgentConfig,
    pub max_leads: u8,
    pub max_workers_per_lead: u8,
    pub mode: String,
    pub workers: Vec<AgentConfig>,
    pub backend: String,
}

impl Default for Execution {
    fn default() -> Self {
        Self {
            orchestrator: AgentConfig::codex_default(),
            lead: AgentConfig::codex_default(),
            max_leads: 1,
            max_workers_per_lead: 1,
            mode: "fixed".into(),
            workers: vec![AgentConfig::codex_default()],
            backend: "herdr".into(),
        }
    }
}

impl Execution {
    pub fn is_default(&self) -> bool {
        self.orchestrator.is_codex_default()
            && self.lead.is_codex_default()
            && self.max_leads == 1
            && self.max_workers_per_lead == 1
            && self.mode == "fixed"
            && (self.backend.is_empty() || self.backend == "herdr")
            && self.workers.len() == 1
            && self.workers[0].is_codex_default()
    }

    pub fn summary_label(&self) -> Option<String> {
        if self.is_default() {
            return None;
        }
        let mode = match self.mode.as_str() {
            "priority" => t("우선순위"),
            "usage" => t("잔여량 우선"),
            _ => t("고정"),
        };
        let agents: Vec<&str> = self
            .workers
            .iter()
            .map(|w| agent_display(&w.agent))
            .collect();
        let mut label = if self.orchestrator.agent == "gemini" {
            i18n::format("오케스트레이터 Gemini · {}", &[&mode])
        } else {
            mode.to_owned()
        };
        if !agents.is_empty() {
            label.push_str(&format!(" · {}", agents.join(" / ")));
        }
        if !self.lead.is_codex_default() || self.max_leads != 1 || self.max_workers_per_lead != 1 {
            label.push_str(&i18n::format(
                " · 리드 {} 최대 {} · 리드당 워커 최대 {}",
                &[
                    &agent_display(&self.lead.agent),
                    &self.max_leads,
                    &self.max_workers_per_lead,
                ],
            ));
        }
        Some(label)
    }
}

pub fn agent_display(agent: &str) -> &str {
    match agent {
        "codex" => "Codex",
        "gemini" => "Gemini",
        other => other,
    }
}

#[derive(Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentsResponse {
    #[serde(default)]
    pub agents: Vec<AgentCatalog>,
}

impl AgentsResponse {
    pub fn find(&self, agent: &str) -> Option<&AgentCatalog> {
        self.agents.iter().find(|item| item.agent == agent)
    }
}

#[derive(Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AgentCatalog {
    pub agent: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub models: Vec<CatalogModel>,
    #[serde(default)]
    pub remaining: Option<u8>,
    #[serde(default)]
    pub reset_at: Option<i64>,
}

#[derive(Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub efforts: Vec<String>,
}

pub const MAX_WORKERS: usize = 8;
pub const FALLBACK_GEMINI_MODEL: &str = "gemini-4-neon-high";

pub fn is_gemini_model_id(id: &str) -> bool {
    id.trim().to_ascii_lowercase().starts_with("gemini")
}

pub fn default_gemini_model(catalog: Option<&AgentCatalog>) -> String {
    if let Some(cat) = catalog {
        let gemini_models = cat.models.iter().filter(|m| is_gemini_model_id(&m.id));
        if let Some(exact) = gemini_models
            .clone()
            .find(|m| m.id.eq_ignore_ascii_case(FALLBACK_GEMINI_MODEL))
        {
            return exact.id.clone();
        }
        if let Some(neon_high) = gemini_models.clone().find(|m| {
            let id = m.id.to_ascii_lowercase();
            let name = m.name.to_ascii_lowercase();
            (id.contains("neon") && id.contains("high"))
                || (name.contains("neon") && name.contains("high"))
        }) {
            return neon_high.id.clone();
        }
        if let Some(first) = gemini_models.into_iter().next() {
            return first.id.clone();
        }
    }
    FALLBACK_GEMINI_MODEL.to_owned()
}

#[derive(Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root: String,
    pub origin: String,
    pub thread_name: String,
    pub thread_id: String,
    #[serde(default)]
    pub execution: Option<Execution>,
}

impl Project {
    pub fn same_workspace(&self, p: &Self) -> bool {
        self.id == p.id
            && self.root == p.root
            && self.thread_id == p.thread_id
            && self.origin == p.origin
    }
}

pub fn local_origin(origin: &str) -> bool {
    let Some(port) = origin
        .strip_prefix("http://localhost:")
        .or_else(|| origin.strip_prefix("http://127.0.0.1:"))
    else {
        return false;
    };
    port.parse::<u16>()
        .is_ok_and(|n| n >= 1024 && !matches!(n, 4310 | 4311) && port == n.to_string())
}

pub fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['?', '#', '\\', '\u{feff}'])
        && !path.chars().any(|c| c.is_control() || c.is_whitespace())
}

type Properties = BTreeMap<String, String>;
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

pub const MAX_TARGETS: usize = 20;

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ElementTarget {
    pub path: String,
    pub viewport: Size,
    rect: Rect,
    selector: String,
    tag: String,
    role: String,
    label: String,
    context: String,
    attributes: Properties,
    styles: Properties,
    placeholder: Properties,
    components: Vec<String>,
}

impl ElementTarget {
    fn parse(value: Value) -> Result<Self, &'static str> {
        // Serde also accepts positional arrays for structs. Only accept named objects.
        if !value["viewport"].is_object() || !value["rect"].is_object() {
            return Err("invalid target geometry");
        }
        let target: Self = serde_json::from_value(value).map_err(|_| "invalid target")?;
        target.valid().then_some(target).ok_or("invalid target")
    }

    fn valid(&self) -> bool {
        valid_path(&self.path)
            && [
                self.viewport.width,
                self.viewport.height,
                self.rect.width,
                self.rect.height,
            ]
            .iter()
            .all(|n| *n >= 0.)
            && self.attributes.keys().all(|key| {
                !matches!(
                    key.to_ascii_lowercase().as_str(),
                    "value" | "cookie" | "authorization" | "password" | "token"
                )
            })
    }

    pub fn title(&self) -> String {
        let name = [&self.label, &self.role, &self.tag, &self.selector]
            .into_iter()
            .map(String::as_str)
            .find(|s| !s.trim().is_empty())
            .unwrap_or(t("요소"));
        [
            if self.context == "대화상자" {
                t("대화상자")
            } else {
                self.context.as_str()
            },
            name,
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" › ")
    }
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(try_from = "Value")]
pub struct Target {
    #[serde(flatten)]
    pub first: ElementTarget,
    #[serde(rename = "additionalTargets", skip_serializing_if = "Vec::is_empty")]
    additional: Vec<ElementTarget>,
}

// Both frame messages and API responses must describe one flat group on a single page.
impl TryFrom<Value> for Target {
    type Error = &'static str;

    fn try_from(mut value: Value) -> Result<Self, Self::Error> {
        let extras = value
            .as_object_mut()
            .ok_or("invalid target")?
            .remove("additionalTargets");
        let first = ElementTarget::parse(value)?;
        let additional = match extras {
            None => Vec::new(),
            Some(Value::Array(nodes)) if (1..MAX_TARGETS).contains(&nodes.len()) => nodes
                .into_iter()
                .map(ElementTarget::parse)
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("invalid additionalTargets"),
        };
        if additional.iter().any(|node| node.path != first.path) {
            return Err("target paths differ");
        }
        Ok(Self { first, additional })
    }
}

impl Target {
    pub fn elements(&self) -> impl Iterator<Item = &ElementTarget> {
        std::iter::once(&self.first).chain(&self.additional)
    }

    pub fn count(&self) -> usize {
        1 + self.additional.len()
    }

    pub fn title(&self) -> String {
        if self.additional.is_empty() {
            self.first.title()
        } else {
            i18n::format("요소 {}개 · {}", &[&self.count(), &self.first.title()])
        }
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Dispatched,
    InProgress,
    NeedsInput,
    Verifying,
    Cancelling,
    Cancelled,
    Failed,
    Uncertain,
    ReviewRequired,
    Resolved,
}

impl Status {
    pub fn card_note(self, events: &[TaskEvent]) -> Option<&'static str> {
        // 회신에는 임의의 로그가 들어올 수 있어 카드에는 알려진 사유만 표시한다.
        let reason = events
            .last()
            .filter(|event| event.status == self)
            .map_or("", |event| event.message.as_str());
        Some(match self {
            Self::Dispatched => t("연결된 대화에서 작업 시작 회신을 기다리고 있습니다."),
            Self::Uncertain if reason.contains("90초") => {
                t("90초 동안 시작 회신이 없습니다. 연결된 대화에서 접수 여부를 확인하세요.")
            }
            Self::Uncertain if reason.contains("전달 명령") => {
                t("전달 명령에 실패했습니다. 연결된 대화에서 접수 여부를 확인하세요.")
            }
            Self::Uncertain if reason.contains("Codex 대화 자동 재개에 실패했습니다.") => {
                t("Codex 대화 자동 재개에 실패했습니다. 기존 대화에서 접수 여부를 확인하세요.")
            }
            Self::Uncertain => {
                t("연결된 대화에서 접수 여부를 확인하세요. 자동으로 다시 보내지 않습니다.")
            }
            Self::Failed if reason.contains("전달을 취소") => {
                t("미접수를 확인해 전달을 취소했습니다.")
            }
            Self::Failed if reason.contains("연결 대화가 변경") => {
                t("연결 대화가 변경되어 전달하지 못했습니다. 새 작업을 추가하세요.")
            }
            Self::Failed if reason.contains("저장소 경로") => {
                t("저장소 경로를 확인할 수 없습니다.")
            }
            Self::Failed if reason.contains("워커 요청 파일") => {
                t("워커 요청 파일을 저장하지 못했습니다.")
            }
            Self::Failed if reason.contains("데몬 버전") => {
                t("Codex 데몬 버전을 확인하세요. 정식 0.x.y 버전 중 0.179.0 이상이 필요합니다.")
            }
            Self::Failed if reason.contains("격리 확인 실패") => {
                t("워커의 읽기 전용 격리 조건을 확인하지 못했습니다.")
            }
            Self::Failed if reason.contains("데몬 연결 실패") => {
                t("워커가 로컬 Codex 데몬에 연결하지 못했습니다.")
            }
            Self::Failed if reason.contains("데몬 작업") => {
                t("데몬 작업에 실패했습니다. 연결과 격리 조건, 원본 및 제안 형식을 확인하세요.")
            }
            Self::Failed => t("작업에 실패했습니다. 작업 기록에서 사유를 확인하세요."),
            _ => return None,
        })
    }

    pub fn badge(self) -> (&'static str, &'static str) {
        match self {
            Self::Queued => ("queued", t("전달 대기")),
            Self::Dispatched => ("dispatched", t("접수 대기")),
            Self::InProgress => ("in_progress", t("작업 중")),
            Self::NeedsInput => ("needs_input", t("답변 필요")),
            Self::Verifying => ("verifying", t("검증 중")),
            Self::Cancelling => ("cancelling", t("취소 중")),
            Self::Cancelled => ("cancelled", t("취소됨")),
            Self::Failed => ("failed", t("실패")),
            Self::Uncertain => ("uncertain", t("전달 불명")),
            Self::ReviewRequired => ("review_required", t("검토 필요")),
            Self::Resolved => ("resolved", t("완료")),
        }
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskEvent {
    pub id: String,
    pub status: Status,
    pub message: String,
    pub at: u64,
    #[serde(default)]
    pub report_hash: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Passed,
    Failed,
    Skipped,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    pub status: Outcome,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskWorker {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub checks: Vec<Check>,
}

impl TaskWorker {
    pub fn has_content(&self) -> bool {
        !self.agent.is_empty()
            || !self.model.is_empty()
            || !self.reason.is_empty()
            || !self.summary.is_empty()
            || !self.checks.is_empty()
    }

    pub fn label(&self) -> Option<String> {
        let agent = self.agent.trim();
        let model = self.model.trim();
        if agent.is_empty() && model.is_empty() {
            return None;
        }
        if agent.is_empty() {
            return Some(model.to_owned());
        }
        let name = agent_display(agent);
        if model.is_empty() {
            Some(name.to_owned())
        } else {
            Some(format!("{name} · {model}"))
        }
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Annotation {
    pub id: String,
    pub project_id: String,
    pub title: Option<String>,
    pub body: String,
    pub target: Target,
    pub status: Status,
    pub created_at: u64,
    pub events: Vec<TaskEvent>,
    pub files: Vec<String>,
    pub checks: Vec<Check>,
    pub terminal_id: Option<String>,
    #[serde(default)]
    pub worker: Option<TaskWorker>,
    #[serde(default)]
    pub workflow_version: Option<u32>,
    #[serde(default)]
    pub round: Option<u64>,
}

impl Annotation {
    pub fn can_cancel(&self) -> bool {
        self.workflow_version == Some(3)
            && match self.status {
                Status::Queued | Status::Dispatched => self.terminal_id.is_none(),
                Status::InProgress | Status::Verifying | Status::NeedsInput => true,
                _ => false,
            }
    }
}

#[derive(Default, Deserialize)]
pub struct SelectionProgress {
    pub count: usize,
    #[serde(default)]
    pub preview: bool,
    #[serde(default)]
    pub overflow: bool,
    #[serde(default)]
    pub invalid: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Reply {
    Ready,
    Cancel,
    Path { path: String },
    Pin { id: String },
    Missing { ids: Vec<String> },
    Selection(SelectionProgress),
    Selected { target: Box<Target> },
}

pub fn parse_reply(data: &str, session: &str) -> Option<Reply> {
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    if session.is_empty() || v.get("session")? != session || v.get("channel")? != "ainteractive" {
        return None;
    }
    let reply = serde_json::from_value(v).ok()?;
    match &reply {
        Reply::Selection(progress) if progress.count > MAX_TARGETS => None,
        Reply::Path { path } if !valid_path(path) => None,
        _ => Some(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn card_note_uses_only_the_latest_matching_reason_without_raw_logs() {
        let events: Vec<TaskEvent> = serde_json::from_value(json!([
            {"id":"1","status":"uncertain","at":1,"message":"전달 후 90초 동안 작업 시작 회신이 없습니다."},
            {"id":"2","status":"uncertain","at":2,"message":"전달 명령에 실패했습니다."},
            {"id":"3","status":"failed","at":3,"message":"Codex 데몬 버전을 확인할 수 없습니다. token=fixture"},
            {"id":"4","status":"failed","at":4,"message":"읽기 전용 워커 격리 확인 실패"},
            {"id":"5","status":"uncertain","at":5,"message":"Codex 대화 자동 재개에 실패했습니다. 기존 대화에서 접수 여부를 확인하세요."}
        ])).unwrap();
        let note = |status: Status, n| status.card_note(&events[..n]).unwrap();
        assert!(note(Status::Dispatched, 0).contains("acknowledge"));
        assert!(note(Status::Uncertain, 1).contains("90 seconds"));
        assert!(note(Status::Uncertain, 2).contains("Delivery failed"));
        assert!(!note(Status::Uncertain, 3).contains("Delivery failed"));
        assert!(note(Status::Failed, 3).contains("0.179.0"));
        assert!(!note(Status::Failed, 3).contains("fixture"));
        assert!(note(Status::Failed, 4).contains("isolation"));
        assert_eq!(
            note(Status::Uncertain, 5),
            "Could not resume Codex. Check the original conversation for receipt."
        );
        assert!(Status::InProgress.card_note(&events).is_none());
    }

    #[test]
    fn checks_session_channel_and_shape() {
        let mut msg = json!({"channel":"ainteractive","session":"s","type":"ready"});
        assert!(matches!(
            parse_reply(&msg.to_string(), "s"),
            Some(Reply::Ready)
        ));
        assert!(parse_reply(&msg.to_string(), "prev").is_none());
        msg["channel"] = json!("other");
        assert!(parse_reply(&msg.to_string(), "s").is_none());
        msg["channel"] = json!("ainteractive");
        msg["type"] = json!("missing");
        msg["ids"] = json!(["a", null]);
        assert!(parse_reply(&msg.to_string(), "s").is_none());
    }

    fn selected() -> Value {
        json!({"channel":"ainteractive","session":"s","type":"selected","target":{
            "path":"/home","viewport":{"width":390.0,"height":844.0},"rect":{"x":1.0,"y":2.0,"width":80.0,"height":24.0},
            "tag":"input","role":"searchbox","label":"검색","selector":"input","attributes":{},
            "styles":{},"context":"전달","placeholder":{},"components":[]
        }})
    }

    #[test]
    fn selection_progress_is_bounded_and_session_scoped() {
        let mut msg = json!({"channel":"ainteractive","session":"s","type":"selection","count":0});
        let Some(Reply::Selection(progress)) = parse_reply(&msg.to_string(), "s") else {
            panic!()
        };
        assert!(!progress.preview && !progress.overflow && !progress.invalid);
        assert!(parse_reply(&msg.to_string(), "old").is_none());
        msg["invalid"] = json!(true);
        assert!(
            matches!(parse_reply(&msg.to_string(), "s"), Some(Reply::Selection(p)) if p.invalid)
        );
        msg["invalid"] = json!(false);
        msg["count"] = json!(20);
        msg["overflow"] = json!(true);
        assert!(
            matches!(parse_reply(&msg.to_string(), "s"), Some(Reply::Selection(p)) if p.overflow && p.count == 20)
        );
        for count in [json!(21), json!(-1), json!(2.5), json!("1"), Value::Null] {
            msg["count"] = count;
            assert!(parse_reply(&msg.to_string(), "s").is_none());
        }
        msg["count"] = json!(1);
        msg["preview"] = json!(true);
        assert!(
            matches!(parse_reply(&msg.to_string(), "s"), Some(Reply::Selection(p)) if p.preview && p.overflow && p.count == 1)
        );
        msg["preview"] = json!("true");
        assert!(parse_reply(&msg.to_string(), "s").is_none());
        msg["preview"] = json!(false);
        msg["overflow"] = json!("true");
        assert!(parse_reply(&msg.to_string(), "s").is_none());
    }

    #[test]
    fn group_roundtrips_without_wrapping_the_first_target() {
        let mut msg = selected();
        let node = msg["target"].clone();
        for count in [1, 2, 20] {
            if count > 1 {
                msg["target"]["additionalTargets"] = json!(vec![node.clone(); count - 1]);
                msg["target"]["additionalTargets"][0]["label"] = json!("두 번째");
            }
            let Some(Reply::Selected { target }) = parse_reply(&msg.to_string(), "s") else {
                panic!()
            };
            assert_eq!(target.count(), count);
            assert_eq!(json!(target), msg["target"]);
            if count > 1 {
                assert_eq!(target.elements().nth(1).unwrap().title(), "전달 › 두 번째");
            }
        }
    }

    #[test]
    fn rejects_invalid_groups_from_frame_and_api() {
        let mut msg = selected();
        let node = msg["target"].clone();
        let mut invalid = vec![
            Value::Null,
            json!([]),
            json!({}),
            json!([{}]),
            json!(vec![node.clone(); 20]),
        ];
        for (key, value) in [
            ("additionalTargets", json!([node])),
            ("path", json!("/different")),
            ("attributes", json!({"Token":"secret"})),
            ("rect", json!([1, 2, 3, 4])),
            ("viewport", json!({"width":1,"height":-2})),
            ("components", Value::Null),
        ] {
            let mut extra = node.clone();
            extra[key] = value;
            invalid.push(json!([node, extra]));
        }
        for extras in invalid {
            msg["target"]["additionalTargets"] = extras;
            assert!(serde_json::from_value::<Target>(msg["target"].clone()).is_err());
            assert!(parse_reply(&msg.to_string(), "s").is_none());
        }
    }

    #[test]
    fn validates_selected_element() {
        let mut msg = selected();
        let Some(Reply::Selected { target }) = parse_reply(&msg.to_string(), "s") else {
            panic!()
        };
        assert_eq!(target.title(), "전달 › 검색");
        for prop in ["value", "Cookie", "PASSWORD", "authorization", "token"] {
            msg["target"]["attributes"] = json!({(prop):"개인 정보"});
            assert!(parse_reply(&msg.to_string(), "s").is_none());
        }
        msg["target"]["attributes"] = json!({});
        for (key, value) in [
            ("path", json!("//host")),
            ("extra", json!(true)),
            ("rect", json!({"x":0,"y":0,"width":-1,"height":1})),
        ] {
            let mut invalid = msg.clone();
            invalid["target"][key] = value;
            assert!(parse_reply(&invalid.to_string(), "s").is_none());
        }
    }

    #[test]
    fn restricts_navigation() {
        for path in [
            "//host",
            "/\\host",
            "https://example.com",
            "/a?q=x",
            "/a#x",
            "/a b",
        ] {
            assert!(!valid_path(path));
        }
        assert!(valid_path("/chat"));
        assert!(local_origin("http://localhost:4312"));
        assert!(local_origin("http://127.0.0.1:4313"));
        for origin in [
            "http://localhost:4310",
            "https://example.com",
            "http://localhost:4312@other",
            "http://localhost:65536",
        ] {
            assert!(!local_origin(origin));
        }
    }

    #[test]
    fn preserves_legacy_projects_and_parses_execution_and_task_worker() {
        let legacy: Project = serde_json::from_value(json!({
            "id": "p1",
            "name": "기존 프로젝트",
            "root": "/repo",
            "origin": "http://localhost:4312",
            "threadName": "대화",
            "threadId": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap();
        assert!(legacy.execution.is_none());

        let configured: Project = serde_json::from_value(json!({
            "id": "p2",
            "name": "신규 프로젝트",
            "root": "/repo",
            "origin": "http://localhost:4312",
            "threadName": "대화",
            "threadId": "00000000-0000-4000-8000-000000000001",
            "execution": {
                "orchestrator": {"agent": "codex", "model": "", "effort": ""},
                "mode": "usage",
                "workers": [
                    {"agent": "codex", "model": "gpt-5.4", "effort": "high"},
                    {"agent": "gemini", "model": "gemini-4-neon-high", "effort": ""}
                ],
                "backend": "herdr"
            }
        }))
        .unwrap();
        let exec = configured.execution.as_ref().unwrap();
        assert_eq!(exec.lead, AgentConfig::codex_default());
        assert_eq!((exec.max_leads, exec.max_workers_per_lead), (1, 1));
        assert!(!exec.is_default());
        assert_eq!(
            exec.summary_label().as_deref(),
            Some("Most quota left · Codex / Gemini")
        );

        let agents: AgentsResponse = serde_json::from_value(json!({
            "agents": [
                {
                    "agent": "codex",
                    "available": true,
                    "models": [{"id": "gpt-5.4", "name": "GPT-5.4", "efforts": ["low", "medium", "high"]}],
                    "remaining": 35,
                    "resetAt": 1_800_000_000
                },
                {
                    "agent": "gemini",
                    "available": true,
                    "models": [
                        {"id": "gemini-3-flash", "name": "Gemini Flash", "efforts": []},
                        {"id": "gemini-4-neon-high", "name": "Gemini Neon (High)", "efforts": []}
                    ],
                    "remaining": null,
                    "resetAt": null
                }
            ]
        }))
        .unwrap();
        assert_eq!(
            default_gemini_model(agents.find("gemini")),
            "gemini-4-neon-high"
        );
        assert_eq!(default_gemini_model(None), "gemini-4-neon-high");
        let polluted = AgentCatalog {
            agent: "gemini".into(),
            available: true,
            models: vec![CatalogModel {
                id: "claude-4-neon-high".into(),
                name: "Claude Neon High".into(),
                efforts: vec![],
            }],
            remaining: None,
            reset_at: None,
        };
        assert_eq!(default_gemini_model(Some(&polluted)), "gemini-4-neon-high");

        let task: Annotation = serde_json::from_value(json!({
            "projectId": "p2",
            "id": "t1",
            "body": "색상 변경",
            "createdAt": 100,
            "events": [{"id": "e1", "status": "in_progress", "message": "시작", "at": 101, "reportHash": "abc"}],
            "status": "review_required",
            "files": ["src/App.tsx"],
            "checks": [{"name": "build", "status": "passed"}],
            "terminalId": "ai-1",
            "workflowVersion": 2,
            "round": 1,
            "worker": {
                "agent": "gemini",
                "model": "gemini-4-neon-high",
                "reason": "잔여량 우선 선택",
                "summary": "버튼 색상을 수정했습니다.",
                "checks": [{"name": "typecheck", "status": "passed"}]
            },
            "target": selected()["target"]
        }))
        .unwrap();
        let worker = task.worker.as_ref().unwrap();
        assert_eq!(
            worker.label().as_deref(),
            Some("Gemini · gemini-4-neon-high")
        );
        assert!(worker.has_content());
    }
}
