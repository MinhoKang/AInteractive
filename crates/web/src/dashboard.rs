use crate::i18n::{self, t};
use crate::{
    AgentsState, api,
    dom::*,
    model::{
        AgentCatalog, AgentConfig, Annotation, Execution, MAX_WORKERS, Project, Status,
        agent_display, default_gemini_model, is_gemini_model_id,
    },
    valid_project, with_app,
};
use serde_json::json;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Element, HtmlDialogElement, HtmlSelectElement};

#[derive(Clone, Debug, PartialEq)]
pub struct ExecForm {
    pub original_execution: Option<Execution>,
    pub orchestrator: AgentConfig,
    pub lead: AgentConfig,
    pub max_leads: u8,
    pub max_workers_per_lead: u8,
    pub mode: String,
    pub workers: Vec<AgentConfig>,
}

impl Default for ExecForm {
    fn default() -> Self {
        Self::from_execution(None)
    }
}

fn normalize(agent: &AgentConfig, gemini: Option<&AgentCatalog>) -> AgentConfig {
    let mut value = agent.clone();
    if value.agent == "gemini" {
        if !is_gemini_model_id(&value.model) {
            value.model = default_gemini_model(gemini);
        }
        value.effort.clear();
    }
    value
}

impl ExecForm {
    pub fn from_execution(original: Option<&Execution>) -> Self {
        let exec = original.cloned().unwrap_or_default();
        let mode = match exec.mode.as_str() {
            "priority" | "usage" => exec.mode.clone(),
            _ => "fixed".into(),
        };
        let mut workers: Vec<AgentConfig> = exec
            .workers
            .iter()
            .take(MAX_WORKERS)
            .filter(|w| matches!(w.agent.as_str(), "codex" | "gemini"))
            .map(|w| normalize(w, None))
            .collect();
        if workers.is_empty() {
            workers.push(AgentConfig::codex_default());
        }
        if mode == "fixed" && workers.len() > 1 {
            workers.truncate(1);
        }
        Self {
            original_execution: original.cloned(),
            lead: normalize(&exec.lead, None),
            max_leads: exec.max_leads,
            max_workers_per_lead: exec.max_workers_per_lead,
            orchestrator: normalize(&exec.orchestrator, None),
            mode,
            workers,
        }
    }

    fn original_agent(&self) -> &str {
        self.original_execution
            .as_ref()
            .map_or("codex", |e| &e.orchestrator.agent)
    }

    fn fixed_agent(&self) -> &'static str {
        match self.workers.first().map(|w| w.agent.as_str()) {
            Some("gemini") => "gemini",
            _ => "codex",
        }
    }

    fn has_duplicates(&self) -> bool {
        if self.mode == "fixed" {
            return false;
        }
        for (i, worker) in self.workers.iter().enumerate() {
            if self.workers[..i].contains(worker) {
                return true;
            }
        }
        false
    }

    pub fn to_execution(&self, gemini_catalog: Option<&AgentCatalog>) -> Execution {
        let count = if self.mode == "fixed" { 1 } else { MAX_WORKERS };
        let mut workers: Vec<_> = self
            .workers
            .iter()
            .take(count)
            .map(|w| normalize(w, gemini_catalog))
            .collect();
        if workers.is_empty() {
            workers.push(AgentConfig::codex_default());
        }
        Execution {
            lead: normalize(&self.lead, gemini_catalog),
            max_leads: self.max_leads,
            max_workers_per_lead: self.max_workers_per_lead,
            orchestrator: normalize(&self.orchestrator, gemini_catalog),
            mode: self.mode.clone(),
            workers,
            backend: "herdr".into(),
        }
    }
}

#[derive(Default)]
pub struct Dashboard {
    original: Option<Project>,
    pub busy: bool,
    pub exec: ExecForm,
    previous_thread: (String, String),
}

pub(crate) fn effort_label(effort: &str) -> String {
    match effort {
        "none" => t("없음 (none)").into(),
        "minimal" => t("최소 (minimal)").into(),
        "low" => t("낮음 (low)").into(),
        "medium" => t("보통 (medium)").into(),
        "high" => t("높음 (high)").into(),
        "xhigh" => t("매우 높음 (xhigh)").into(),
        other => other.to_owned(),
    }
}

