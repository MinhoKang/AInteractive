mod i18n;
mod messages;
use i18n::t;
mod api;
mod dashboard;
mod dom;
mod dropdown;
mod model;
mod panel;
mod scheduler;
mod workspace;

use dashboard::{Dashboard, settings};
use dom::*;
use model::{AgentCatalog, AgentsResponse, Project, local_origin};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Element, Event, EventSource, HtmlSelectElement, KeyboardEvent, MouseEvent};
use workspace::Workspace;

#[derive(Default)]
pub struct AgentsState {
    pub requested: bool,
    pub loading: bool,
    pub failed: bool,
    pub data: Option<AgentsResponse>,
}

impl AgentsState {
    pub fn agent(&self, name: &str) -> Option<&AgentCatalog> {
        self.data.as_ref().and_then(|d| d.find(name))
    }
}

#[derive(Default)]
struct App {
    projects: Vec<Project>,
    loaded: bool,
    home: Dashboard,
    agents: AgentsState,
    workspace: Option<Workspace>,
    generation: u64,
    comments_request: u64,
    refreshing: bool,
    pending: bool,
    checking: bool,
    polling: bool,
    saving_limits: bool,
    limits_revision: u64,
    project_error: String,
    health_error: String,
    events: Option<EventSource>,
}

thread_local! {
    static APP:RefCell<App>=RefCell::new(App::default());
}

fn with_app(f: impl FnOnce(&mut App)) {
    APP.with_borrow_mut(f);
}

fn with_workspace(f: impl FnOnce(&mut Workspace)) {
    with_app(|app| {
        if let Some(w) = &mut app.workspace {
            f(w)
        }
    });
}

fn valid_project(p: &Project) -> bool {
    !p.id.is_empty()
        && !matches!(p.id.as_str(), "." | "..")
        && local_origin(&p.origin)
        && window()
            .location()
            .origin()
            .is_ok_and(|origin| origin != p.origin)
}

impl App {
    fn error(&self) {
        let error = if self.project_error.is_empty() {
            &self.health_error
        } else {
            &self.project_error
        };
        q(".error span").set_text_content(Some(t(error)));
        hide(".error", error.is_empty());
    }

    fn health(&mut self) {
        if self.checking {
            return;
        }
        self.checking = true;
        spawn_local(async {
            let result = api::get::<api::Health>("/health").await;
            with_app(|app| {
                app.checking = false;
                for key in ["codex", "herdr"] {
                    let online = result
                        .as_ref()
                        .map(|h| if key == "codex" { h.codex } else { h.herdr });
                    q(&format!("#{key}")).set_class_name(if matches!(online, Ok(true)) {
                        "online"
                    } else {
                        ""
                    });
                    let label = match online {
                        Ok(true) => t("연결됨"),
                        Ok(false) => t("미연결"),
                        Err(_) => t("확인 불가"),
                    };
                    q(&format!("#{key} small")).set_text_content(Some(label));
                    q(&format!("#scheduler-{key}")).set_text_content(Some(label));
                }
                app.health_error = result.err().unwrap_or_default();
                app.error();
            });
        });
    }

    fn ensure_agents(&mut self) {
        if !self.agents.requested {
            self.fetch_agents();
        }
    }

    fn fetch_agents(&mut self) {
        if self.agents.loading {
            return;
        }
        self.agents.requested = true;
        self.agents.loading = true;
        self.home.render_execution(&self.agents);
        spawn_local(async {
            let result = api::get_once::<AgentsResponse>("/agents").await;
            with_app(|app| {
                app.agents.loading = false;
                match result {
                    Ok(data) => {
                        app.agents.data = Some(data);
                        app.agents.failed = false;
                    }
                    Err(_) => {
                        app.agents.failed = true;
                    }
                }
                app.home.sync_catalog(&app.agents);
            });
        });
    }

