use crate::{
    api,
    dom::*,
    model::{Annotation, MAX_TARGETS, Outcome, Status, Target, TaskWorker},
    with_app,
    workspace::Workspace,
};
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;
use web_sys::{Element, HtmlTextAreaElement, ScrollIntoViewOptions, ScrollLogicalPosition};

fn target_list(list: &Element, target: &Target) {
    let scroll = list.scroll_top();
    list.set_text_content(None);
    for element in target.elements() {
        add(list, "li", "", &element.title());
    }
    list.set_scroll_top(scroll);
}

impl Workspace {
    pub fn textarea() -> HtmlTextAreaElement {
        q(".compose textarea").unchecked_into()
    }

    pub fn cancel(&mut self) {
        if self.selection.take().is_some() {
            self.mode();
            self.panel(false);
            return;
        }
        if self.busy {
            return;
        }
        self.draft = None;
        self.save_error.clear();
        Self::textarea().set_value("");
        self.mode();
        self.pins();
        self.panel(false);
    }

    pub fn compose_button(&self) {
        let replacing = self.draft.as_ref().is_some_and(|d| d.replacing);
        disable(
            ".compose .primary",
            self.busy || (!replacing && Self::textarea().value().trim().is_empty()),
        );
        q(".compose .primary span").set_text_content(Some(if self.busy {
            "저장 중…"
        } else if replacing {
            "대상 변경"
        } else {
            "댓글 등록"
        }));
    }

    pub fn compose(&mut self, generation: u64) {
        let Some(d) = &self.draft else { return };
        let (path, method, body) = if d.replacing {
            (
                format!("/annotations/{}", api::encode(&d.id)),
                "PATCH",
                json!({"target":d.target}),
            )
        } else {
            let text = Self::textarea().value();
            let text = text.trim();
            if text.is_empty() || text.encode_utf16().count() > 4000 {
                return;
            }
            (
                api::comments_path(&self.project.id),
                "POST",
                json!({"id":d.id,"target":d.target,"body":text}),
            )
        };
        self.save(generation, d.id.clone(), path, method, Some(body));
    }

    pub fn action(&mut self, action: &str, id: &str, generation: u64) {
        let Some(a) = self.items.iter().find(|a| a.id == id) else {
            return;
        };
        if self.busy {
            return;
        }
        let body = match (action, a.status) {
            ("resolve", Status::ReviewRequired)
            | ("reopen", Status::Resolved)
            | ("retry", Status::Failed) => None,
            ("cancel-delivery", Status::Dispatched | Status::Uncertain)
                if a.terminal_id.is_none() =>
            {
                let Some(event) = a.events.last() else { return };
                if !window().confirm_with_message("Codex 대화에서 이 댓글이 접수되지 않은 것을 확인했나요?\n전달을 취소하면 이번 요청은 더 이상 접수할 수 없습니다. 다시 보내려면 취소 후 재시도를 눌러 주세요.").unwrap_or(false) {return;}
                Some(json!({"confirmed":true,"lastEventId":event.id}))
            }
            _ => return,
        };
        self.save(
            generation,
            id.into(),
            format!("/annotations/{}/{action}", api::encode(id)),
            "POST",
            body,
        );
    }

    fn save(
        &mut self,
        generation: u64,
        id: String,
        path: String,
        method: &'static str,
        body: Option<Value>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.save_error.clear();
        self.panel(false);
        let project = self.project.id.clone();
        let composing = body
            .as_ref()
            .is_some_and(|data| data.get("target").is_some());
        spawn_local(async move {
            let result = api::save::<Annotation>(&path, method, body).await;
            with_app(|app| {
                if app.generation != generation {
                    return;
                }
                let Some(w) = app.workspace.as_mut() else {
                    return;
                };
                match result {
                    Ok(a) if a.project_id == project && a.id == id => {
                        if composing {
                            Self::textarea().set_value("");
                            w.draft = None;
                            w.active = Some(a.id.clone());
                            w.filter = if a.status == Status::Resolved {
                                "resolved"
                            } else {
                                "unresolved"
                            };
                        }
                        if let Some(old) = w.items.iter_mut().find(|item| item.id == a.id) {
                            // 저장 응답보다 SSE로 받은 진행 기록이 더 최신일 수 있다.
                            if old.events.len() <= a.events.len() {
                                *old = a;
                            }
                        } else {
                            w.items.push(a);
                            w.items
                                .sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
                        }
                        if composing {
                            w.pins();
                        }
                    }
                    Ok(_) => w.save_error = api::INVALID.into(),
                    Err(error) => w.save_error = error,
                }
                w.busy = false;
                w.panel(composing);
                app.fetch_comments();
            });
        });
    }

