use js_sys::{Object, Reflect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CssStyleDeclaration, Document, Element, HtmlInputElement, Window};

const ROUTES: &str = "home archive login dashboard chat chats messages inbox settings search projects project-a project-b demo users students profile about detail list rooms room forward share contacts";
pub(crate) const CONTROLS: &str = "button,input,textarea,select,a[href],summary,[role=button],[role=link],[role=checkbox],[role=tab],[role=radio],[role=switch],[role=combobox],[role=option],[role=menuitem],[role=textbox],[role=searchbox]";
const REGIONS: &str =
    "[data-ai-context],dialog,[role=dialog],[role=alertdialog],[aria-modal=true],[popover]";

pub fn safe_path(path: &str, segments: &[String]) -> String {
    path.split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .map(|part| {
            if part.is_empty()
                || ROUTES.split_ascii_whitespace().any(|r| r == part)
                || (part.len() <= 48
                    && part.as_bytes()[0].is_ascii_lowercase()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'-'))
                    && segments.iter().any(|s| s == part))
            {
                part
            } else {
                ":redacted"
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn hint(value: &str) -> Option<&str> {
    let s = value.trim();
    if !(1..=48).contains(&s.chars().count())
        || !s.chars().all(|c| {
            c.is_ascii_alphabetic() || matches!(c, '가'..='힣' | ' ' | '·' | '_' | '(' | ')' | '-')
        })
        || s.split(|c: char| !c.is_ascii_alphabetic())
            .any(|part| part.len() >= 24)
    {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    (![
        "password", "secret", "token", "bearer", "cookie", "apikey", "api_key", "api-key",
        "api key",
    ]
    .iter()
    .any(|word| lower.contains(word)))
    .then_some(s)
}

fn attr(el: &Element, key: &str) -> Option<String> {
    el.get_attribute(key)
        .as_deref()
        .and_then(hint)
        .map(str::to_owned)
}

fn name(el: &Element) -> Option<String> {
    attr(el, "data-ai-label").or_else(|| {
        el.get_attribute("aria-label").filter(|label| {
            matches!(
                label.to_ascii_lowercase().as_str(),
                "검색"
                    | "찾기"
                    | "보내기"
                    | "닫기"
                    | "취소"
                    | "선택"
                    | "메시지 전달"
                    | "이름 검색"
                    | "search"
                    | "send"
                    | "close"
                    | "cancel"
            )
        })
    })
}

fn closest(el: &Element, selector: &str) -> Option<Element> {
    el.closest(selector).ok().flatten()
}

pub fn selectable(el: Element) -> Element {
    closest(&el, CONTROLS)
        .or_else(|| closest(&el, "[data-ai-label]"))
        .unwrap_or(el)
}

fn valid_tag(tag: &str) -> bool {
    (1..=16).contains(&tag.len())
        && tag.as_bytes()[0].is_ascii_lowercase()
        && tag
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn role(el: &Element, tag: &str) -> String {
    if let Some(role) = el.get_attribute("role")
        && matches!(
            role.as_str(),
            "button"
                | "textbox"
                | "searchbox"
                | "checkbox"
                | "radio"
                | "link"
                | "dialog"
                | "alertdialog"
                | "tab"
                | "switch"
                | "combobox"
                | "option"
                | "menuitem"
                | "heading"
                | "img"
                | "listitem"
        )
    {
        return role;
    }
    if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
        return match input.type_().as_str() {
            "search" => "searchbox",
            "checkbox" => "checkbox",
            "radio" => "radio",
            "submit" | "button" => "button",
            _ => "textbox",
        }
        .into();
    }
    match tag {
        "a" => "link",
        "textarea" => "textbox",
        "select" => "combobox",
        _ => tag,
    }
    .into()
}

#[derive(Deserialize, Serialize, PartialEq)]
struct Identity {
    tag: String,
    selector: String,
    role: String,
    context: String,
    label: String,
}

fn identity(el: &Element) -> Identity {
    let mut tag = el.local_name();
    if !valid_tag(&tag) {
        tag = "*".into();
    }
    let role = role(el, &tag);
    let context = closest(el, REGIONS)
        .map(|region| {
            attr(&region, "data-ai-context")
                .or_else(|| name(&region))
                .or_else(|| {
                    closest(&region.parent_element()?, "[data-ai-context]")
                        .and_then(|e| attr(&e, "data-ai-context"))
                })
                .unwrap_or_else(|| "대화상자".into())
        })
        .unwrap_or_default();
    let label = name(el).unwrap_or_else(|| role.clone());
    let selector = match attr(el, "data-ai-component") {
        Some(component) => format!("{tag}[data-ai-component=\"{component}\"]"),
        None => tag.clone(),
    };
    Identity {
        tag,
        selector,
        role,
        context,
        label,
    }
}

fn react_name(s: &str) -> bool {
    (3..=48).contains(&s.len())
        && s.as_bytes()[0].is_ascii_uppercase()
        && s.bytes().all(|b| b.is_ascii_alphabetic())
        && hint(s).is_some()
}

fn components(el: &Element) -> Vec<String> {
    let mut names: Vec<_> = std::iter::successors(Some(el.clone()), |e| e.parent_element())
        .filter_map(|e| attr(&e, "data-ai-component"))
        .take(8)
        .collect();
    if names.is_empty()
        && let Some(key) = Object::keys(el).iter().find(|key| {
            key.as_string()
                .is_some_and(|s| s.starts_with("__reactFiber$"))
        })
    {
        let mut fiber = Reflect::get(el, &key).unwrap_or_default();
        for _ in 0..40 {
            if !fiber.is_object() || names.len() == 8 {
                break;
            }
            let kind = crate::field(&fiber, "type");
            if kind.is_object() || kind.is_function() {
                let display = crate::field(&kind, "displayName");
                let value = if display.is_truthy() {
                    display
                } else {
                    crate::field(&kind, "name")
                };
                if let Some(name) = value.as_string().filter(|n| react_name(n)) {
                    names.push(name);
                }
            }
            fiber = crate::field(&fiber, "return");
        }
    }
    names.reverse();
    names
}

fn css(style: &CssStyleDeclaration, key: &str) -> String {
    style.get_property_value(key).unwrap_or_default()
}

fn typography(style: &CssStyleDeclaration) -> Value {
    json!({"color": css(style,"color"), "fontSize": css(style,"font-size"),
           "fontWeight": css(style,"font-weight"), "opacity": css(style,"opacity")})
}

pub fn visible(window: &Window, el: &Element) -> bool {
    window
        .get_computed_style(el)
        .ok()
        .flatten()
        .is_some_and(|s| css(&s, "visibility") == "visible")
}

pub fn capture(window: &Window, el: &Element, path: &str) -> Result<Value, JsValue> {
    let rect = el.get_bounding_client_rect();
    let style = window
        .get_computed_style(el)?
        .ok_or("요소 스타일을 찾을 수 없습니다.")?;
    let mut attributes = json!({"disabled": el.matches(":disabled")?.to_string(),
        "display": css(&style,"display"), "visibility": css(&style,"visibility")});
    for key in ["aria-disabled", "aria-busy"] {
        if let Some(state) = el
            .get_attribute(key)
            .filter(|s| matches!(s.as_str(), "true" | "false"))
        {
            attributes[key] = state.into();
        }
    }
    if let Some(input) = el.dyn_ref::<HtmlInputElement>() {
        attributes["type"] = input.type_().into();
    }
    let placeholder = if el.matches("input,textarea")? {
        window
            .get_computed_style_with_pseudo_elt(el, "::placeholder")?
            .map(|s| typography(&s))
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let mut result = json!(identity(el));
    result["path"] = path.into();
    result["viewport"] =
        json!({"width": window.inner_width()?.as_f64(), "height": window.inner_height()?.as_f64()});
    result["rect"] = json!({"x":rect.x(),"y":rect.y(),"width":rect.width(),"height":rect.height()});
    result["attributes"] = attributes;
    result["styles"] = typography(&style);
    result["placeholder"] = placeholder;
    result["components"] = json!(components(el));
    Ok(result)
}

#[derive(Deserialize, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Deserialize, PartialEq)]
pub struct Target {
    #[serde(flatten)]
    identity: Identity,
    path: String,
    // Compare snapshots when retaining local references, never locate by position.
    rect: Option<Rect>,
    components: Vec<String>,
    #[serde(default)]
    attributes: Value,
    #[serde(default, rename = "additionalTargets", deserialize_with = "additional")]
    additional: Vec<Target>,
}

fn additional<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Target>, D::Error> {
    use serde::de::Error;
    let items = Vec::<Value>::deserialize(d)?;
    if !(1..crate::selection::LIMIT).contains(&items.len())
        || items
            .iter()
            .any(|item| item.get("additionalTargets").is_some())
    {
        return Err(D::Error::custom("invalid additionalTargets"));
    }
    items
        .into_iter()
        .map(|item| serde_json::from_value(item).map_err(D::Error::custom))
        .collect()
}

impl Target {
    pub fn members(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self).chain(&self.additional)
    }

    pub fn same_path(&self) -> bool {
        self.additional.iter().all(|other| other.path == self.path)
    }

    fn can_locate(&self, path: &str) -> bool {
        self.path == path
            && !path.contains(":redacted")
            && (self.identity.tag == "*" || valid_tag(&self.identity.tag))
    }

    pub fn locate(
        &self,
        window: &Window,
        document: &Document,
        path: &str,
        local: Option<&Element>,
    ) -> Option<Element> {
        if !self.can_locate(path) {
            return None;
        }
        let matches = |node: &Element| {
            identity(node) == self.identity
                && node
                    .dyn_ref::<HtmlInputElement>()
                    .is_none_or(|input| self.attributes["type"] == input.type_())
                && node.get_client_rects().length() != 0
                && visible(window, node)
                && (self.components.is_empty() || self.components == components(node))
        };
        if let Some(node) = local {
            return (document.contains(Some(node)) && matches(node)).then(|| node.clone());
        }
        // 부모가 보낸 선택자를 실행하지 않고 관찰된 정보만 대조한다.
        let nodes = document.get_elements_by_tag_name(&self.identity.tag);
        let mut found = None;
        for i in 0..nodes.length() {
            let node = nodes.item(i)?;
            if !matches(&node) {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(node);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_only_keep_known_segments() {
        let segments = ["library", "new-books", "123", ":id", "*"].map(String::from);
        assert_eq!(
            safe_path("/chat/123/foo%40example.org?token=abcd#private", &[]),
            "/chat/:redacted/:redacted"
        );
        assert_eq!(
            safe_path("/library/new-books/123#private", &segments),
            "/library/new-books/:redacted"
        );
        assert_eq!(safe_path("/library/", &[]), "/:redacted/");
        assert_eq!(safe_path("/", &[]), "/");
    }

    #[test]
    fn labels_and_react_names_are_filtered() {
        for raw in [
            "user@example.com",
            "Bearer secret",
            "CookieJar",
            "aPI Key",
            "api_key",
            "Password",
            "Token",
            "abcdefghijklmnopqrstuvwx",
            "id123",
            "<script>",
        ] {
            assert!(hint(raw).is_none());
            assert!(!react_name(raw));
        }
        assert_eq!(hint(" 메시지 전달 "), Some("메시지 전달"));
        assert!(react_name("ForwardDialog"));
        for name in ["a", "view", "App(Forward)", "Send-Button", "홍길동"] {
            assert!(!react_name(name));
        }
    }

    #[test]
    fn unsafe_or_unrelated_locations_never_match() {
        let mut target: Target = serde_json::from_value(json!({
            "path":"/home","tag":"button","selector":"button","context":"메시지 전달",
            "role":"button","label":"보내기","components":["ForwardDialog"]
        }))
        .unwrap();
        assert!(target.can_locate("/home"));
        assert!(!target.can_locate("/archive"));
        target.identity.tag = "input,button".into();
        assert!(!target.can_locate("/home"));
        target.identity.tag = "*".into();
        target.path = "/chat/:redacted".into();
        assert!(!target.can_locate(&target.path));
    }
}