fn populate_select(
    el: &HtmlSelectElement,
    default_label: Option<&str>,
    options: &[(String, String)],
    selected: &str,
) {
    el.set_text_content(None);
    let mut has_selected = selected.is_empty() && default_label.is_some();
    if let Some(label) = default_label {
        attr(&add(el, "option", "", label), "value", "");
    }
    for (id, label) in options {
        if id == selected {
            has_selected = true;
        }
        let opt = add(el, "option", "", label);
        attr(&opt, "value", id);
        if id != label {
            attr(&opt, "title", id);
        }
    }
    if !selected.is_empty() && !has_selected {
        let opt = add(el, "option", "", selected);
        attr(&opt, "value", selected);
        attr(&opt, "title", selected);
    }
    el.set_value(selected);
    if selected.is_empty() {
        let _ = el.remove_attribute("title");
    } else {
        attr(el, "title", selected);
    }
}

fn codex_model_options(catalog: Option<&AgentCatalog>) -> Vec<(String, String)> {
    let Some(cat) = catalog else {
        return Vec::new();
    };
    cat.models
        .iter()
        .map(|m| {
            let label = if m.name.is_empty() {
                m.id.clone()
            } else {
                m.name.clone()
            };
            (m.id.clone(), label)
        })
        .collect()
}

fn codex_effort_options(catalog: Option<&AgentCatalog>, model_id: &str) -> Vec<(String, String)> {
    let Some(cat) = catalog else {
        return Vec::new();
    };
    let efforts: Vec<String> = if !model_id.is_empty() {
        if let Some(model) = cat.models.iter().find(|m| m.id == model_id) {
            model.efforts.clone()
        } else {
            Vec::new()
        }
    } else {
        const ORDER: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];
        let mut union = Vec::new();
        for tier in ORDER {
            if cat
                .models
                .iter()
                .any(|m| m.efforts.iter().any(|e| e == tier))
            {
                union.push(tier.to_owned());
            }
        }
        union
    };
    efforts
        .into_iter()
        .map(|e| {
            let label = effort_label(&e);
            (e, label)
        })
        .collect()
}

fn gemini_model_options(catalog: Option<&AgentCatalog>) -> Vec<(String, String)> {
    let Some(cat) = catalog else {
        return Vec::new();
    };
    cat.models
        .iter()
        .filter(|m| is_gemini_model_id(&m.id))
        .map(|m| {
            let label = if m.name.is_empty() {
                m.id.clone()
            } else {
                m.name.clone()
            };
            (m.id.clone(), label)
        })
        .collect()
}

fn agent_default(agent: &str, agents: &AgentsState) -> AgentConfig {
    if agent == "gemini" {
        AgentConfig {
            agent: "gemini".into(),
            model: default_gemini_model(agents.agent("gemini")),
            effort: String::new(),
        }
    } else {
        AgentConfig::codex_default()
    }
}

pub fn settings() -> HtmlDialogElement {
    q("#settings").unchecked_into()
}

impl Dashboard {
    pub fn mount_execution(&mut self, agents: &AgentsState) {
        i18n::mount(&q("#execution-fields"), include_str!("execution.html"));
        limit_options("maxLeads");
        limit_options("maxWorkersPerLead");
        self.sync_catalog(agents);
    }

    pub fn open(
        &mut self,
        projects: &[Project],
        p: Option<&Project>,
        tab: &str,
        agents: &AgentsState,
    ) {
        if self.busy {
            return;
        }
        let register = tab == "register";
        let picker = select("settingsProject");
        picker.set_text_content(None);
        for project in projects {
            attr(
                &add(&picker, "option", "", &project.name),
                "value",
                &project.id,
            );
        }
        if let Some(p) = p {
            picker.set_value(&p.id);
        }
        picker.set_hidden(register || projects.is_empty());
        flag(&settings(), "data-register", register);
        flag(&settings(), "data-global-only", !register && p.is_none());
        q("#settings-title").set_text_content(Some(if register {
            t("프로젝트 등록")
        } else if p.is_some() {
            t("프로젝트 설정")
        } else {
            t("전체 설정")
        }));
        self.edit(p, agents);
        self.tab(if register { "basic" } else { tab });
        if !settings().open() {
            let _ = settings().show_modal();
        }
        if register {
            let _ = input("name").focus();
        }
    }

    pub fn tab(&self, tab: &str) {
        if self.busy {
            return;
        }
        let register = settings().has_attribute("data-register");
        let section = if register && tab == "orchestrator" {
            "basic"
        } else {
            tab
        };
        attr(&settings(), "data-tab", section);
        for key in [
            "basic",
            "orchestrator",
            "lead",
            "workers",
            "limits",
            "global",
        ] {
            let btn = q(&format!("#settings nav [data-action={key}]"));
            attr(&btn, "aria-pressed", &(key == section).to_string());
        }
        hide("#scheduler", section != "global");
        hide("#project-settings", section == "global");
        hide(
            "#refresh-agents",
            matches!(section, "limits" | "global") || (!register && section == "basic"),
        );
        q(".exec-scroll").set_scroll_top(0);
    }

