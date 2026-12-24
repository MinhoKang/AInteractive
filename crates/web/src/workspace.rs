use crate::i18n::{self, t};
use crate::{api, dom::*, model::*, with_workspace};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{HtmlIFrameElement, MessageEvent, ResizeObserver, Url};

const PRESETS: [(&str, (i32, i32)); 5] = [
    ("fit", (0, 0)),
    ("desktop", (1440, 900)),
    ("laptop", (1366, 768)),
    ("tablet", (768, 1024)),
    ("mobile", (390, 844)),
];

pub struct Draft {
    pub id: String,
    pub target: Target,
    pub replacing: bool,
}

#[derive(Default)]
pub struct Selection {
    pub attach: Option<String>,
    pub progress: SelectionProgress,
    finishing: bool,
}

impl Selection {
    fn can_finish(&self) -> bool {
        !self.finishing && !self.progress.preview && self.progress.count > 0
    }

    fn begin_finish(&mut self) -> bool {
        if !self.can_finish() {
            return false;
        }
        self.finishing = true;
        true
    }

    pub fn finish_label(&self) -> &'static str {
        if self.attach.is_some() {
            t("선택 완료")
        } else {
            t("작업 작성")
        }
    }

    fn commit(self, target: Target) -> Draft {
        Draft {
            replacing: self.attach.is_some(),
            id: self.attach.unwrap_or_else(uuid),
            target,
        }
    }
}

pub struct Workspace {
    pub project: Project,
    frame: HtmlIFrameElement,
    observer: ResizeObserver,
    size: (i32, i32),
    path: String,
    session: String,
    focus: Option<String>,
    pub ready: bool,
    pub selection: Option<Selection>,
    pub draft: Option<Draft>,
    pub active: Option<String>,
    pub filter: &'static str,
    pub missing: Vec<String>,
    pub items: Vec<Annotation>,
    pub loading: bool,
    pub busy: bool,
    pub error: String,
    pub save_error: String,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.observer.disconnect();
        self.frame.set_onload(None);
    }
}

fn clean_path(value: &str) -> Option<String> {
    if !valid_path(value) {
        return None;
    }
    let path = Url::new_with_base(value, "http://localhost")
        .ok()?
        .pathname();
    valid_path(&path).then_some(path)
}

impl Workspace {
    pub fn mount(project: Project) -> Self {
        i18n::mount(&q("#worktools"), include_str!("toolbar.html"));
        i18n::mount(&q("#page"), include_str!("workspace.html"));
        let frame: HtmlIFrameElement = q("iframe").unchecked_into();
        let onload = Closure::<dyn Fn()>::new(|| with_workspace(|w| w.restart())).into_js_value();
        frame.set_onload(Some(onload.unchecked_ref()));
        let resize = Closure::<dyn Fn()>::new(|| with_workspace(|w| w.resize())).into_js_value();
        let observer = ResizeObserver::new(resize.unchecked_ref()).unwrap();
        observer.observe(&q(".stage"));
        let mut w = Self {
            frame,
            observer,
            project,
            size: (0, 0),
            path: "/".into(),
            session: String::new(),
            focus: None,
            ready: false,
            selection: None,
            draft: None,
            active: None,
            filter: "unresolved",
            missing: vec![],
            items: vec![],
            loading: true,
            busy: false,
            error: String::new(),
            save_error: String::new(),
        };
        q(".origin").set_text_content(Some(&w.project.origin));
        w.labels();
        w.resize();
        w.navigate("/");
        w
    }

    pub fn labels(&self) {
        self.frame
            .set_title(&i18n::format("{} 미리보기", &[&self.project.name]));
        let el = q(".panelhead small");
        attr(&el, "title", &self.project.thread_name);
        let agent = self
            .project
            .execution
            .as_ref()
            .map_or("Codex", |e| agent_display(&e.orchestrator.agent));
        el.set_text_content(Some(&format!("{agent} · {}", self.project.thread_name)));
        let exec = self.project.execution.clone().unwrap_or_default();
        let label = |a: &AgentConfig| {
            format!("{} {}", agent_display(&a.agent), a.model)
                .trim()
                .to_owned()
        };
        attr(
            &q("[data-action=models]"),
            "title",
            &i18n::format(
                "오케스트레이터: {}\n리드: {}\n워커: {}",
                &[
                    &label(&exec.orchestrator),
                    &label(&exec.lead),
                    &exec
                        .workers
                        .iter()
                        .map(label)
                        .collect::<Vec<_>>()
                        .join(", "),
                ],
            ),
        );
    }