    fn refresh(&mut self) {
        self.health();
        if self.refreshing {
            self.pending = true;
            return;
        }
        self.refreshing = true;
        let generation = self.generation;
        spawn_local(async move {
            let result = api::get::<Vec<Project>>("/projects")
                .await
                .and_then(|list| {
                    if list.iter().all(valid_project) {
                        Ok(list)
                    } else {
                        Err(api::INVALID.into())
                    }
                });
            with_app(|app| {
                app.refreshing = false;
                if generation == app.generation {
                    match result {
                        Ok(list) => {
                            app.project_error.clear();
                            let changed = !app.loaded || app.projects != list;
                            app.projects = list;
                            app.loaded = true;
                            if changed {
                                app.route();
                            } else {
                                app.fetch_comments();
                            }
                        }
                        Err(error) => {
                            app.project_error = error;
                            if !app.loaded {
                                q("#page").set_text_content(None);
                            } else {
                                app.fetch_comments();
                            }
                        }
                    }
                    app.error();
                }
                if app.pending || generation != app.generation {
                    app.pending = false;
                    app.refresh();
                }
            });
        });
    }

    fn fetch_comments(&mut self) {
        self.comments_request += 1;
        let request = self.comments_request;
        if let Some(w) = &self.workspace {
            let project = w.project.id.clone();
            spawn_local(async move {
                let result = api::comments(&project).await;
                with_app(|app| {
                    if request == app.comments_request
                        && let Some(w) = &mut app.workspace
                    {
                        w.loaded(result);
                    }
                });
            });
        } else if window().location().pathname().as_deref() == Ok("/") {
            let ids: Vec<_> = self.projects.iter().map(|p| p.id.clone()).collect();
            spawn_local(async move {
                let mut logs = Vec::new();
                let mut failed = Vec::new();
                for id in ids {
                    if APP.with_borrow(|app| app.comments_request != request) {
                        return;
                    }
                    match api::comments(&id).await {
                        Ok(mut items) => logs.append(&mut items),
                        Err(_) => failed.push(id),
                    }
                }
                with_app(|app| {
                    if request == app.comments_request {
                        Dashboard::recent(&app.projects, logs, &failed);
                    }
                });
            });
        }
    }

    fn navigate(&mut self, path: &str) {
        if window()
            .history()
            .unwrap()
            .push_state_with_url(&JsValue::NULL, "", Some(path))
            .is_ok()
        {
            if self.loaded {
                self.route();
            }
            self.refresh();
        }
    }

    fn route(&mut self) {
        let path = window().location().pathname().unwrap_or_default();
        let project = self
            .projects
            .iter()
            .find(|p| api::project(&p.id) == path.trim_end_matches('/'))
            .cloned();
        let switcher: HtmlSelectElement = q("header select").unchecked_into();
        switcher.set_hidden(project.is_none());
        if let Some(p) = project {
            switcher.set_text_content(None);
            attr(
                &add(&switcher, "option", "", t("모든 프로젝트")),
                "value",
                "",
            );
            for item in &self.projects {
                attr(&add(&switcher, "option", "", &item.name), "value", &item.id);
            }
            switcher.set_value(&p.id);
            if let Some(w) = &mut self.workspace
                && w.project.same_workspace(&p)
            {
                w.project = p;
                w.labels();
            } else {
                self.generation += 1;
                settings().close();
                self.home = Dashboard::default();
                self.workspace = None;
                self.workspace = Some(Workspace::mount(p));
            }
        } else {
            self.workspace = None;
            q("#worktools").set_text_content(None);
            if path == "/" {
                if document().get_element_by_id("projects").is_none() {
                    self.generation += 1;
                    settings().close();
                    self.home = Dashboard::default();
                    i18n::mount(&q("#page"), include_str!("dashboard.html"));
                    self.ensure_agents();
                }
                self.home.list(&self.projects);
            } else {
                self.generation += 1;
                i18n::mount(
                    &q("#page"),
                    r#"<a class="m-auto" href="/">프로젝트를 찾을 수 없습니다. 홈으로 이동</a>"#,
                );
            }
        }
        dropdown::sync("header");
        self.fetch_comments();
    }