    pub fn list(&self, projects: &[Project]) {
        hide("#intro", !projects.is_empty());
        hide("#projects", projects.is_empty());

        let list = q("#list");
        list.set_text_content(None);
        for p in projects {
            let row = add(&list, "div", "project", "");
            let link = add(&row, "a", "row min-w-0", "");
            attr(&link, "href", &api::project(&p.id));
            icon(&link, "folder", "folder");
            let info = add(&link, "div", "min-w-0", "");
            add(&info, "strong", "truncate", &p.name);
            add(&info, "small", "truncate", &p.origin);
            let agent = p
                .execution
                .as_ref()
                .map_or("Codex", |e| agent_display(&e.orchestrator.agent));
            let role = add(&row, "span", "agent", agent);
            attr(&role, "title", &p.thread_name);
            if let Some(summary) = p.execution.as_ref().and_then(Execution::summary_label) {
                add(&role, "span", "sr-only", &format!(" · {summary}"));
                attr(&role, "title", &format!("{} · {summary}", p.thread_name));
            }
            let count = add(&row, "span", "remaining", "…");
            attr(&count, "id", &format!("remaining-{}", p.id));
            let edit = button(&row, "edit", "sliders", "", false);
            attr(&edit, "title", t("프로젝트 설정"));
            attr(&edit, "aria-label", &i18n::format("{} 설정", &[&p.name]));
            attr(&edit, "data-id", &p.id);
        }
    }

    pub fn recent(projects: &[Project], mut logs: Vec<Annotation>, failed: &[String]) {
        let recent = q("#recent");
        recent.set_text_content(None);
        for project in projects {
            let n = logs
                .iter()
                .filter(|a| a.project_id == project.id && a.status != Status::Resolved)
                .count();
            if let Some(el) = document().get_element_by_id(&format!("remaining-{}", project.id)) {
                el.set_text_content(Some(&if failed.contains(&project.id) {
                    t("확인 불가").to_owned()
                } else {
                    i18n::format("{}건", &[&n])
                }));
            }
        }
        if !failed.is_empty() {
            add(
                &recent,
                "p",
                "",
                t("일부 프로젝트의 작업을 불러오지 못했습니다."),
            );
        } else if logs.is_empty() {
            add(&recent, "p", "", t("작업을 추가하면 여기에 표시됩니다."));
        }
        logs.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        for a in logs.iter().take(4) {
            let Some(p) = projects.iter().find(|p| p.id == a.project_id) else {
                continue;
            };
            let link = add(&recent, "a", "recent", "");
            attr(
                &link,
                "href",
                &format!("{}#{}", api::project(&p.id), api::encode(&a.id)),
            );
            let (state, label) = a.status.badge();
            icon(
                &link,
                if a.status == Status::Resolved {
                    "verified"
                } else {
                    "gauge"
                },
                state,
            );
            add(
                &link,
                "span",
                "truncate",
                a.title.as_deref().unwrap_or(&a.body),
            );
            add(&link, "small", "truncate", &p.name);
            add(&link, "small", state, label);
            add(&link, "small", "when", &date(a.created_at));
        }
    }

    fn edit(&mut self, p: Option<&Project>, agents: &AgentsState) {
        self.previous_thread = Default::default();
        self.original = p.cloned();
        let fields = p.map(|p| [&p.name, &p.origin, &p.root, &p.thread_name, &p.thread_id]);
        for (i, name) in ["name", "origin", "root", "threadName", "threadId"]
            .iter()
            .enumerate()
        {
            input(name).set_value(fields.map_or("", |values| values[i]));
        }
        input("approvalCode").set_value("");
        self.exec = ExecForm::from_execution(p.and_then(|p| p.execution.as_ref()));
        self.form("");
        self.sync_catalog(agents);
    }

    pub fn sync_catalog(&mut self, agents: &AgentsState) {
        if self.original.is_none()
            && self.exec.orchestrator.is_codex_default()
            && settings().has_attribute("data-register")
            && input("threadId").value().is_empty()
            && input("threadName").value().is_empty()
            && !agents.agent("codex").is_some_and(|a| a.available)
            && agents.agent("gemini").is_some_and(|a| a.available)
        {
            self.exec.orchestrator = agent_default("gemini", agents);
        }
        self.render_execution(agents);
    }