    fn resize(&self) {
        let stage = q(".stage");
        let (aw, ah) = (stage.client_width(), stage.client_height());
        if aw == 0 || ah == 0 {
            return;
        }
        let (w, h) = self.size;
        let scale = if w == 0 {
            1.0
        } else {
            (aw as f64 / w as f64).min(ah as f64 / h as f64).min(1.)
        };
        input("width").set_value(&if w == 0 { aw } else { w }.to_string());
        input("height").set_value(&if h == 0 { ah } else { h }.to_string());
        q(".zoom").set_text_content(Some(&format!("{}%", (scale * 100.).round())));
        for (action, size) in PRESETS {
            attr(
                &q(&format!("[data-action={action}]")),
                "aria-pressed",
                &(self.size == size).to_string(),
            );
        }
        let dimensions = |s: f64| {
            if w == 0 {
                "width:100%;height:100%".to_owned()
            } else {
                format!("width:{}px;height:{}px", w as f64 * s, h as f64 * s)
            }
        };
        attr(&q(".viewport"), "style", &dimensions(scale));
        attr(
            &self.frame,
            "style",
            &format!("{};transform:scale({scale})", dimensions(1.)),
        );
    }

    pub fn dimensions(&mut self) {
        let (Ok(w @ 240..=4096), Ok(h @ 200..=4096)) = (
            input("width").value().parse::<i32>(),
            input("height").value().parse::<i32>(),
        ) else {
            return;
        };
        self.size = (w, h);
        self.resize();
    }

    pub fn navigate(&mut self, value: &str) -> bool {
        let Some(path) = clean_path(value) else {
            alert(
                "#path-error",
                t("/로 시작하는 경로만 입력하세요. 매개변수는 제외하세요."),
            );
            return false;
        };
        if path.contains(":redacted") {
            alert(
                "#path-error",
                t(
                    "일부 경로가 가려져 이동하거나 새로고침할 수 없습니다. 미리보기에서 직접 해당 화면을 열어 주세요.",
                ),
            );
            self.focus = None;
            return false;
        }
        alert("#path-error", "");
        input("path").set_value(&path);
        self.path = path;
        let src = format!("{}{}", self.project.origin, self.path);
        if self.session.is_empty() {
            self.frame.set_src(&src);
        } else {
            // 명시적인 이동 때만 프레임을 교체해 이전 문서가 새 세션을 받지 않게 한다.
            let next: HtmlIFrameElement = self.frame.clone_node().unwrap().unchecked_into();
            next.set_onload(self.frame.onload().as_ref());
            next.set_src(&src);
            self.frame.set_onload(None);
            q(".viewport").replace_child(&next, &self.frame).unwrap();
            self.frame = next;
        }
        self.restart();
        true
    }

    fn restart(&mut self) {
        self.selection = None;
        self.missing.clear();
        self.ready = false;
        self.session = uuid();
        self.connection(t("연결 중"), "");
        self.handshake();
        let session = self.session.clone();
        let origin = self.project.origin.clone();
        later(4000, move || {
            with_workspace(|w| {
                if w.ready || w.session != session {
                    return;
                }
                spawn_local(async move {
                    let online = api::reachable(&origin).await;
                    with_workspace(|w| {
                        if w.ready || w.session != session {
                            return;
                        }
                        if online {
                            w.connection(t("스크립트 응답 없음"),t("개발용 스크립트가 없는 프로젝트는 ‘Chrome에서 연결’을 눌러 전용 창에서 여세요."));
                        } else {
                            w.connection(
                                t("서버 연결 불가"),
                                t("개발 서버에 연결할 수 없습니다. 실행 상태와 주소를 확인하세요."),
                            );
                        }
                    });
                });
            })
        });
    }

    fn connection(&self, status: &str, error: &str) {
        let el = q(".address [role=status]");
        el.set_class_name(if self.ready { "online" } else { "connection" });
        el.set_text_content(Some(status));
        hide("#preview", self.ready);
        if self.ready {
            hide("#preview-status", true);
        }
        alert("#connection-error", error);
        self.panel(false);
    }