    fn click(&mut self, event: MouseEvent) {
        let Some(el) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        if let Some(link) = el.closest("a[href]").unwrap() {
            if event.button() == 0
                && !event.ctrl_key()
                && !event.shift_key()
                && !event.alt_key()
                && !event.meta_key()
            {
                event.prevent_default();
                self.navigate(&link.get_attribute("href").unwrap());
            }
            return;
        }
        let Some(btn) = el.closest("button[data-action]:enabled").unwrap() else {
            return;
        };
        let id = btn
            .closest("[data-id]")
            .unwrap()
            .and_then(|node| node.get_attribute("data-id"))
            .unwrap_or_default();
        match btn.get_attribute("data-action").unwrap().as_str() {
            "refresh" => self.refresh(),
            "refresh-agents" => self.fetch_agents(),
            action @ ("register" | "settings" | "models" | "app-settings" | "edit") => {
                let project = match action {
                    "register" => None,
                    "edit" => self.projects.iter().find(|p| p.id == id),
                    _ => self
                        .workspace
                        .as_ref()
                        .map(|w| &w.project)
                        .or(self.projects.first()),
                };
                let tab = match action {
                    "app-settings" => "global",
                    "register" => "register",
                    "settings" => "basic",
                    _ => "orchestrator",
                };
                self.home.open(&self.projects, project, tab, &self.agents);
                self.ensure_agents();
                self.poll_scheduler();
            }
            "close-settings" | "reset" => settings().close(),
            tab @ ("basic" | "orchestrator" | "lead" | "workers" | "limits" | "global") => {
                self.home.tab(tab)
            }
            "exec-mode" => {
                if let Some(mode) = btn.get_attribute("data-mode") {
                    self.home.set_mode(&mode, &self.agents);
                }
            }
            "fixed-agent" => {
                if let Some(agent) = btn.get_attribute("data-agent") {
                    self.home.set_fixed_agent(&agent, &self.agents);
                }
            }
            "add-worker" => {
                if let Some(agent) = btn.get_attribute("data-agent") {
                    self.home.add_worker(&agent, &self.agents);
                }
            }
            "move-worker" => {
                if let Some(idx) = btn
                    .get_attribute("data-idx")
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    let up = btn.get_attribute("data-dir").as_deref() == Some("up");
                    self.home.move_worker(idx, up, &self.agents);
                }
            }
            "remove-worker" => {
                if let Some(idx) = btn
                    .get_attribute("data-idx")
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    self.home.remove_worker(idx, &self.agents);
                }
            }
            action => {
                if let Some(w) = &mut self.workspace {
                    w.click(action, &id, self.generation);
                }
            }
        }
    }

    fn submit(&mut self, form: &str) {
        if form == "scheduler-form" {
            self.save_limits();
        } else if form == "project-settings" {
            self.home
                .submit(&self.projects, &self.agents, self.generation);
        } else if let Some(w) = &mut self.workspace {
            match form {
                "dimensions" => w.dimensions(),
                "address" => {
                    w.navigate(&input("path").value());
                }
                "compose" => w.compose(self.generation),
                _ => {}
            }
        }
    }

    fn key(&mut self, event: KeyboardEvent) {
        if event.default_prevented() || event.is_composing() || event.key_code() == 229 {
            return;
        }
        if settings().open() {
            if self.home.busy && event.key() == "Escape" {
                event.prevent_default();
            }
            return;
        }
        let Some(w) = &mut self.workspace else { return };
        if event.key() == "Escape" {
            w.cancel();
        }
        if event.key() == "Enter"
            && (event.ctrl_key() || event.meta_key())
            && event
                .target()
                .is_some_and(|t| t.is_instance_of::<web_sys::HtmlTextAreaElement>())
        {
            event.prevent_default();
            w.compose(self.generation);
        } else if event.key() == "Enter"
            && w.can_finish_selection()
            && !event.default_prevented()
            && !event.repeat()
            && !event.ctrl_key()
            && !event.meta_key()
            && !event.alt_key()
            && !event.shift_key()
            && !event.target().and_then(|t| t.dyn_into::<Element>().ok()).is_some_and(|el| {
                el.closest("form, input, textarea, select, button, a[href], summary, [contenteditable], [role=button], [role=link], [role=textbox]")
                    .unwrap()
                    .is_some()
            })
        {
            event.prevent_default();
            w.finish_selection();
        }
    }
}

