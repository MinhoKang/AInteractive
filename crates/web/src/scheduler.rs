use crate::i18n::{self, t};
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
        "supervisor" => t("감독자"),
        "lead" => t("리드"),
        "worker" => t("워커"),
        "review" => t("검토"),
        other => other,
    }
}

impl ActiveJob {
    fn selection(&self) -> String {
        let agent = self.agent.as_deref().unwrap_or_default();
        let model = self.model.as_deref().unwrap_or_default();
        if agent.is_empty() && model.is_empty() {
            return t("에이전트·모델 선택 대기").into();
        }
        let model = if !model.is_empty() {
            model
        } else if self.role == "lead" {
            t("기본 모델")
        } else {
            t("모델 확인 대기")
        };
        let effort = match self.effort.as_deref() {
            Some(value) if !value.is_empty() => effort_label(value),
            _ if agent == "gemini" => t("모델에 포함").into(),
            None => t("확인 대기").into(),
            _ => t("기본값").into(),
        };
        i18n::format(
            "{} · {} · 추론 강도 {}",
            &[&agent_display(agent), &model, &effort],
        )
    }
}

impl Resource {
    fn label(&self) -> String {
        let state = if self.ready {
            t("실행 가능")
        } else {
            t("실행 대기")
        };
        let mut parts = vec![state.to_owned()];
        if !self.reason.is_empty() {
            parts.push(t(&self.reason).to_owned());
        }
        if let Some(cpu) = self.cpu_percent {
            parts.push(format!("CPU {cpu:.0}%"));
        }
        if let Some(ram) = self.available_mb {
            parts.push(i18n::format("가용 메모리 {}MB", &[&format!("{:.0}", ram)]));
        }
        if !self.pressure.is_empty() {
            let pressure = match self.pressure.as_str() {
                "normal" => t("정상"),
                "warning" => t("주의"),
                "critical" => t("위험"),
                "unknown" => t("확인 불가"),
                other => t(other),
            };
            parts.push(i18n::format("메모리 압력 {}", &[&pressure]));
        }
        if let Some(swap) = self.swap_mb {
            parts.push(i18n::format("스왑 {}MB", &[&format!("{:.0}", swap)]));
        }
        if let Some(delta) = self.swap_delta_mb {
            parts.push(i18n::format("스왑 변화 {}MB", &[&format!("{:+.0}", delta)]));
        }
        parts.join(" · ")
    }
}

impl Waiting {
    fn label(&self, projects: &[Project]) -> String {
        let project = project_name(projects, &self.project_id);
        let role = role_label(&self.role);
        i18n::format(
            "{} · {} · {} 대기 · {}",
            &[
                &project,
                &format!("{:.8}", self.annotation_id),
                &role,
                &t(&self.reason),
            ],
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
                &format!("{project} · {role} · {}", t(&job.status)),
            );
            add(&row, "div", "", &job.selection());
            let ids = add(
                &row,
                "small",
                "",
                &i18n::format(
                    "작업 {} · 실행 {}",
                    &[
                        &format!("{:.8}", job.annotation_id),
                        &format!("{:.8}", job.job_id),
                    ],
                ),
            );
            attr(
                &ids,
                "title",
                &i18n::format("작업 {} · 실행 {}", &[&job.annotation_id, &job.job_id]),
            );
        }
        list.set_scroll_top(scroll);
    }

    fn render(&self, projects: &[Project], saved: bool) {
        let status = i18n::format(
            "전체 리드 {}/{} · 워커 {}/{} · 대기 {}건",
            &[
                &self.active_leads,
                &self.max_leads,
                &self.active_workers,
                &self.max_workers,
                &self.queue.len(),
            ],
        );
        q("#scheduler-status").set_text_content(Some(&status));
        let resource = q("#scheduler-resource");
        resource.set_text_content(Some(&self.resource.label()));
        flag(&resource, "data-waiting", !self.resource.ready);
        if let Some(el) = document().get_element_by_id("activity") {
            let label = if !self.resource.ready {
                t("실행 대기").to_owned()
            } else if self.queue.is_empty() && self.active.is_empty() {
                t("실행 현황").to_owned()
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
            i18n::mount(&host, include_str!("scheduler.html"));
            select("language").set_value(i18n::locale());
            limit_options("globalMaxLeads");
            limit_options("globalMaxWorkers");
            crate::dropdown::sync("#scheduler");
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
                    Err(_) => alert(
                        "#scheduler-error",
                        t("최신 실행 현황을 불러오지 못했습니다."),
                    ),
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
        q("#scheduler-result").set_text_content(Some(t("저장 중…")));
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
                        t("전체 한도를 저장했습니다.").to_owned()
                    }
                    Err(message) => {
                        disable("#scheduler-form fieldset", false);
                        message
                    }
                };
                q("#scheduler-result").set_text_content(Some(t(&message)));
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
        assert_eq!(job.selection(), "Codex · Default model · Effort Default");
        job.role = "worker".into();
        job.agent = None;
        assert_eq!(job.selection(), "Waiting for agent and model");
        job.agent = Some("gemini".into());
        job.model = Some("gemini-4-neon-medium".into());
        assert_eq!(
            job.selection(),
            "Gemini · gemini-4-neon-medium · Effort Set by model"
        );
        assert_eq!(role_label("supervisor"), "Supervisor");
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
            "Waiting · Low memory · 540 MB available · Memory pressure · High"
        );
        assert_eq!(
            state.queue[0].label(&[]),
            "demo · abcdef12 · Worker queued · Global worker limit"
        );
        assert_eq!(limit("0"), None);
        assert_eq!(limit("1"), Some(1));
        assert_eq!(limit("8"), Some(8));
        assert_eq!(limit("9"), None);
    }
}
