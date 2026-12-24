use crate::{dom::*, messages::MESSAGES};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt::{Display, Write},
    sync::LazyLock,
};
use wasm_bindgen::JsCast;
use web_sys::Node;

const KEY: &str = "ainteractive.language";
const LANGUAGES: [&str; 5] = ["ko", "en", "ja", "zh-CN", "es"];
static CATALOG: LazyLock<HashMap<&str, &[&str; 5]>> =
    LazyLock::new(|| MESSAGES.iter().map(|&row| (row[0], row)).collect());

thread_local! {
    static LANGUAGE: Cell<usize> = const { Cell::new(1) };
    static LABELS: RefCell<Vec<Label>> = const { RefCell::new(Vec::new()) };
}

pub fn locale() -> &'static str {
    LANGUAGES[LANGUAGE.get()]
}

pub fn t(key: &str) -> &str {
    CATALOG.get(key).map_or(key, |row| row[LANGUAGE.get()])
}

// Insert arguments once. A project name containing "{}" must stay literal.
pub fn format(key: &str, args: &[&dyn Display]) -> String {
    let mut parts = t(key).split("{}");
    let mut out = parts.next().unwrap().to_owned();
    for arg in args {
        write!(out, "{arg}{}", parts.next().unwrap()).unwrap();
    }
    out
}

// Bind only freshly mounted template nodes, before user data or preview content is inserted.
struct Label {
    node: Node,
    attr: Option<&'static str>,
    row: &'static [&'static str; 5],
    space: bool,
}

impl Label {
    fn apply(&self) {
        let value = self.row[LANGUAGE.get()];
        if let Some(name) = self.attr {
            let el: &web_sys::Element = self.node.unchecked_ref();
            if name == "aria-label"
                && el.tag_name() == "SELECT"
                && let Some(trigger) = el
                    .previous_element_sibling()
                    .filter(|e| e.matches(".dropdown").unwrap())
            {
                attr(&trigger, name, value);
                return;
            }
            attr(el, name, value);
        } else if self.space {
            self.node.set_node_value(Some(&format!("{value} ")));
        } else {
            self.node.set_node_value(Some(value));
        }
    }
}

fn bind(node: &Node, source: usize, labels: &mut Vec<Label>) {
    let mut register = |attr, value: String| {
        let key = value.trim();
        if key.is_empty() {
            return;
        }
        let row = if source == 0 {
            CATALOG.get(key).copied()
        } else {
            MESSAGES.iter().copied().find(|r| r[source] == key)
        };
        if let Some(row) = row {
            let label = Label {
                node: node.clone(),
                attr,
                row,
                space: value.ends_with(' '),
            };
            label.apply();
            labels.push(label);
        }
    };
    if node.node_type() == Node::TEXT_NODE {
        register(None, node.node_value().unwrap_or_default());
    } else if let Some(el) = node.dyn_ref::<web_sys::Element>() {
        for name in ["title", "placeholder", "aria-label"] {
            if let Some(value) = el.get_attribute(name) {
                register(Some(name), value)
            }
        }
        let children = node.child_nodes();
        for i in 0..children.length() {
            bind(&children.item(i).unwrap(), source, labels);
        }
    }
}

pub fn mount(el: &web_sys::Element, html: &str) {
    el.set_inner_html(html);
    LABELS.with_borrow_mut(|labels| {
        labels.retain(|l| l.node.is_connected());
        bind(el, 0, labels)
    });
}

fn activate(code: &str) {
    LANGUAGE.set(LANGUAGES.iter().position(|&v| v == code).unwrap_or(1));
    attr(&q("html"), "lang", locale());
    document().set_title(t("AInteractive · 작업 공간"));
}

pub fn init() {
    let saved = window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(KEY).ok().flatten());
    activate(saved.as_deref().unwrap_or("en"));
    LABELS.with_borrow_mut(|labels| bind(&q("#root"), 1, labels));
}

pub fn change(code: &str) {
    let old = LANGUAGE.get();
    activate(code);
    if let Some(storage) = window().local_storage().ok().flatten() {
        let _ = storage.set_item(KEY, locale());
    }
    // The bundled startup page runs on tauri:// and cannot read localhost storage.
    // Limit this hint to a path outside the UI, preview and API routes.
    if window().location().origin().as_deref() == Ok("http://localhost:4310") {
        let _ = document()
            .unchecked_into::<web_sys::HtmlDocument>()
            .set_cookie(&format!(
                "{KEY}={}; Path=/__ainteractive_boot; Max-Age=31536000; SameSite=Strict",
                locale()
            ));
    }
    LABELS.with_borrow_mut(|labels| {
        labels.retain(|l| {
            if !l.node.is_connected() {
                return false;
            }
            l.apply();
            true
        })
    });
    // These status labels may have been replaced by asynchronous responses.
    for selector in [
        "#settings-title",
        ".address [role=status]",
        "#connection-error",
        "#preview-status",
        "#path-error",
        "#scheduler-result",
        ".paper [role=alert]",
        ".paper .primary",
    ] {
        if let Ok(Some(el)) = document().query_selector(selector)
            && let Some(value) = el.text_content()
            && let Some(row) = MESSAGES.iter().find(|r| r[old] == value)
        {
            el.set_text_content(Some(row[LANGUAGE.get()]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_catalog() {
        assert_eq!(CATALOG.len(), MESSAGES.len());
        for row in MESSAGES {
            for text in *row {
                assert!(!text.is_empty());
                assert_eq!(
                    text.matches("{}").count(),
                    row[0].matches("{}").count(),
                    "{text}"
                );
            }
        }
        assert_eq!(format("{} 설정", &[&"{}"]), "Settings for {}");
    }
}
