use crate::dom::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, Event, EventInit, HtmlElement, HtmlSelectElement, KeyboardEvent};

// The form owns the value and validation. The button and list only present it.
pub fn sync(container: &str) {
    // Project and model lists may be replaced while the user has a menu open.
    if popup().is_some() && opened().is_none_or(|el| el.closest(container).unwrap().is_some()) {
        close();
    }
    let fields = q(container).query_selector_all("select").unwrap();
    for i in 0..fields.length() {
        let field: HtmlSelectElement = fields.item(i).unwrap().unchecked_into();
        let trigger = field
            .previous_element_sibling()
            .filter(|el| el.matches(".dropdown").unwrap())
            .unwrap_or_else(|| {
                let button = document().create_element("button").unwrap();
                button.set_class_name("dropdown");
                attr(&button, "type", "button");
                attr(&button, "role", "combobox");
                attr(&button, "aria-expanded", "false");
                if let Some(label) = field.get_attribute("aria-label") {
                    attr(&button, "aria-label", &label);
                    field.remove_attribute("aria-label").unwrap();
                }
                add(&button, "span", "truncate", "");
                icon(&button, "chevron-down", "");
                field
                    .insert_adjacent_element("beforebegin", &button)
                    .unwrap();
                button
            });
        flag(&trigger, "hidden", field.hidden());
        flag(
            &trigger,
            "disabled",
            field.disabled() || field.length() == 0,
        );
        update_label(&field, &trigger);
    }
}

fn update_label(field: &HtmlSelectElement, trigger: &Element) {
    let text = field
        .item(field.selected_index() as u32)
        .and_then(|option| option.text_content())
        .unwrap_or_default();
    let label = trigger.first_element_child().unwrap();
    if label.text_content().as_deref() != Some(&text) {
        label.set_text_content(Some(&text));
        attr(trigger, "title", &text);
    }
}

fn popup() -> Option<Element> {
    document().get_element_by_id("dropdown-list")
}

fn opened() -> Option<Element> {
    document()
        .query_selector(".dropdown[aria-expanded=true]")
        .unwrap()
}

fn field(button: &Element) -> HtmlSelectElement {
    button.next_element_sibling().unwrap().unchecked_into()
}

fn close() {
    if let Some(list) = popup() {
        list.remove();
    }
    if let Some(button) = opened() {
        attr(&button, "aria-expanded", "false");
        button.remove_attribute("aria-controls").unwrap();
        button.remove_attribute("aria-activedescendant").unwrap();
    }
}

fn highlight(button: &Element, option: &Element) {
    if let Some(old) = button
        .get_attribute("aria-activedescendant")
        .and_then(|id| document().get_element_by_id(&id))
    {
        flag(&old, "data-active", false);
    }
    attr(button, "aria-activedescendant", &option.id());
    flag(option, "data-active", true);
    let list = option.parent_element().unwrap();
    let bounds = list.get_bounding_client_rect();
    let row = option.get_bounding_client_rect();
    let delta =
        (row.top() - bounds.top() - 5.).min(0.) + (row.bottom() - bounds.bottom() + 5.).max(0.);
    list.set_scroll_top(list.scroll_top() + delta.round() as i32);
}

fn open(button: &Element) {
    close();
    let select = field(button);
    let host = button
        .closest("dialog")
        .unwrap()
        .unwrap_or_else(|| q("#root"));
    let list = add(&host, "div", "", "");
    list.set_id("dropdown-list");
    attr(&list, "role", "listbox");
    attr(
        &list,
        "aria-label",
        &button.get_attribute("aria-label").unwrap_or_else(|| {
            button
                .parent_element()
                .unwrap()
                .first_child()
                .unwrap()
                .text_content()
                .unwrap_or_default()
        }),
    );
    attr(button, "aria-expanded", "true");
    attr(button, "aria-controls", &list.id());
    for i in 0..select.length() {
        let source = select.item(i).unwrap();
        let option = add(&list, "div", "", "");
        option.set_id(&format!("dropdown-option-{i}"));
        attr(&option, "role", "option");
        if let Some(lang) = source.get_attribute("lang") {
            attr(&option, "lang", &lang);
        }
        attr(&option, "data-index", &i.to_string());
        attr(
            &option,
            "aria-selected",
            &(select.selected_index() == i as i32).to_string(),
        );
        if source.has_attribute("disabled") {
            attr(&option, "aria-disabled", "true");
        }
        if let Some(title) = source.get_attribute("title") {
            attr(&option, "title", &title);
        }
        add(
            &option,
            "span",
            "grow",
            &source.text_content().unwrap_or_default(),
        );
        icon(&option, "check", "");
    }
    position(button, &list);
    if let Some(option) = list.query_selector("[aria-selected=true]").unwrap() {
        highlight(button, &option);
    }
}

fn position(button: &Element, list: &Element) {
    let rect = button.get_bounding_client_rect();
    let viewport = document().document_element().unwrap();
    let above = rect.top() - 12.;
    let below = viewport.client_height() as f64 - rect.bottom() - 12.;
    let up = below < (list.scroll_height() as f64).min(280.) && above > below;
    let (edge, y, space) = if up {
        (
            "bottom",
            viewport.client_height() as f64 - rect.top() + 4.,
            above,
        )
    } else {
        ("top", rect.bottom() + 4., below)
    };
    let width = rect
        .width()
        .max(168.)
        .min(viewport.client_width() as f64 - 16.);
    let x = rect
        .left()
        .min(viewport.client_width() as f64 - width - 8.)
        .max(8.);
    let height = space.clamp(40., 280.);
    attr(
        list,
        "style",
        &format!("left:{x}px;{edge}:{y}px;width:{width}px;max-height:{height}px"),
    );
}

