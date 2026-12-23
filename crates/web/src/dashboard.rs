use crate::{
    api,
    dom::*,
    model::{Annotation, Project},
    valid_project, with_app,
};
use serde_json::json;
use wasm_bindgen_futures::spawn_local;

#[derive(Default)]
pub struct Dashboard {
    pub editing: Option<String>,
    pub busy: bool,
}

impl Dashboard {
    pub fn list(&self, projects: &[Project]) {
        hide("#intro", !projects.is_empty());
        hide("#projects", projects.is_empty());
        q("#projects sup").set_text_content(Some(&projects.len().to_string()));
        let list = q("#list");
        list.set_text_content(None);
        for p in projects {
            let row = add(&list, "div", "project row", "");
            let link = add(&row, "a", "row grow min-w-0", "");
            attr(&link, "href", &api::project(&p.id));
            add(
                &link,
                "span",
                "initial",
                &p.name.chars().take(1).collect::<String>(),
            );
            let info = add(&link, "div", "grow min-w-0", "");
            add(&info, "strong", "", &p.name);
            add(
                &info,
                "small",
                "",
                &format!("{} · {}", p.origin, p.thread_name),
            );
            icon(&link, "chevron-right", "");
            let edit = button(&row, "edit", "pencil", "", self.busy);
            attr(&edit, "title", "프로젝트 수정");
            attr(&edit, "data-id", &p.id);
        }
    }

    pub fn recent(projects: &[Project], mut logs: Vec<Annotation>, failed: bool) {
        let recent = q("#recent");
        recent.set_text_content(None);
        if logs.is_empty() {
            add(
                &recent,
                "p",
                "",
                if failed {
                    "댓글을 불러오지 못했습니다."
                } else {
                    "첫 댓글을 등록하면 여기에 표시됩니다."
                },
            );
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
            add(
                &link,
                "small",
                "",
                &format!("{} · {}", p.name, date(a.created_at)),
            );
            add(&link, "div", "truncate", &a.body);
        }
    }

    pub fn edit(&mut self, p: Option<&Project>) {
        if self.busy {
            return;
        }
        self.editing = p.map(|p| p.id.clone());
        let fields = p.map(|p| [&p.name, &p.origin, &p.root, &p.thread_name, &p.thread_id]);
        for (i, name) in ["name", "origin", "root", "threadName", "threadId"]
            .iter()
            .enumerate()
        {
            input(name).set_value(fields.map_or("", |values| values[i]));
        }
        input("approvalCode").set_value("");
        self.form("");
        if p.is_some() {
            let _ = input("name").focus();
        }
    }

    fn form(&self, error: &str) {
        let editing = self.editing.is_some();
        let approval = error.starts_with("프로젝트 승인 코드");
        hide("#approval", !approval);
        input("approvalCode").set_disabled(!approval);
        hide("[data-action=reset]", !editing);
        for selector in ["[data-action=reset]", ".paper fieldset", ".paper .primary"] {
            disable(selector, self.busy);
        }
        q(".paper h2").set_text_content(Some(if editing {
            "프로젝트 수정"
        } else {
            "프로젝트 등록"
        }));
        attr(
            &q(".paper .primary use"),
            "href",
            if editing { "#icon-check" } else { "#icon-plus" },
        );
        q(".paper .primary span").set_text_content(Some(if self.busy {
            "저장 중…"
        } else if editing {
            "수정 저장"
        } else {
            "프로젝트 등록"
        }));
        alert(".paper [role=alert]", error);
    }

    pub fn submit(&mut self, projects: &[Project], generation: u64) {
        if self.busy {
            return;
        }
        let get = |k| input(k).value().trim().to_owned();
        let origin = get("origin");
        let mut data = json!({"name":get("name"),"origin":origin.strip_suffix('/').unwrap_or(&origin),
            "root":get("root"),"threadName":get("threadName"),"threadId":get("threadId")});
        let code = input("approvalCode");
        if !code.disabled() {
            data["approvalCode"] = json!(code.value().trim());
            code.set_value("");
        }
        let id = self.editing.clone();
        let (method, path) = match &id {
            Some(id) => ("PATCH", api::project(id)),
            None => ("POST", "/projects".to_owned()),
        };
        self.busy = true;
        self.form("");
        self.list(projects);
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
                        let path = api::project(&p.id);
                        app.projects.retain(|item| item.id != p.id);
                        app.projects.insert(0, p);
                        app.navigate(&path);
                    }
                    Err(message) => {
                        app.home.busy = false;
                        app.home.form(&message);
                        app.home.list(&app.projects);
                    }
                }
            });
        });
    }
}