    pub fn set_mode(&mut self, mode: &str, agents: &AgentsState) {
        if self.busy || !matches!(mode, "fixed" | "priority" | "usage") {
            return;
        }
        self.exec.mode = mode.to_owned();
        if self.exec.workers.is_empty() {
            self.exec.workers.push(AgentConfig::codex_default());
        }
        self.render_execution(agents);
    }

    pub fn set_fixed_agent(&mut self, agent: &str, agents: &AgentsState) {
        if self.busy || !matches!(agent, "codex" | "gemini") {
            return;
        }
        if self.exec.workers.is_empty() {
            self.exec.workers.push(AgentConfig::codex_default());
        }
        if self.exec.workers[0].agent != agent {
            self.exec.workers[0] = agent_default(agent, agents);
        }
        self.render_execution(agents);
    }

    pub fn add_worker(&mut self, agent: &str, agents: &AgentsState) {
        if self.busy
            || self.exec.mode == "fixed"
            || self.exec.workers.len() >= MAX_WORKERS
            || !matches!(agent, "codex" | "gemini")
        {
            return;
        }
        self.exec.workers.push(agent_default(agent, agents));
        self.render_execution(agents);
    }

    pub fn move_worker(&mut self, idx: usize, up: bool, agents: &AgentsState) {
        if self.busy || self.exec.mode == "fixed" || idx >= self.exec.workers.len() {
            return;
        }
        if up && idx > 0 {
            self.exec.workers.swap(idx - 1, idx);
        } else if !up && idx + 1 < self.exec.workers.len() {
            self.exec.workers.swap(idx, idx + 1);
        } else {
            return;
        }
        self.render_execution(agents);
    }

    pub fn remove_worker(&mut self, idx: usize, agents: &AgentsState) {
        if self.busy
            || self.exec.mode == "fixed"
            || self.exec.workers.len() <= 1
            || idx >= self.exec.workers.len()
        {
            return;
        }
        self.exec.workers.remove(idx);
        self.render_execution(agents);
    }

    pub fn on_change(&mut self, el: &Element, agents: &AgentsState) {
        if self.busy {
            return;
        }
        if let Some(field) = el.get_attribute("data-worker-field")
            && let Some(idx) = el
                .get_attribute("data-idx")
                .and_then(|s| s.parse::<usize>().ok())
            && let Some(worker) = self.exec.workers.get_mut(idx)
            && let Ok(sel) = el.clone().dyn_into::<HtmlSelectElement>()
        {
            match field.as_str() {
                "model" => {
                    worker.model = sel.value();
                    if worker.agent == "gemini" {
                        worker.effort.clear();
                    }
                }
                "effort" if worker.agent == "codex" => {
                    worker.effort = sel.value();
                }
                _ => return,
            }
            self.render_execution(agents);
            return;
        }
        let Some(name) = el.get_attribute("name") else {
            return;
        };
        let Ok(sel) = el.clone().dyn_into::<HtmlSelectElement>() else {
            return;
        };
        match name.as_str() {
            "orchAgent" => {
                let agent = sel.value();
                if agent == self.exec.orchestrator.agent
                    || !matches!(agent.as_str(), "codex" | "gemini")
                {
                    return;
                }
                self.exec.orchestrator = agent_default(&agent, agents);
                for (name, previous) in [
                    ("threadName", &mut self.previous_thread.0),
                    ("threadId", &mut self.previous_thread.1),
                ] {
                    let field = input(name);
                    field.set_value(&std::mem::replace(previous, field.value()));
                }
            }
            "leadAgent" => {
                self.exec.lead = match sel.value().as_str() {
                    "gemini" => AgentConfig::gemini_default(),
                    "codex" => AgentConfig::codex_default(),
                    _ => return,
                }
            }
            "orchModel" | "leadModel" => {
                let config = if name == "orchModel" {
                    &mut self.exec.orchestrator
                } else {
                    &mut self.exec.lead
                };
                config.model = sel.value();
                config.effort.clear();
            }
            "orchEffort" if self.exec.orchestrator.agent == "codex" => {
                self.exec.orchestrator.effort = sel.value()
            }
            "leadEffort" if self.exec.lead.agent == "codex" => self.exec.lead.effort = sel.value(),
            "maxLeads" | "maxWorkersPerLead" => {
                let Some(value) = limit(&sel.value()) else {
                    return;
                };
                if name == "maxLeads" {
                    self.exec.max_leads = value;
                } else {
                    self.exec.max_workers_per_lead = value;
                }
                return;
            }
            _ => return,
        }
        self.render_execution(agents);
    }