    pub fn selection_notice(&self) {
        hide(".notice", self.selection.is_none());
        disable(
            "[data-action=finish-selection]",
            !self.can_finish_selection(),
        );
        let Some(selection) = &self.selection else {
            return;
        };
        let progress = &selection.progress;
        q("[data-action=finish-selection]").set_text_content(Some(selection.finish_label()));
        q(".notice strong").set_text_content(Some(if selection.attach.is_some() {
            "댓글 대상 재선택"
        } else {
            "댓글 대상 선택"
        }));
        let state = if progress.preview {
            "드래그 중"
        } else {
            "선택"
        };
        q(".notice span").set_text_content(Some(&format!(
            "{} / {MAX_TARGETS}개 {state}",
            progress.count
        )));
        alert(
            ".selection-error",
            if progress.overflow {
                "최대 20개까지 선택할 수 있어요. 범위를 줄여 주세요."
            } else if progress.invalid || (progress.preview && progress.count == 0) {
                "범위 안에 선택할 요소가 없습니다."
            } else {
                ""
            },
        );
    }

    pub fn panel(&self, scroll: bool) {
        disable("[data-action=reload-app]", !self.can_reload_app());
        attr(
            &q(".modes [data-action=browse]"),
            "aria-pressed",
            &self.selection.is_none().to_string(),
        );
        attr(
            &q(".modes [data-action=select]"),
            "aria-pressed",
            &self.selection.is_some().to_string(),
        );
        disable(
            ".modes [data-action=select]",
            !self.ready || self.draft.is_some(),
        );
        self.selection_notice();
        let count = self.items.len();
        let unresolved = self
            .items
            .iter()
            .filter(|a| a.status != Status::Resolved)
            .count();
        q(".panelhead sup").set_text_content(Some(&count.to_string()));
        for (key, n) in [
            ("unresolved", unresolved),
            ("resolved", count - unresolved),
            ("all", count),
        ] {
            let selector = format!(".filters [data-action={key}]");
            attr(
                &q(&selector),
                "aria-pressed",
                &(self.filter == key).to_string(),
            );
            q(&format!("{selector} span")).set_text_content(Some(&n.to_string()));
        }
        hide(".compose", self.draft.is_none());
        if let Some(d) = &self.draft {
            let n = self
                .items
                .iter()
                .position(|a| a.id == d.id)
                .unwrap_or(count)
                + 1;
            q(".compose i").set_text_content(Some(&n.to_string()));
            let target_count = d.target.count();
            let title = if target_count == 1 {
                d.target.title()
            } else {
                format!("선택한 요소 {target_count}개")
            };
            q(".compose strong").set_text_content(Some(&title));
            hide(".compose .targets", target_count == 1);
            let targets = q(".compose .targets");
            if target_count > 1 {
                target_list(&targets, &d.target);
            } else {
                targets.set_text_content(None);
            }
            hide(".compose textarea", d.replacing);
            disable(".compose [title]", self.busy);
            Self::textarea().set_disabled(self.busy);
            q(".compose small").set_text_content(Some(if d.replacing {
                "대상만 변경합니다"
            } else {
                "⌘ / Ctrl + Enter"
            }));
            self.compose_button();
        }
        alert(
            ".panel [role=alert]",
            if self.error.is_empty() {
                &self.save_error
            } else {
                &self.error
            },
        );
        let entries = q(".entries");
        let old_scroll = entries.scroll_top();
        entries.set_text_content(None);
        let mut current = None;
        for (i, a) in self.items.iter().enumerate().rev() {
            if self.filter != "all" && (self.filter == "resolved") != (a.status == Status::Resolved)
            {
                continue;
            }
            let open = self.active.as_ref() == Some(&a.id);
            let lost = self.missing.contains(&a.id);
            let card = add(&entries, "article", if open { "active" } else { "" }, "");
            attr(&card, "data-id", &a.id);
            let summary = button(&card, "summary", "", "", false);
            summary.set_class_name("summary");
            attr(&summary, "aria-expanded", &open.to_string());
            let head = add(&summary, "span", "row", "");
            add(&head, "i", "", &(i + 1).to_string());
            add(&head, "strong", "truncate grow", &a.target.title());
            let (class, name) = a.status.badge();
            add(&head, "span", &format!("badge {class}"), name);
            add(&summary, "span", "body", &a.body);
            if let Some(note) = a.status.card_note(&a.events) {
                add(&summary, "small", &format!("mb-3 {class}"), note);
            }
            let tail = add(&summary, "small", "row flex-wrap", &date(a.created_at));
            if let Some(worker_label) = a.worker.as_ref().and_then(TaskWorker::label) {
                add(&tail, "span", "badge truncate", &worker_label);
            }
            if lost {
                add(&tail, "b", "", "대상 확인 필요");
            }
            icon(&tail, "chevron-down", "ml-auto");
            if open {
                self.detail(&card, a, lost);
                current = Some(card);
            }
        }
        if entries.first_element_child().is_none() {
            self.empty(&entries);
        }
        entries.set_scroll_top(old_scroll);
        if scroll && let Some(card) = current {
            let options = ScrollIntoViewOptions::new();
            options.set_block(ScrollLogicalPosition::Nearest);
            card.scroll_into_view_with_scroll_into_view_options(&options);
        }
    }

