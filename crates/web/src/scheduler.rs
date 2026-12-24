use crate::{
    App, api,
    dashboard::effort_label,
    dom::*,
    model::{Project, agent_display},
    with_app,
};
use serde::Deserialize;
use serde_json::json;
use wasm_bindgen_futures::spawn_local;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    max_leads: u8,
    max_workers: u8,
    active_leads: usize,
    active_workers: usize,
    #[serde(default)]
    active: Vec<ActiveJob>,
    resource: Resource,
    queue: Vec<Waiting>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resource {
    ready: bool,
    reason: String,
    cpu_percent: Option<f64>,
    available_mb: Option<f64>,
    pressure: String,
    swap_mb: Option<f64>,
    swap_delta_mb: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    project_id: String,
    annotation_id: String,
    role: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveJob {
    project_id: String,
    annotation_id: String,
    job_id: String,
    role: String,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    status: String,
}

fn project_name<'a>(projects: &'a [Project], id: &'a str) -> &'a str {
    projects.iter().find(|p| p.id == id).map_or(id, |p| &p.name)
}

fn role_label(role: &str) -> &str {
    match role {
        "supervisor" => "감독자",
        "lead" => "리드",
        "worker" => "워커",
        "review" => "검토",
        other => other,
    }
}

impl ActiveJob {
    fn selection(&self) -> String {
        let agent = self.agent.as_deref().unwrap_or_default();
        let model = self.model.as_deref().unwrap_or_default();
        if agent.is_empty() && model.is_empty() {
            return "에이전트·모델 선택 대기".into();
        }
        let model = if !model.is_empty() {
            model
        } else if self.role == "lead" {
            "기본 모델"
        } else {
            "모델 확인 대기"
        };
        let effort = match self.effort.as_deref() {
            Some(value) if !value.is_empty() => effort_label(value),
            _ if agent == "gemini" => "모델에 포함".into(),
            None => "확인 대기".into(),
            _ => "기본값".into(),
        };
        format!("{} · {model} · 추론 강도 {effort}", agent_display(agent))
    }
}

impl Resource {
    fn label(&self) -> String {
        let state = if self.ready {
            "실행 가능"
        } else {
            "실행 대기"
        };
        let mut parts = vec![state.to_owned()];
        if !self.reason.is_empty() {
            parts.push(self.reason.clone());
        }
        if let Some(cpu) = self.cpu_percent {
            parts.push(format!("CPU {cpu:.0}%"));
        }
        if let Some(ram) = self.available_mb {
            parts.push(format!("가용 메모리 {ram:.0}MB"));
        }
        if !self.pressure.is_empty() {
            let pressure = match self.pressure.as_str() {
                "normal" => "정상",
                "warning" => "주의",
                "critical" => "위험",
                "unknown" => "확인 불가",
                other => other,
            };
            parts.push(format!("메모리 압력 {pressure}"));
        }
        if let Some(swap) = self.swap_mb {
            parts.push(format!("스왑 {swap:.0}MB"));
        }
        if let Some(delta) = self.swap_delta_mb {
            parts.push(format!("스왑 변화 {delta:+.0}MB"));
        }
        parts.join(" · ")
    }
}

impl Waiting {
    fn label(&self, projects: &[Project]) -> String {
        let project = project_name(projects, &self.project_id);
        let role = role_label(&self.role);
        format!(
            "{project} · {:.8} · {role} 대기 · {}",
            self.annotation_id, self.reason
        )
    }
}

impl Snapshot {
    fn render_active(&self, projects: &[Project]) {
        let list = q("#scheduler-active");
        flag(&list, "hidden", self.active.is_empty());
        let scroll = list.scroll_top();
        list.set_text_content(None);
        for job in &self.active {
            let row = add(&list, "li", "", "");
            attr(&row, "data-job-id", &job.job_id);
            let project = project_name(projects, &job.project_id);
            let role = role_label(&job.role);
            add(
                &row,
                "strong",
                "",
                &format!("{project} · {role} · {}", job.status),
            );
            add(&row, "div", "", &job.selection());
            let ids = add(
                &row,
                "small",
                "",
                &format!("작업 {:.8} · 실행 {:.8}", job.annotation_id, job.job_id),
            );
            attr(
                &ids,
                "title",
                &format!("작업 {} · 실행 {}", job.annotation_id, job.job_id),
            );
        }
        list.set_scroll_top(scroll);
    }

    fn render(&self, projects: &[Project], saved: bool) {
        let status = format!(
            "전체 리드 {}/{} · 워커 {}/{} · 대기 {}건",
            self.active_leads,
            self.max_leads,
            self.active_workers,
            self.max_workers,
            self.queue.len()
        );
        q("#scheduler-status").set_text_content(Some(&status));
        let resource = q("#scheduler-resource");
        resource.set_text_content(Some(&self.resource.label()));
        flag(&resource, "data-waiting", !self.resource.ready);
        if let Some(el) = document().get_element_by_id("activity") {
            let label = if !self.resource.ready {
                "실행 대기".to_owned()
            } else if self.queue.is_empty() && self.active.is_empty() {
                "실행 현황".to_owned()
            } else {
                status
            };
            el.set_text_content(Some(&label));
            flag(&el, "data-waiting", !self.resource.ready);
            attr(&el, "title", &self.resource.label());
        }
        self.render_active(projects);
        let queue = self
            .queue
            .iter()
            .map(|w| w.label(projects))
            .collect::<Vec<_>>()
            .join("\n");
        q("#scheduler-queue").set_text_content(Some(&queue));
        for (name, n) in [
            ("globalMaxLeads", self.max_leads),
            ("globalMaxWorkers", self.max_workers),
        ] {
            let field = select(name);
            // Polling should update only limits the user hasn't edited.
            if (saved
                || field
                    .get_attribute("data-current")
                    .is_none_or(|old| old == field.value()))
                && field.value() != n.to_string()
            {
                field.set_value(&n.to_string());
                crate::dropdown::sync("#scheduler-form");
            }
            attr(&field, "data-current", &n.to_string());
        }
        disable("#scheduler-form fieldset", false);
        alert("#scheduler-error", "");
    }
}

impl App {
    pub fn mount_scheduler(&mut self) {
        if let Some(host) = document().get_element_by_id("scheduler")
            && document().get_element_by_id("scheduler-status").is_none()
        {
            host.set_inner_html(include_str!("scheduler.html"));
            limit_options("globalMaxLeads");
            limit_options("globalMaxWorkers");
            crate::dropdown::sync("#scheduler-form");
            self.poll_scheduler();
        }
    }

    pub fn poll_scheduler(&mut self) {
        if self.polling
            || self.saving_limits
            || document().hidden()
            || document().get_element_by_id("scheduler-status").is_none()
        {
            return;
        }
        self.polling = true;
        let revision = self.limits_revision;
        spawn_local(async move {
            let result = api::get_once::<Snapshot>("/scheduler").await;
            with_app(|app| {
                app.polling = false;
                if revision != app.limits_revision
                    || document().get_element_by_id("scheduler-status").is_none()
                {
                    return;
                }
                match result {
                    Ok(data) => data.render(&app.projects, false),
                    Err(_) => alert("#scheduler-error", "최신 실행 현황을 불러오지 못했습니다."),
                }
            });
        });
    }

    pub fn save_limits(&mut self) {
        if self.saving_limits {
            return;
        }
        let (Some(leads), Some(workers)) = (
            limit(&select("globalMaxLeads").value()),
            limit(&select("globalMaxWorkers").value()),
        ) else {
            return;
        };
        self.saving_limits = true;
        self.limits_revision += 1;
        disable("#scheduler-form fieldset", true);
        q("#scheduler-result").set_text_content(Some("저장 중…"));
        spawn_local(async move {
            let body = json!({"maxLeads": leads, "maxWorkers": workers});
            let result = api::save::<Snapshot>("/scheduler", "PATCH", Some(body)).await;
            with_app(|app| {
                app.saving_limits = false;
                if document().get_element_by_id("scheduler-status").is_none() {
                    return;
                }
                let message = match result {
                    Ok(data) => {
                        data.render(&app.projects, true);
                        "전체 한도를 저장했습니다.".to_owned()
                    }
                    Err(message) => {
                        disable("#scheduler-form fieldset", false);
                        message
                    }
                };
                q("#scheduler-result").set_text_content(Some(&message));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_selected_models_from_defaults_and_pending_selection() {
        let mut job: ActiveJob = serde_json::from_value(json!({
            "projectId":"project","annotationId":"annotation","jobId":"review",
            "role":"lead","agent":"codex","model":"","effort":"","status":"변경 검토 중"
        }))
        .unwrap();
        assert_eq!(job.selection(), "Codex · 기본 모델 · 추론 강도 기본값");
        job.role = "worker".into();
        job.agent = None;
        assert_eq!(job.selection(), "에이전트·모델 선택 대기");
        job.agent = Some("gemini".into());
        job.model = Some("gemini-4-neon-medium".into());
        assert_eq!(
            job.selection(),
            "Gemini · gemini-4-neon-medium · 추론 강도 모델에 포함"
        );
        assert_eq!(role_label("supervisor"), "감독자");
    }

    #[test]
    fn handles_unavailable_metrics_and_korean_queue_reasons() {
        let state: Snapshot = serde_json::from_value(json!({
            "maxLeads":2,"maxWorkers":3,"activeLeads":1,"activeWorkers":0,
            "resource":{"ready":false,"reason":"메모리 부족","cpuPercent":null,
                "availableMb":540,"pressure":"높음","swapMb":null,"swapDeltaMb":null},
            "queue":[{"projectId":"demo","annotationId":"abcdef12-3456",
                "role":"worker","reason":"전체 워커 한도 대기"}]
        }))
        .unwrap();
        assert_eq!(
            state.resource.label(),
            "실행 대기 · 메모리 부족 · 가용 메모리 540MB · 메모리 압력 높음"
        );
        assert_eq!(
            state.queue[0].label(&[]),
            "demo · abcdef12 · 워커 대기 · 전체 워커 한도 대기"
        );
        assert_eq!(limit("0"), None);
        assert_eq!(limit("1"), Some(1));
        assert_eq!(limit("8"), Some(8));
        assert_eq!(limit("9"), None);
    }
}