    pub fn render_execution(&self, agents: &AgentsState) {
        if document().get_element_by_id("exec-setup").is_none() {
            return;
        }
        disable("#refresh-agents", self.busy || agents.loading);
        q("#refresh-agents span").set_text_content(Some(if agents.loading {
            t("불러오는 중…")
        } else {
            t("새로고침")
        }));
        self.render_agent_status(agents);

        let codex_cat = agents.agent("codex");
        let gemini_cat = agents.agent("gemini");
        let codex_models = codex_model_options(codex_cat);
        let gemini_models = gemini_model_options(gemini_cat);

        let orch = &self.exec.orchestrator;
        let picker = select("orchAgent");
        picker.set_text_content(None);
        for agent in ["codex", "gemini"] {
            let available = agents.agent(agent).is_some_and(|a| a.available);
            let saved = self.original.is_some() && agent == self.exec.original_agent();
            if available || agent == orch.agent || saved {
                let mut label = agent_display(agent).to_owned();
                if !available && agents.data.is_some() {
                    label.push_str(t(" (미연결)"));
                }
                let option = add(&picker, "option", "", &label);
                attr(&option, "value", agent);
                flag(&option, "disabled", !available && !saved);
            }
        }
        picker.set_value(&orch.agent);
        for (key, label) in [("name", "{} 대화 제목"), ("id", "{} 대화 ID")] {
            q(&format!("#thread-{key}-label"))
                .set_text_content(Some(&i18n::format(label, &[&agent_display(&orch.agent)])));
        }

        select("leadAgent").set_value(&self.exec.lead.agent);
        for (prefix, config, model_label, effort_label) in [
            ("orch", orch, t("세션 기본값 (상속)"), t("기본값 (상속)")),
            ("lead", &self.exec.lead, t("Codex 기본값"), t("기본값")),
        ] {
            let gemini = config.agent == "gemini";
            populate_select(
                &select(&format!("{prefix}Model")),
                (!gemini).then_some(model_label),
                if gemini {
                    &gemini_models
                } else {
                    &codex_models
                },
                &config.model,
            );
            let effort = select(&format!("{prefix}Effort"));
            effort.set_disabled(gemini);
            if gemini {
                populate_select(&effort, Some(t("모델에 포함")), &[], "");
            } else {
                populate_select(
                    &effort,
                    Some(effort_label),
                    &codex_effort_options(codex_cat, &config.model),
                    &config.effort,
                );
            }
        }
        select("maxLeads").set_value(&self.exec.max_leads.to_string());
        select("maxWorkersPerLead").set_value(&self.exec.max_workers_per_lead.to_string());

        for mode in ["fixed", "priority", "usage"] {
            attr(
                &q(&format!("[data-action=exec-mode][data-mode={mode}]")),
                "aria-pressed",
                &(self.exec.mode == mode).to_string(),
            );
        }
        let hint = match self.exec.mode.as_str() {
            "priority" => t("설정한 순서대로 사용 가능한 첫 워커를 선택합니다."),
            "usage" => t("남은 사용량(5시간/주간 최소)이 많은 워커를 자동으로 선택합니다."),
            _ => t("선택한 단일 워커로만 실행합니다. (기존 프로젝트 기본값: Codex)"),
        };
        q("#exec-mode-hint").set_text_content(Some(hint));

        let is_fixed = self.exec.mode == "fixed";
        hide("#fixed-picker", !is_fixed);
        hide("#worker-add", is_fixed);
        let count_text = if is_fixed {
            String::new()
        } else {
            format!("{} / {MAX_WORKERS}", self.exec.workers.len())
        };
        q("#worker-count").set_text_content(Some(&count_text));
        if is_fixed {
            let fixed = self.exec.fixed_agent();
            for agent in ["codex", "gemini"] {
                attr(
                    &q(&format!("[data-action=fixed-agent][data-agent={agent}]")),
                    "aria-pressed",
                    &(fixed == agent).to_string(),
                );
            }
        } else {
            let full = self.exec.workers.len() >= MAX_WORKERS;
            for agent in ["codex", "gemini"] {
                disable(
                    &format!("[data-action=add-worker][data-agent={agent}]"),
                    self.busy || full,
                );
            }
        }

        let list = q("#worker-list");
        list.set_text_content(None);
        let visible_count = if is_fixed {
            1.min(self.exec.workers.len())
        } else {
            self.exec.workers.len()
        };
        for (idx, worker) in self.exec.workers.iter().take(visible_count).enumerate() {
            let card = add(&list, "div", "exec-card", "");
            if !is_fixed {
                let head = add(&card, "div", "exec-worker-head", "");
                add(
                    &head,
                    "span",
                    "badge",
                    &i18n::format("{}순위", &[&(idx + 1)]),
                );
                add(&head, "strong", "", agent_display(&worker.agent));
                let actions = add(&head, "div", "exec-worker-actions", "");
                let up = button(&actions, "move-worker", "", "↑", self.busy || idx == 0);
                up.set_class_name("exec-mini");
                attr(&up, "type", "button");
                attr(&up, "title", t("위로 이동"));
                attr(&up, "data-idx", &idx.to_string());
                attr(&up, "data-dir", "up");
                let down = button(
                    &actions,
                    "move-worker",
                    "",
                    "↓",
                    self.busy || idx + 1 >= visible_count,
                );
                down.set_class_name("exec-mini");
                attr(&down, "type", "button");
                attr(&down, "title", t("아래로 이동"));
                attr(&down, "data-idx", &idx.to_string());
                attr(&down, "data-dir", "down");
                let del = button(
                    &actions,
                    "remove-worker",
                    "",
                    t("삭제"),
                    self.busy || visible_count <= 1,
                );
                del.set_class_name("exec-mini");
                attr(&del, "type", "button");
                attr(&del, "data-idx", &idx.to_string());
            }
            if worker.agent == "gemini" {
                let wrap = add(&card, "div", "", "");
                let lbl = add(&wrap, "label", "", t("모델"));
                let sel_el = add(&lbl, "select", "", "");
                attr(&sel_el, "data-worker-field", "model");
                attr(&sel_el, "data-idx", &idx.to_string());
                let sel: HtmlSelectElement = sel_el.unchecked_into();
                let selected = if worker.model.is_empty() || !is_gemini_model_id(&worker.model) {
                    default_gemini_model(gemini_cat)
                } else {
                    worker.model.clone()
                };
                populate_select(&sel, None, &gemini_models, &selected);
                add(
                    &wrap,
                    "small",
                    "exec-note",
                    t("Gemini 모델 ID에 추론 강도가 포함됩니다."),
                );
            } else {
                let grid = add(&card, "div", "exec-grid", "");
                let model_lbl = add(&grid, "label", "", t("모델"));
                let model_el = add(&model_lbl, "select", "", "");
                attr(&model_el, "data-worker-field", "model");
                attr(&model_el, "data-idx", &idx.to_string());
                let model_sel: HtmlSelectElement = model_el.unchecked_into();
                populate_select(
                    &model_sel,
                    Some(t("Codex 기본값")),
                    &codex_models,
                    &worker.model,
                );

                let effort_lbl = add(&grid, "label", "", t("추론 강도"));
                let effort_el = add(&effort_lbl, "select", "", "");
                attr(&effort_el, "data-worker-field", "effort");
                attr(&effort_el, "data-idx", &idx.to_string());
                let effort_sel: HtmlSelectElement = effort_el.unchecked_into();
                populate_select(
                    &effort_sel,
                    Some(t("기본값")),
                    &codex_effort_options(codex_cat, &worker.model),
                    &worker.effort,
                );
            }
        }
        hide("#worker-dup", !self.exec.has_duplicates());
        crate::dropdown::sync("#project-settings");
    }