fn connect() {
    let Ok(events) = EventSource::new("/api/events") else {
        later(3000, connect);
        return;
    };
    let refresh = Closure::<dyn Fn()>::new(|| with_app(App::refresh)).into_js_value();
    events.set_onopen(Some(refresh.unchecked_ref()));
    events.set_onmessage(Some(refresh.unchecked_ref()));
    let error = Closure::<dyn Fn()>::new(|| {
        with_app(|app| {
            if app
                .events
                .as_ref()
                .is_some_and(|s| s.ready_state() == EventSource::CLOSED)
            {
                app.events = None;
                later(3000, connect);
            }
        })
    })
    .into_js_value();
    events.set_onerror(Some(error.unchecked_ref()));
    with_app(|app| app.events = Some(events));
}

#[wasm_bindgen(start)]
pub fn start() {
    let win = window();
    i18n::init();
    i18n::mount(&q("#editor"), include_str!("settings.html"));
    with_app(|app| {
        app.home.mount_execution(&app.agents);
        app.mount_scheduler();
    });
    dropdown::install();
    listen(&win, "message", |event| {
        with_workspace(|w| w.receive(event.unchecked_into()))
    });
    listen(&win, "keydown", |e| with_app(|a| a.key(e.unchecked_into())));
    listen(&win, "click", |e| with_app(|a| a.click(e.unchecked_into())));
    listen(&win, "submit", |event: Event| {
        event.prevent_default();
        if let Some(form) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) {
            with_app(|app| app.submit(&form.id()));
        }
    });
    listen(&win, "input", |e| {
        if e.target()
            .is_some_and(|t| t.is_instance_of::<web_sys::HtmlTextAreaElement>())
        {
            with_workspace(|w| w.compose_button());
        }
    });
    listen(&win, "change", |e| {
        let Some(el) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        if let Some(field) = el.dyn_ref::<HtmlSelectElement>()
            && field.name() == "language"
        {
            i18n::change(&field.value());
            with_app(|app| {
                app.home.render_execution(&app.agents);
                if let Some(w) = &app.workspace {
                    w.panel(false);
                    w.pins();
                }
                if app.loaded {
                    app.route();
                }
                app.health();
                app.error();
                app.poll_scheduler();
            });
        } else if el.closest("#exec-setup").ok().flatten().is_some() {
            with_app(|app| app.home.on_change(&el, &app.agents));
        } else if let Some(field) = el.dyn_ref::<HtmlSelectElement>()
            && field.name() == "settingsProject"
        {
            with_app(|app| {
                if let Some(p) = app.projects.iter().find(|p| p.id == field.value()) {
                    let tab = settings().get_attribute("data-tab").unwrap_or_default();
                    app.home.open(&app.projects, Some(p), &tab, &app.agents);
                }
            });
        }
    });
    listen(&q("header select"), "change", |e| {
        let id = e
            .target()
            .unwrap()
            .unchecked_into::<HtmlSelectElement>()
            .value();
        with_app(|app| {
            app.navigate(&if id.is_empty() {
                "/".to_owned()
            } else {
                api::project(&id)
            })
        });
    });
    listen(&win, "popstate", |_| {
        with_app(|app| {
            if app.loaded {
                app.route();
            }
            app.refresh();
        })
    });
    listen(&win, "online", |_| with_app(App::refresh));
    listen(&document(), "visibilitychange", |_| {
        if !document().hidden() {
            with_app(App::refresh)
        }
    });
    let timer = Closure::<dyn Fn()>::new(|| with_app(App::health));
    win.set_interval_with_callback_and_timeout_and_arguments_0(
        timer.as_ref().unchecked_ref(),
        15000,
    )
    .unwrap();
    timer.forget();
    let poll = Closure::<dyn Fn()>::new(|| with_app(App::poll_scheduler));
    win.set_interval_with_callback_and_timeout_and_arguments_0(poll.as_ref().unchecked_ref(), 3000)
        .unwrap();
    poll.forget();
    with_app(App::refresh);
    connect();
}