    fn handshake(&self) {
        self.send(json!({"type":"init"}));
        let session = self.session.clone();
        later(600, move || {
            with_workspace(|w| {
                if w.session == session && !w.ready {
                    w.handshake();
                }
            })
        });
    }

    fn send(&self, mut data: Value) {
        let Some(frame) = self.frame.content_window() else {
            return;
        };
        data["channel"] = json!("ainteractive");
        data["session"] = json!(self.session);
        if let Ok(message) = js_sys::JSON::parse(&data.to_string()) {
            let _ = frame.post_message(&message, &self.project.origin);
        }
    }

    pub fn can_finish_selection(&self) -> bool {
        self.ready && self.selection.as_ref().is_some_and(Selection::can_finish)
    }

    pub fn finish_selection(&mut self) {
        if self.ready && self.selection.as_mut().is_some_and(Selection::begin_finish) {
            self.selection_notice();
            self.send(json!({"type":"finishSelection"}));
        }
    }

    pub fn can_reload_app(&self) -> bool {
        self.selection.is_none() && self.draft.is_none() && !self.busy
    }

    pub fn mode(&self) {
        if self.ready {
            self.send(json!({"type":"mode","selecting":self.selection.is_some()}));
        }
    }

    pub fn pins(&self) {
        if !self.ready {
            return;
        }
        let pins = Self::pin_list(&self.items, self.draft.as_ref());
        self.send(json!({"type":"pins","pins":pins,"taskLabel":t("작업 번호"),"limitLabel":t("최대 20개까지 선택할 수 있습니다"),"draftId":self.draft.as_ref().map(|d| &d.id)}));
    }

