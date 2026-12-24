use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Element, Event, EventTarget, HtmlInputElement, HtmlSelectElement, Window};

pub fn window() -> Window {
    web_sys::window().unwrap()
}
pub fn document() -> web_sys::Document {
    window().document().unwrap()
}
pub fn uuid() -> String {
    window().crypto().unwrap().random_uuid()
}
pub fn q(selector: &str) -> Element {
    document().query_selector(selector).unwrap().unwrap()
}
pub fn input(name: &str) -> HtmlInputElement {
    q(&format!("input[name={name}]")).unchecked_into()
}
pub fn select(name: &str) -> HtmlSelectElement {
    q(&format!("select[name={name}]")).unchecked_into()
}

pub fn limit_options(name: &str) {
    let field = select(name);
    field.set_required(true);
    for n in 1..=8 {
        add(&field, "option", "", &n.to_string());
    }
}

pub fn limit(value: &str) -> Option<u8> {
    value.parse().ok().filter(|n| (1..=8).contains(n))
}

pub fn attr(el: &Element, key: &str, value: &str) {
    el.set_attribute(key, value).unwrap();
}
pub fn flag(el: &Element, key: &str, enabled: bool) {
    if enabled {
        attr(el, key, "");
    } else {
        el.remove_attribute(key).unwrap();
    }
}
pub fn hide(selector: &str, hidden: bool) {
    flag(&q(selector), "hidden", hidden);
}
pub fn disable(selector: &str, disabled: bool) {
    flag(&q(selector), "disabled", disabled);
}
pub fn alert(selector: &str, message: &str) {
    let el = q(selector);
    el.set_text_content(Some(crate::i18n::t(message)));
    flag(&el, "hidden", message.is_empty());
}

pub fn add(parent: &Element, tag: &str, class: &str, text: &str) -> Element {
    let child = document().create_element(tag).unwrap();
    if !class.is_empty() {
        child.set_class_name(class);
    }
    if !text.is_empty() {
        child.set_text_content(Some(text));
    }
    parent.append_child(&child).unwrap();
    child
}

pub fn icon(parent: &Element, name: &str, class: &str) {
    let svg = |tag: &str| {
        document()
            .create_element_ns(Some("http://www.w3.org/2000/svg"), tag)
            .unwrap()
    };
    let node = svg("svg");
    attr(&node, "aria-hidden", "true");
    attr(&node, "class", &format!("icon {class}"));
    attr(&node, "viewBox", "0 0 24 24");
    let glyph = svg("use");
    attr(&glyph, "href", &format!("#icon-{name}"));
    node.append_child(&glyph).unwrap();
    parent.append_child(&node).unwrap();
}

pub fn button(parent: &Element, action: &str, glyph: &str, label: &str, disabled: bool) -> Element {
    let node = add(parent, "button", "", "");
    attr(&node, "data-action", action);
    flag(&node, "disabled", disabled);
    if !glyph.is_empty() {
        icon(&node, glyph, "");
    }
    if !label.is_empty() {
        node.append_with_str_1(label).unwrap();
    }
    node
}

pub fn listen(target: &EventTarget, name: &str, callback: impl FnMut(Event) + 'static) {
    let cb = Closure::<dyn FnMut(Event)>::new(callback);
    target
        .add_event_listener_with_callback(name, cb.as_ref().unchecked_ref())
        .unwrap();
    cb.forget();
}

pub fn later(ms: i32, callback: impl FnOnce() + 'static) {
    let cb = Closure::once_into_js(callback);
    window()
        .set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms)
        .unwrap();
}

pub fn date(ms: u64) -> String {
    let options = js_sys::JSON::parse(
        r#"{"month":"short","day":"numeric","hour":"2-digit","minute":"2-digit"}"#,
    )
    .unwrap();
    js_sys::Date::new(&JsValue::from_f64(ms as f64))
        .to_locale_string(crate::i18n::locale(), &options)
        .into()
}