    fn empty(&self, entries: &Element) {
        let el = add(entries, "section", "empty", "");
        icon(&el, "message-square-plus", "");
        add(
            &el,
            "h3",
            "",
            if self.loading {
                "불러오는 중…"
            } else if !self.error.is_empty() {
                "댓글을 불러올 수 없습니다"
            } else if self.filter == "resolved" {
                "해결한 댓글이 없습니다"
            } else if !self.items.is_empty() {
                "미해결 댓글이 없습니다"
            } else {
                "첫 댓글을 남겨보세요"
            },
        );
        if !self.loading
            && self.error.is_empty()
            && self.filter != "resolved"
            && self.selection.is_none()
            && self.draft.is_none()
        {
            let p = add(&el, "p", "", "화면에서 바꾸고 싶은 부분을");
            add(&p, "br", "", "");
            p.append_with_str_1("직접 선택해 주세요.").unwrap();
            button(&el, "select", "crosshair", "요소 선택", !self.ready).set_class_name("primary");
        }
    }

    fn detail(&self, card: &Element, a: &Annotation, lost: bool) {
        let el = add(card, "section", "detail", "");
        let v = &a.target.first.viewport;
        add(
            &el,
            "small",
            "",
            &format!(
                "{} · {} × {} · 요소 {}개",
                a.target.first.path,
                v.width,
                v.height,
                a.target.count()
            ),
        );
        target_list(&add(&el, "ol", "targets", ""), &a.target);
        if lost {
            add(
                &el,
                "p",
                "",
                "해당 화면이나 모달을 열어 주세요. 요소가 바뀌었다면 다시 선택하세요.",
            );
        }
        let row = add(&el, "div", "row flex-wrap my-3", "");
        let blocked = !self.ready || self.selection.is_some() || self.draft.is_some();
        button(&row, "focus", "crosshair", "대상 보기", blocked);
        button(&row, "attach", "scan", "재선택", blocked || self.busy);
        if a.status == Status::NeedsInput {
            add(&el, "p", "", "연결된 Codex 대화에서 질문에 답해 주세요.");
        }
        if matches!(a.status, Status::Dispatched | Status::Uncertain) && a.terminal_id.is_none() {
            add(
                &el,
                "p",
                "",
                "연결된 Codex 대화에서 이 댓글이 접수되지 않았는지 확인한 뒤에만 전달을 취소하세요.",
            );
            button(
                &el,
                "cancel-delivery",
                "",
                "미접수 확인 후 전달 취소",
                self.busy || a.events.is_empty(),
            );
        }
        if let Some(worker) = a.worker.as_ref().filter(|w| w.has_content()) {
            add(&el, "h4", "", "실행 워커");
            if let Some(worker_label) = worker.label() {
                let row = add(&el, "div", "row flex-wrap mb-1", "");
                add(&row, "span", "badge", &worker_label);
                if !worker.reason.is_empty() {
                    add(&row, "small", "", &worker.reason);
                }
            } else if !worker.reason.is_empty() {
                add(&el, "small", "mb-1", &worker.reason);
            }
            if !worker.summary.is_empty() {
                add(&el, "p", "mb-1", &worker.summary);
            }
            for check in &worker.checks {
                let row = add(&el, "div", "row mb-1", "");
                let (class, text) = match check.status {
                    Outcome::Passed => ("badge passed", "통과"),
                    Outcome::Skipped => ("badge skipped", "미실행"),
                    Outcome::Failed => ("badge failed", "실패"),
                };
                add(&row, "span", class, text);
                row.append_with_str_1(&check.name).unwrap();
            }
        }
        add(&el, "h4", "", "진행 기록");
        for e in &a.events {
            let event = add(&el, "div", "event", "");
            add(
                &event,
                "small",
                "",
                &format!("{} · {}", e.status.badge().1, date(e.at)),
            );
            event.append_with_str_1(&e.message).unwrap();
        }
        add(&el, "h4", "", &format!("변경 파일 · {}", a.files.len()));
        for file in &a.files {
            add(&el, "code", "", file);
        }
        add(&el, "h4", "", "검증 결과");
        if a.checks.is_empty() {
            add(&el, "small", "", "보고된 검증 결과가 없습니다.");
        }
        for check in &a.checks {
            let row = add(&el, "div", "row mb-1", "");
            let (class, text) = match check.status {
                Outcome::Passed => ("badge passed", "통과"),
                Outcome::Skipped => ("badge skipped", "미실행"),
                Outcome::Failed => ("badge failed", "실패"),
            };
            add(&row, "span", class, text);
            row.append_with_str_1(&check.name).unwrap();
        }
        let foot = add(&el, "div", "mt-4", "");
        match a.status {
            Status::ReviewRequired => {
                button(&foot, "resolve", "check", "해결", self.busy).set_class_name("primary")
            }
            Status::Resolved => {
                button(&foot, "reopen", "rotate-ccw", "다시 열기", self.busy);
            }
            Status::Failed => {
                button(&foot, "retry", "rotate-ccw", "재시도", self.busy);
            }
            _ => {}
        }
    }
}