    fn pin_list(items: &[Annotation], draft: Option<&Draft>) -> Vec<Value> {
        let mut pins: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, a)| json!({"number":i+1,"id":a.id,"target":a.target}))
            .collect();
        if let Some(d) = draft {
            let i = items
                .iter()
                .position(|a| a.id == d.id)
                .unwrap_or(pins.len());
            let pin = json!({"number":i+1,"id":d.id,"target":d.target});
            if i == pins.len() {
                pins.push(pin);
            } else {
                pins[i] = pin;
            }
        }
        pins
    }

    fn focus_target(&mut self, id: &str) {
        let Some(item) = self.items.iter().find(|a| a.id == id) else {
            return;
        };
        let path = item.target.first.path.clone();
        if (path != self.path || path.contains(":redacted")) && !self.navigate(&path) {
            return;
        }
        self.focus = Some(id.to_owned());
        if self.ready {
            self.send(json!({"type":"focus","id":id}));
        }
    }

    pub fn receive(&mut self, e: MessageEvent) {
        let (Some(source), Some(frame)) = (e.source(), self.frame.content_window()) else {
            return;
        };
        if e.origin() != self.project.origin || !js_sys::Object::is(&source, &frame) {
            return;
        }
        let Some(data) = js_sys::JSON::stringify(&e.data())
            .ok()
            .and_then(|s| s.as_string())
        else {
            return;
        };
        let Some(reply) = parse_reply(&data, &self.session) else {
            return;
        };
        match reply {
            Reply::Ready => {
                if self.ready {
                    return;
                }
                self.ready = true;
                self.connection(t("연결됨"), "");
                self.mode();
                self.pins();
                if let Some(id) = &self.focus {
                    self.send(json!({"type":"focus","id":id}));
                }
            }
            Reply::Path { path } => {
                if let Some(path) = clean_path(&path) {
                    input("path").set_value(&path);
                    if self.path != path && self.selection.take().is_some() {
                        self.mode();
                        self.panel(false);
                    }
                    self.path = path;
                }
            }
            _ if !self.ready => {}
            Reply::Missing { ids } => {
                if self.missing != ids {
                    self.missing = ids;
                    self.panel(false);
                }
            }
            Reply::Pin { id } => self.open_pin(&id),
            Reply::Cancel => {
                if self.selection.take().is_some() {
                    self.mode();
                    self.panel(false);
                }
            }
            Reply::Selection(progress) => {
                if let Some(selection) = &mut self.selection {
                    selection.progress = progress;
                    selection.finishing = false;
                    self.selection_notice();
                }
            }
            Reply::Selected { target } => {
                if self.draft.is_some() || clean_path(&target.first.path).is_none() {
                    return;
                }
                let Some(selection) = self.selection.take() else {
                    return;
                };
                self.draft = Some(selection.commit(*target));
                self.mode();
                self.pins();
                self.panel(false);
                q(".panel").set_scroll_top(0);
                if self.draft.as_ref().is_some_and(|d| !d.replacing) {
                    let _ = Self::textarea().focus();
                }
            }
        }
    }

    fn show_panel(&self, visible: bool) {
        attr(
            &q("[data-action=panel]"),
            "aria-pressed",
            &visible.to_string(),
        );
        flag(&q(".workspace"), "data-collapsed", !visible);
    }

    fn open_pin(&mut self, id: &str) {
        if self.selection.is_some() || self.draft.is_some() {
            return;
        }
        if self.items.iter().any(|a| a.id == id) {
            self.show_panel(true);
            self.filter = "all";
            self.active = Some(id.into());
            self.focus_target(id);
            self.panel(true);
        }
    }

    pub fn loaded(&mut self, result: Result<Vec<Annotation>, String>) {
        if !self.loading
            && self.error.is_empty()
            && result.as_ref().is_ok_and(|items| items == &self.items)
        {
            return;
        }
        self.loading = false;
        match result {
            Err(error) => self.error = error,
            Ok(items) => {
                self.error.clear();
                let scroll = items.len() != self.items.len();
                if self.items != items {
                    self.items = items;
                    self.pins();
                    if self.active.is_none() && self.selection.is_none() && self.draft.is_none() {
                        let hash = window().location().hash().unwrap_or_default();
                        if let Some(a) = self
                            .items
                            .iter()
                            .find(|a| hash == format!("#{}", api::encode(&a.id)))
                        {
                            self.open_pin(&a.id.clone());
                            return;
                        }
                    }
                }
                self.panel(scroll);
                return;
            }
        }
        self.panel(false);
    }

    pub fn click(&mut self, action: &str, id: &str, generation: u64) {
        if let Some((_, size)) = PRESETS.iter().find(|(key, _)| *key == action) {
            self.size = *size;
            self.resize();
            return;
        }
        match action {
            "rotate" => {
                let (w, h) = if self.size.0 == 0 {
                    (q(".stage").client_width(), q(".stage").client_height())
                } else {
                    self.size
                };
                self.size = (h.clamp(240, 4096), w.clamp(200, 4096));
                self.resize();
            }
            "panel" => {
                self.show_panel(q(".workspace").has_attribute("data-collapsed"));
            }
            "history" | "checks" => {
                let show = q(&format!("#{action}")).has_attribute("hidden");
                for name in ["history", "checks"] {
                    let open = show && action == name;
                    hide(&format!("#{name}"), !open);
                    attr(
                        &q(&format!("[data-action={name}]")),
                        "aria-expanded",
                        &open.to_string(),
                    );
                }
            }
            "preview" => {
                let id = self.project.id.clone();
                disable("#preview", true);
                alert("#preview-status", t("전용 Chrome 창을 여는 중…"));
                spawn_local(async move {
                    let path = format!("{}/preview", api::project(&id));
                    let result = api::save::<Value>(&path, "POST", None).await;
                    with_workspace(|w| {
                        if w.project.id != id {
                            return;
                        }
                        disable("#preview", false);
                        if w.ready {
                            return;
                        }
                        let message = match &result {
                            Ok(_) => t(
                                "새 Chrome 창에서 로그인한 뒤 ‘작업 추가’을 눌러 요소를 선택하세요.",
                            ),
                            Err(e) if e == "경로를 찾을 수 없습니다." => t(
                                "실행 중인 서버는 이전 버전입니다. AInteractive 폴더에서 AInteractive.command를 열거나 서버를 재시작하세요.",
                            ),
                            Err(e) => e,
                        };
                        alert("#preview-status", message);
                    });
                });
            }
            "reload" => {
                self.navigate(&self.path.clone());
            }
            "reload-app" => {
                if self.can_reload_app() {
                    let _ = window().location().reload();
                }
            }
            "browse" => {
                self.selection = None;
                self.mode();
                self.panel(false);
            }
            "select" | "attach" => {
                if !self.ready
                    || self.selection.is_some()
                    || self.draft.is_some()
                    || (action == "attach" && (self.busy || !self.items.iter().any(|a| a.id == id)))
                {
                    return;
                }
                self.show_panel(true);
                self.selection = Some(Selection {
                    attach: (action == "attach").then(|| id.to_owned()),
                    ..Selection::default()
                });
                self.mode();
                self.panel(false);
                q(".panel").set_scroll_top(0);
            }
            "finish-selection" => self.finish_selection(),
            "focus" => self.focus_target(id),
            "cancel" => self.cancel(),
            "summary" => {
                self.active = (self.active.as_deref() != Some(id)).then(|| id.to_owned());
                if self.active.is_some()
                    && self.draft.is_none()
                    && self.selection.is_none()
                    && self
                        .items
                        .iter()
                        .any(|a| a.id == id && a.target.first.path == self.path)
                {
                    self.focus_target(id);
                }
                self.panel(true);
            }
            "unresolved" | "resolved" | "all" => {
                self.filter = match action {
                    "resolved" => "resolved",
                    "all" => "all",
                    _ => "unresolved",
                };
                self.panel(true);
            }
            _ => self.action(action, id, generation),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_is_only_a_preview_and_retained_pending_targets_can_finish_once() {
        let mut selection = Selection::default();
        assert_eq!(selection.finish_label(), "Write task");
        assert!(!selection.begin_finish());
        selection.progress.count = 3;
        selection.progress.preview = true;
        assert!(!selection.begin_finish());
        selection.progress = SelectionProgress {
            count: 1,
            overflow: true,
            ..Default::default()
        };
        assert!(selection.begin_finish());
        assert!(!selection.begin_finish());
    }

    #[test]
    fn reattaching_can_finish_after_an_empty_drag_keeps_previous_targets() {
        let mut selection = Selection {
            attach: Some("id".into()),
            ..Default::default()
        };
        assert_eq!(selection.finish_label(), "Finish selection");
        selection.progress.invalid = true;
        assert!(!selection.begin_finish());
        selection.progress.count = 2;
        assert!(selection.begin_finish());
    }

    #[test]
    fn pin_numbers_survive_reselection_and_save_races() {
        let sample = json!({
            "projectId":"p","id":"first","body":"수정","createdAt":10,
            "events":[{"id":"start","message":"시작","status":"in_progress","at":12}],
            "status":"review_required","files":["src/main.tsx"],"checks":[{"name":"동작","status":"passed"}],
            "target":{
                "path":"/home","viewport":{"width":390,"height":844},"rect":{"x":1,"y":2,"width":80,"height":24},
                "tag":"button","role":"button","label":"보내기","selector":"button","attributes":{"disabled":"true"},
                "styles":{},"context":"메시지 전달","placeholder":{},"components":[]
            }
        });
        let items: Vec<Annotation> = serde_json::from_value(json!([sample])).unwrap();
        assert_eq!(items[0].status.badge().1, "Ready for review");
        assert!(
            Workspace::pin_list(&items, None)[0]["target"]
                .get("additionalTargets")
                .is_none()
        );
        let mut group = json!(items[0].target);
        group["path"] = json!("/archive");
        let mut second = group.clone();
        second["label"] = json!("취소");
        group["additionalTargets"] = json!([second]);
        let selection = Selection {
            attach: Some("first".into()),
            ..Selection::default()
        };
        let mut draft = selection.commit(serde_json::from_value(group.clone()).unwrap());
        assert!(draft.replacing);
        let retarget = Workspace::pin_list(&items, Some(&draft));
        assert_eq!(retarget.len(), 1);
        assert_eq!(retarget[0]["id"], "first");
        assert_eq!(retarget[0]["number"], 1);
        assert_eq!(retarget[0]["target"], group);
        assert_eq!(
            Workspace::pin_list(&items, None)[0]["target"]["path"],
            "/home"
        );
        draft.replacing = false;
        assert_eq!(Workspace::pin_list(&items, Some(&draft)).len(), 1);
        draft.id = "second".into();
        let pins = Workspace::pin_list(&items, Some(&draft));
        assert_eq!(pins.len(), 2);
        assert_eq!(pins[1]["number"], 2);
        assert_eq!(pins[1]["target"], group);
        let mut saved = items;
        saved[0].target = draft.target;
        assert_eq!(Workspace::pin_list(&saved, None), retarget);
    }
}