fn choose(option: &Element) {
    let Some(button) = opened() else { return };
    let select = field(&button);
    let index: i32 = option.get_attribute("data-index").unwrap().parse().unwrap();
    if select.matches(":disabled").unwrap()
        || select
            .item(index as u32)
            .is_none_or(|o| o.has_attribute("disabled"))
    {
        return;
    }
    close();
    if select.selected_index() == index {
        return;
    }
    let worker = select
        .get_attribute("data-worker-field")
        .zip(select.get_attribute("data-idx"));
    select.set_selected_index(index);
    update_label(&select, &button);
    let init = EventInit::new();
    init.set_bubbles(true);
    select
        .dispatch_event(&Event::new_with_event_init_dict("change", &init).unwrap())
        .unwrap();
    // Worker rows are rebuilt on change.
    if let Some((key, i)) = worker {
        let selector = format!("select[data-worker-field={key}][data-idx='{i}']");
        if let Some(trigger) = q(&selector).previous_element_sibling() {
            let _ = trigger.unchecked_ref::<HtmlElement>().focus();
        }
    }
}

fn keydown(e: KeyboardEvent) {
    if e.is_composing() || e.ctrl_key() || e.meta_key() {
        return;
    }
    let Some(button) = e
        .target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .filter(|el| el.matches(".dropdown").unwrap())
    else {
        return;
    };
    let key = e.key();
    let visible = popup().is_some();
    match key.as_str() {
        "Escape" if visible => {
            e.prevent_default();
            close();
            return;
        }
        "Tab" => {
            close();
            return;
        }
        "Enter" | " " if visible => {
            e.prevent_default();
            if let Some(item) = document()
                .query_selector("#dropdown-list [data-active]")
                .unwrap()
            {
                choose(&item);
            }
            return;
        }
        "ArrowDown" | "ArrowUp" | "Home" | "End" => {}
        _ if key != " " && key.chars().count() == 1 => {}
        _ => return,
    }
    e.prevent_default();
    if !visible {
        open(&button);
    }
    let list = popup().unwrap();
    let options = list
        .query_selector_all("[role=option]:not([aria-disabled])")
        .unwrap();
    let rows: Vec<Element> = (0..options.length())
        .map(|i| options.item(i).unwrap().unchecked_into())
        .collect();
    let pos = rows.iter().position(|r| r.has_attribute("data-active"));
    let next = match key.as_str() {
        "Home" => rows.first(),
        "End" => rows.last(),
        "ArrowDown" => rows.get(pos.map_or(0, |i| i + 1)),
        "ArrowUp" => pos.map_or_else(|| rows.last(), |i| rows.get(i.saturating_sub(1))),
        _ => {
            let now = e.time_stamp();
            let last = list
                .get_attribute("data-time")
                .and_then(|t| t.parse::<f64>().ok())
                .unwrap_or_default();
            let mut prefix = if now - last < 650. {
                list.get_attribute("data-prefix").unwrap_or_default()
            } else {
                String::new()
            };
            prefix.push_str(&key.to_lowercase());
            attr(&list, "data-prefix", &prefix);
            attr(&list, "data-time", &now.to_string());
            rows.iter().find(|r| {
                r.text_content()
                    .unwrap_or_default()
                    .to_lowercase()
                    .starts_with(&prefix)
            })
        }
    };
    if let Some(item) = next {
        highlight(&button, item);
    }
}

pub fn install() {
    let win = window();
    listen(&win, "keydown", |e| keydown(e.unchecked_into()));
    listen(&win, "mousedown", |e| {
        if e.target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .is_some_and(|el| el.closest("#dropdown-list").unwrap().is_some())
        {
            e.prevent_default();
        }
    });
    listen(&win, "click", |e| {
        let Some(el) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        if let Some(button) = el.closest(".dropdown:enabled").unwrap() {
            let _ = button.unchecked_ref::<HtmlElement>().focus();
            if button.get_attribute("aria-expanded").as_deref() == Some("true") {
                close()
            } else {
                open(&button)
            }
        } else if let Some(option) = el.closest("#dropdown-list [role=option]").unwrap() {
            choose(&option);
        } else {
            close();
        }
    });
    for pane in [q(".exec-scroll"), q("#scheduler")] {
        listen(&pane, "scroll", |event| {
            let (Some(button), Some(list)) = (opened(), popup()) else {
                return;
            };
            let pane = event.target().unwrap().unchecked_into::<Element>();
            if !pane.contains(Some(&button)) {
                return;
            }
            let bounds = pane.get_bounding_client_rect();
            let rect = button.get_bounding_client_rect();
            if rect.bottom() <= bounds.top() || rect.top() >= bounds.bottom() {
                close();
            } else {
                position(&button, &list);
            }
        });
    }
    for (target, event) in [
        (&win as &web_sys::EventTarget, "resize"),
        (&win, "blur"),
        (&win, "focusout"),
        (&q("#settings"), "close"),
    ] {
        listen(target, event, |_| {
            if popup().is_some() {
                close()
            }
        });
    }
}