    fn render_agent_status(&self, agents: &AgentsState) {
        let box_el = q("#agent-status");
        box_el.set_text_content(None);
        if agents.loading && agents.data.is_none() {
            add(
                &box_el,
                "div",
                "exec-status-msg",
                t("에이전트 모델과 잔여 사용량을 확인하는 중…"),
            );
            return;
        }
        if agents.data.is_none() && agents.failed {
            add(
                &box_el,
                "div",
                "exec-status-msg",
                t(
                    "에이전트 상태 확인 불가 (알 수 없음 · 오프라인 상태에서도 프로젝트를 저장할 수 있습니다.)",
                ),
            );
            return;
        }
        for key in ["codex", "gemini"] {
            let chip = add(&box_el, "div", "exec-chip", "");
            let top = add(&chip, "div", "exec-chip-top", "");
            let info = agents.agent(key);
            let avail = info.is_some_and(|a| a.available);
            add(
                &top,
                "span",
                if avail { "exec-dot ok" } else { "exec-dot" },
                "",
            );
            add(&top, "span", "", agent_display(key));
            let state_text = match info {
                Some(a) if a.available => t("연결됨"),
                Some(_) => t("미연결"),
                None => t("확인 불가"),
            };
            add(&top, "small", "ml-auto", state_text);
            let usage = match info.and_then(|a| a.remaining) {
                Some(rem) => {
                    let mut line = i18n::format("잔여 {}%", &[&rem]);
                    if let Some(ts) = info.and_then(|a| a.reset_at)
                        && ts > 0
                    {
                        line.push_str(&i18n::format(" · 초기화 {}", &[&date((ts as u64) * 1000)]));
                    }
                    line
                }
                None => t("잔여량 알 수 없음").to_owned(),
            };
            add(&chip, "small", "", &usage);
        }
        if agents.failed {
            add(
                &box_el,
                "div",
                "exec-status-msg",
                t("최신 상태 새로고침에 실패해 이전 정보를 표시하고 있습니다."),
            );
        }
    }

