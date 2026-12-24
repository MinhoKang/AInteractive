use crate::{
    api,
    dom::*,
    model::{Annotation, MAX_TARGETS, Outcome, Status, Target},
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
        input("taskTitle").set_value("");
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
            "추가"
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
            let mut body = json!({"id":d.id,"target":d.target,"body":text});
            let title = input("taskTitle").value();
            if !title.trim().is_empty() {
                body["title"] = json!(title.trim());
            }
            (api::comments_path(&self.project.id), "POST", body)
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
                if !window().confirm_with_message("연결된 대화에서 이 작업이 접수되지 않은 것을 확인했나요?\n전달을 취소하면 이번 요청은 더 이상 접수할 수 없습니다. 다시 보내려면 취소 후 재시도를 눌러 주세요.").unwrap_or(false) {return;}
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
                            input("taskTitle").set_value("");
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
            "작업 대상 재선택"
        } else {
            "작업 대상 선택"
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
        hide(".modes [data-action=browse]", self.selection.is_none());
        hide(".modes [data-action=select]", self.selection.is_some());
        disable(
            ".modes [data-action=select]",
            !self.ready || self.draft.is_some(),
        );
        disable(
            "[data-action=panel]",
            self.selection.is_some() || self.draft.is_some(),
        );
        hide(".entries", self.selection.is_some() || self.draft.is_some());
        hide(".filters", self.selection.is_some() || self.draft.is_some());
        self.selection_notice();
        let count = self.items.len();
        let unresolved = self
            .items
            .iter()
            .filter(|a| a.status != Status::Resolved)
            .count();
        for (key, n) in [
            ("all", count),
            ("unresolved", unresolved),
            ("resolved", count - unresolved),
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
            hide("#task-fields", d.replacing);
            input("taskTitle").set_disabled(self.busy || d.replacing);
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
        let mut selected = None;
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
            let title = a.title.clone().unwrap_or_else(|| a.target.title());
            add(&head, "strong", "grow", &title);
            let (class, name) = a.status.badge();
            add(&head, "span", &format!("badge {class}"), name);
            add(&summary, "span", "body", &a.body);
            if !open && a.title.is_some() {
                add(&summary, "small", "truncate", &a.target.title());
            }
            if let Some(note) = a.status.card_note(&a.events) {
                add(&summary, "small", &format!("mb-3 {class}"), note);
            }
            if lost {
                add(&summary, "b", "lost", "대상 확인 필요");
            }
            if open {
                self.detail(&card, a, lost);
                selected = Some(a);
                current = Some(card);
            }
        }
        self.console(selected);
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
                "작업을 불러올 수 없습니다"
            } else if self.filter == "resolved" {
                "완료한 작업이 없습니다"
            } else if !self.items.is_empty() {
                "미완료 작업이 없습니다"
            } else {
                "아직 작업이 없습니다"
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
        let review = matches!(a.status, Status::ReviewRequired | Status::Resolved);
        let latest = if review {
            // Reopening adds another review event without a new result.
            a.events.iter().find(|e| e.status == Status::ReviewRequired)
        } else if a.status.card_note(&a.events).is_some() {
            None
        } else {
            a.events.last()
        };
        if let Some(event) = latest {
            let summary = add(&el, "div", "reply", "");
            add(
                &summary,
                "strong",
                "",
                if review {
                    "수정 결과"
                } else {
                    "최근 진행 상황"
                },
            );
            add(&summary, "p", "", &event.message);
        }
        let v = &a.target.first.viewport;
        let meta = add(&el, "details", "metadata", "");
        flag(&meta, "open", lost || a.target.count() > 1);
        add(
            &meta,
            "summary",
            "",
            &format!("대상 · {}", a.target.title()),
        );
        add(
            &meta,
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
        if a.target.count() > 1 {
            target_list(&add(&meta, "ol", "targets", ""), &a.target);
        }
        if lost {
            add(
                &el,
                "p",
                "",
                "해당 화면이나 모달을 열어 주세요. 요소가 바뀌었다면 다시 선택하세요.",
            );
        }
        let row = add(&el, "div", "row flex-wrap target-actions", "");
        let blocked = !self.ready || self.selection.is_some() || self.draft.is_some();
        button(&row, "focus", "crosshair", "대상 보기", blocked);
        button(&row, "attach", "scan", "재선택", blocked || self.busy);
        if a.status == Status::NeedsInput {
            add(&el, "p", "", "연결된 대화에서 질문에 답해 주세요.");
        }
        if matches!(a.status, Status::Dispatched | Status::Uncertain) && a.terminal_id.is_none() {
            add(
                &el,
                "p",
                "",
                "연결된 대화에서 이 작업이 접수되지 않았는지 확인한 뒤에만 전달을 취소하세요.",
            );
            button(
                &el,
                "cancel-delivery",
                "",
                "미접수 확인 후 전달 취소",
                self.busy || a.events.is_empty(),
            );
        }
        let foot = add(&el, "div", "row flex-wrap task-footer", "");
        add(&foot, "small", "grow", &date(a.created_at));
        match a.status {
            Status::ReviewRequired => {
                button(&foot, "resolve", "check", "작업 완료", self.busy).set_class_name("outlined")
            }
            Status::Resolved => {
                button(&foot, "reopen", "rotate-ccw", "작업 재개", self.busy);
            }
            Status::Failed => {
                button(&foot, "retry", "rotate-ccw", "재시도", self.busy);
            }
            _ => {}
        }
    }

    fn console(&self, selected: Option<&Annotation>) {
        let el = q("#history");
        let checks = q("#checks");
        let previous = el.get_attribute("data-id");
        let keep = previous.as_deref() == selected.map(|a| a.id.as_str());
        let scroll = if keep { el.scroll_top() } else { 0 };
        let checks_scroll = if keep { checks.scroll_top() } else { 0 };
        el.set_text_content(None);
        checks.set_text_content(None);
        let label = q("[data-action=checks] span");
        label.set_text_content(None);
        let source = q(".console .source");
        source.set_text_content(None);
        let Some(a) = selected else {
            for box_el in [el, checks] {
                box_el.set_text_content(Some("목록에서 작업을 선택하세요."));
            }
            return;
        };
        attr(&el, "data-id", &a.id);
        source.set_text_content(Some(a.title.as_deref().unwrap_or(&a.target.title())));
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
            if !worker.checks.is_empty() {
                add(&checks, "h4", "", "워커 검증");
                render_checks(&checks, &worker.checks);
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
        add(&checks, "h4", "", "검증 결과");
        if a.checks.is_empty() {
            add(&checks, "small", "", "보고된 검증 결과가 없습니다.");
        }
        render_checks(&checks, &a.checks);
        let mut counts = [0; 3];
        for check in &a.checks {
            counts[match check.status {
                Outcome::Passed => 0,
                Outcome::Skipped => 1,
                Outcome::Failed => 2,
            }] += 1;
        }
        let text = counts
            .iter()
            .zip(["통과", "미실행", "실패"])
            .filter(|(n, _)| **n > 0)
            .map(|(n, name)| format!("{n}건 {name}"))
            .collect::<Vec<_>>()
            .join(" · ");
        label.set_text_content(Some(&text));
        label.set_class_name(if counts[2] > 0 {
            "failed"
        } else if counts[1] > 0 {
            "skipped"
        } else {
            "passed"
        });
        el.set_scroll_top(scroll);
        checks.set_scroll_top(checks_scroll);
    }
}
fn render_checks(el: &Element, checks: &[crate::model::Check]) {
    for check in checks {
        let row = add(el, "div", "row mb-1", "");
        let (class, text) = match check.status {
            Outcome::Passed => ("badge passed", "통과"),
            Outcome::Skipped => ("badge skipped", "미실행"),
            Outcome::Failed => ("badge failed", "실패"),
        };
        add(&row, "span", class, text);
        row.append_with_str_1(&check.name).unwrap();
    }
}