    fn form(&self, error: &str) {
        let approval = error.starts_with("프로젝트 승인 코드");
        hide("#approval", !approval);
        input("approvalCode").set_disabled(!approval || self.busy);
        for selector in [
            "#execution-fields",
            ".paper .primary",
            "[data-action=reset]",
            "[data-action=close-settings]",
            "select[name=settingsProject]",
        ] {
            disable(selector, self.busy);
        }
        alert(".paper [role=alert]", error);
        crate::dropdown::sync(".settings-head");
        if approval {
            let _ = input("approvalCode").focus();
        }
        q(".paper .primary").set_text_content(Some(if self.busy {
            t("저장 중…")
        } else if self.original.is_some() {
            t("설정 저장")
        } else {
            t("등록 후 열기")
        }));
    }

    pub fn submit(&mut self, projects: &[Project], agents: &AgentsState, generation: u64) {
        if self.busy
            || !settings().open()
            || settings().get_attribute("data-tab").as_deref() == Some("global")
        {
            return;
        }
        for (field, tab) in [
            ("name", "basic"),
            ("origin", "basic"),
            ("root", "basic"),
            ("threadName", "orchestrator"),
            ("threadId", "orchestrator"),
            ("approvalCode", ""),
        ] {
            let el = input(field);
            if !el.check_validity() {
                if !tab.is_empty() {
                    self.tab(tab);
                }
                let _ = el.report_validity();
                return;
            }
        }
        if self.exec.has_duplicates() {
            self.tab("workers");
            self.form(t(
                "같은 에이전트·모델·추론 강도 조합의 워커를 중복 등록할 수 없습니다.",
            ));
            return;
        }
        let original = self.original.as_ref();
        if let Some(saved) = original
            && !projects.contains(saved)
        {
            self.form(t(
                "프로젝트 설정이 변경되었습니다. 다시 열어 최신 내용을 확인하세요.",
            ));
            return;
        }
        let id = original.map(|p| p.id.clone());
        let get = |k| input(k).value().trim().to_owned();
        let mut data = json!({});
        let origin = get("origin");
        let origin = origin.strip_suffix('/').unwrap_or(&origin);
        let name = get("name");
        let root = get("root");
        if original.is_none_or(|p| p.name != name || p.origin != origin || p.root != root) {
            data = json!({"name":name,"origin":origin,"root":root});
        }
        let exec = self.exec.to_execution(agents.agent("gemini"));
        if original
            .is_none_or(|p| p.thread_name != get("threadName") || p.thread_id != get("threadId"))
            || exec.orchestrator.agent != self.exec.original_agent()
        {
            data["threadName"] = json!(get("threadName"));
            data["threadId"] = json!(get("threadId"));
        }
        if original.is_some() || !exec.is_default() {
            data["execution"] = json!(exec);
        }
        let code = input("approvalCode");
        if !code.disabled() {
            data["approvalCode"] = json!(code.value().trim());
            code.set_value("");
        }
        let (method, path) = match &id {
            Some(id) => ("PATCH", api::project(id)),
            None => ("POST", "/projects".to_owned()),
        };
        self.busy = true;
        self.form("");
        self.render_execution(agents);

        spawn_local(async move {
            let result = api::save::<Project>(&path, method, Some(data))
                .await
                .and_then(|p| {
                    if valid_project(&p) && id.as_ref().is_none_or(|id| *id == p.id) {
                        Ok(p)
                    } else {
                        Err(api::INVALID.into())
                    }
                });
            with_app(|app| {
                if app.generation != generation {
                    return;
                }
                match result {
                    Ok(p) => {
                        app.home.busy = false;
                        settings().close();
                        if id.is_none() {
                            let path = api::project(&p.id);
                            app.projects.insert(0, p);
                            app.navigate(&path);
                        } else {
                            if let Some(w) = &mut app.workspace
                                && w.project.id == p.id
                                && w.project.origin == p.origin
                                && w.project.root == p.root
                            {
                                w.project = p.clone();
                            }
                            if let Some(item) = app.projects.iter_mut().find(|item| item.id == p.id)
                            {
                                *item = p;
                            }
                            app.route();
                            app.refresh();
                        }
                    }
                    Err(message) => {
                        app.home.busy = false;
                        app.home.form(&message);
                        app.home.render_execution(&app.agents);
                    }
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_orchestrator_roundtrips_without_changing_lead_or_workers() {
        let mut form = ExecForm::default();
        form.orchestrator = AgentConfig {
            agent: "gemini".into(),
            model: "gemini-4-neon-medium".into(),
            effort: "high".into(),
        };
        let saved = form.to_execution(None);
        assert_eq!(saved.orchestrator.effort, "");
        assert_eq!(saved.lead, AgentConfig::codex_default());
        assert_eq!(saved.workers, vec![AgentConfig::codex_default()]);
        assert_eq!(
            ExecForm::from_execution(Some(&saved)).to_execution(None),
            saved
        );
    }

    #[test]
    fn codex_lead_is_inherited_until_gemini_is_selected() {
        let mut form = ExecForm::default();
        assert!(form.to_execution(None).is_default());
        assert_eq!(form.lead, AgentConfig::codex_default());
        form.lead = AgentConfig::gemini_default();
        let saved = form.to_execution(None);
        assert!(!saved.is_default());
        assert_eq!(
            json!(saved.lead),
            json!({"agent":"gemini","model":"gemini-4-neon-high","effort":""})
        );
        assert_eq!(
            ExecForm::from_execution(Some(&saved)).to_execution(None),
            saved
        );
        form.lead = AgentConfig::codex_default();
        assert!(form.to_execution(None).is_default());
        form.max_leads = 8;
        form.max_workers_per_lead = 4;
        let saved = form.to_execution(None);
        assert!(!saved.is_default());
        assert_eq!(json!(saved)["maxLeads"], 8);
        assert_eq!(json!(saved)["maxWorkersPerLead"], 4);
        assert_eq!(
            ExecForm::from_execution(Some(&saved)).to_execution(None),
            saved
        );
    }

    #[test]
    fn roundtrips_eight_workers_without_truncation_even_offline() {
        let original = Execution {
            orchestrator: AgentConfig {
                agent: "codex".into(),
                model: "gpt-5.4".into(),
                effort: "high".into(),
            },
            mode: "priority".into(),
            workers: vec![
                AgentConfig {
                    agent: "codex".into(),
                    model: "gpt-5.4".into(),
                    effort: "high".into(),
                },
                AgentConfig {
                    agent: "gemini".into(),
                    model: "gemini-4-neon-high".into(),
                    effort: "".into(),
                },
                AgentConfig {
                    agent: "codex".into(),
                    model: "gpt-5.4".into(),
                    effort: "medium".into(),
                },
                AgentConfig {
                    agent: "gemini".into(),
                    model: "gemini-3-flash".into(),
                    effort: "".into(),
                },
                AgentConfig {
                    agent: "codex".into(),
                    model: "gpt-5.3-codex".into(),
                    effort: "low".into(),
                },
                AgentConfig {
                    agent: "gemini".into(),
                    model: "gemini-2.5-pro".into(),
                    effort: "".into(),
                },
                AgentConfig {
                    agent: "codex".into(),
                    model: "".into(),
                    effort: "".into(),
                },
                AgentConfig {
                    agent: "gemini".into(),
                    model: "gemini-4-neon-medium".into(),
                    effort: "".into(),
                },
            ],
            ..Execution::default()
        };
        let form = ExecForm::from_execution(Some(&original));
        assert_eq!(form.workers.len(), 8);
        assert!(!form.has_duplicates());
        assert_eq!(form.to_execution(None), original);
    }

    #[test]
    fn avoids_static_placeholder_options_when_catalog_missing() {
        assert!(codex_model_options(None).is_empty());
        assert!(codex_effort_options(None, "").is_empty());
        assert!(codex_effort_options(None, "gpt-5.4").is_empty());
        assert!(gemini_model_options(None).is_empty());
    }

    #[test]
    fn fixed_mode_resolves_empty_gemini_to_neon_high_and_keeps_single_worker() {
        let input = Execution {
            orchestrator: AgentConfig::codex_default(),
            mode: "fixed".into(),
            workers: vec![AgentConfig {
                agent: "gemini".into(),
                model: String::new(),
                effort: "high".into(),
            }],
            ..Execution::default()
        };
        let form = ExecForm::from_execution(Some(&input));
        let out = form.to_execution(None);
        assert_eq!(out.workers.len(), 1);
        assert_eq!(out.workers[0].agent, "gemini");
        assert_eq!(out.workers[0].model, "gemini-4-neon-high");
        assert_eq!(out.workers[0].effort, "");
    }
}
