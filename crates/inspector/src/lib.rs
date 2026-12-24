mod locator;
mod overlay;
mod selection;

use js_sys::{Array, Function, JSON, Object, Reflect};
use locator::{Target, safe_path};
use overlay::Overlay;
use selection::{Band, Gesture};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::prelude::*;
use web_sys::{
    AbortController, AddEventListenerOptions, Document, Element, Event, KeyboardEvent,
    MessageEvent, MouseEvent, MutationObserver, MutationObserverInit, PageTransitionEvent,
    PointerEvent, ResizeObserver, ScrollIntoViewOptions, ScrollLogicalPosition, WheelEvent, Window,
};

const CHANNEL: &str = "ainteractive";

fn field(value: &JsValue, key: &str) -> JsValue {
    Reflect::get(value, &key.into()).unwrap_or_default()
}

#[derive(Deserialize)]
struct Pin {
    id: String,
    number: i64,
    target: Target,
}

struct Committed {
    id: Option<String>,
    target: Target,
    nodes: Vec<Element>,
}

impl Committed {
    fn bind(&mut self, pins: &[Pin], draft: Option<String>) -> bool {
        if self.id.is_none() {
            self.id = draft;
        }
        pins.iter()
            .any(|p| Some(&p.id) == self.id.as_ref() && p.target == self.target)
    }
}

fn parse_pins(text: &str) -> Option<Vec<Pin>> {
    let pins: Vec<Pin> = serde_json::from_str(text).ok()?;
    pins.iter()
        .all(|p| p.target.same_path() && p.number.unsigned_abs() <= 9_007_199_254_740_991)
        .then_some(pins)
}

fn accepts(
    parent: bool,
    origin: &str,
    expected: &str,
    channel: &str,
    kind: &str,
    session: &str,
    current: &str,
) -> bool {
    parent
        && origin == expected
        && channel == CHANNEL
        && !session.trim().is_empty()
        && session.encode_utf16().count() <= 256
        && (kind == "init" || session == current)
}

struct Inspector {
    window: Window,
    parent: Window,
    document: Document,
    origin: String,
    segments: Vec<String>,
    session: String,
    pins: Vec<Pin>,
    committed: Option<Committed>,
    selecting: bool,
    focused: String,
    point: Option<(i32, i32)>,
    pending: Vec<Element>,
    gesture: Option<Gesture>,
    range_scan: Option<selection::RangeScan>,
    suppress_click: bool,
    pathname: String,
    path: String,
    missing: Option<Vec<String>>,
    overlay: Overlay,
    task_label: String,
    limit_label: String,
    controller: AbortController,
    observer: MutationObserver,
    resize: ResizeObserver,
    timer: i32,
    frame: Option<i32>,
    draw_frame: Function,
}

impl Inspector {
    fn locate(&self, pin: &Pin, index: usize, target: &Target) -> Option<Element> {
        let local = self
            .committed
            .as_ref()
            .filter(|c| c.id.as_ref() == Some(&pin.id))
            .and_then(|c| c.nodes.get(index));
        target.locate(&self.window, &self.document, &self.path, local)
    }

    fn pathname(&self) -> String {
        self.window.location().pathname().unwrap_or_default()
    }

    fn sync_path(&mut self) -> Result<(), JsValue> {
        let next = self.pathname();
        self.committed
            .take_if(|c| c.nodes.iter().any(|node| !node.is_connected()));
        if self.pathname != next {
            self.committed = None;
            self.pathname = next;
            self.path = safe_path(&self.pathname, &self.segments);
            self.focused.clear();
            if self.selecting {
                self.reset_selection();
                self.send("selection", json!({"count":0}))?;
            }
            self.send("path", json!({"path":self.path}))?;
        }
        Ok(())
    }

    fn send(&self, kind: &str, mut fields: Value) -> Result<(), JsValue> {
        fields["channel"] = CHANNEL.into();
        fields["type"] = kind.into();
        fields["session"] = json!(self.session);
        self.parent
            .post_message(&JSON::parse(&fields.to_string())?, &self.origin)
    }

    fn schedule(&mut self) {
        if !self.session.is_empty() && self.frame.is_none() {
            self.frame = self.window.request_animation_frame(&self.draw_frame).ok();
        }
    }

    fn layout_changed(&mut self) {
        self.range_scan = None;
        self.schedule();
    }

    fn message(&mut self, event: &MessageEvent) -> Result<(), JsValue> {
        let data = event.data();
        let Some(session) = field(&data, "session").as_string() else {
            return Ok(());
        };
        let kind = field(&data, "type").as_string().unwrap_or_default();
        if !accepts(
            event.source().is_some_and(|s| Object::is(&s, &self.parent)),
            &event.origin(),
            &self.origin,
            &field(&data, "channel").as_string().unwrap_or_default(),
            &kind,
            &session,
            &self.session,
        ) {
            return Ok(());
        }
        if kind != "init" || self.session == session {
            self.sync_path()?;
        }
        match kind.as_str() {
            "init" => {
                if self.session != session {
                    self.reset_selection();
                    self.session = session;
                    self.pins.clear();
                    self.committed = None;
                    self.selecting = false;
                    self.focused.clear();
                    self.missing = None;
                    let options = MutationObserverInit::new();
                    options.set_subtree(true);
                    options.set_child_list(true);
                    options.set_attributes(true);
                    options.set_character_data(true);
                    if let Some(root) = self.document.document_element() {
                        self.observer.observe_with_options(&root, &options)?;
                    }
                }
                self.send("ready", json!({}))?;
                self.pathname = self.pathname();
                self.path = safe_path(&self.pathname, &self.segments);
                self.send("path", json!({"path":self.path}))?;
            }
            "mode" => {
                let Some(mode) = field(&data, "selecting").as_bool() else {
                    return Ok(());
                };
                if !mode || !self.selecting {
                    self.reset_selection();
                }
                self.selecting = mode;
                self.focused.clear();
                if mode {
                    let _ = self.window.focus();
                }
            }
            "finishSelection" if self.selecting => self.finish()?,
            "pins" => {
                let pins = field(&data, "pins");
                if !Array::is_array(&pins) {
                    return Ok(());
                }
                let Some(pins) = JSON::stringify(&pins)
                    .ok()
                    .and_then(|s| s.as_string())
                    .and_then(|s| parse_pins(&s))
                else {
                    return Ok(());
                };
                let draft = field(&data, "draftId").as_string();
                self.committed.take_if(|c| !c.bind(&pins, draft));
                if let Some(label) = field(&data, "taskLabel").as_string() {
                    self.task_label = label;
                }
                if let Some(label) = field(&data, "limitLabel").as_string() {
                    self.limit_label = label;
                }
                self.pins = pins;
            }
            "focus" => {
                let Some(id) = field(&data, "id").as_string() else {
                    return Ok(());
                };
                let Some(pin) = self.pins.iter().find(|p| p.id == id) else {
                    return Ok(());
                };
                self.focused = id;
                let modal = self.modal();
                if let Some(node) = pin
                    .target
                    .members()
                    .enumerate()
                    .find_map(|(index, target)| {
                        self.locate(pin, index, target)
                            .filter(|node| modal.as_ref().is_none_or(|m| m.contains(Some(node))))
                    })
                {
                    let options = ScrollIntoViewOptions::new();
                    options.set_block(ScrollLogicalPosition::Center);
                    options.set_inline(ScrollLogicalPosition::Nearest);
                    node.scroll_into_view_with_scroll_into_view_options(&options);
                }
            }
            _ => return Ok(()),
        }
        self.schedule();
        Ok(())
    }

    fn cancel(&mut self) -> Result<(), JsValue> {
        self.cancel_gesture()?;
        self.selecting = false;
        self.reset_selection();
        self.send("cancel", json!({}))
    }

    fn event(&mut self, event: &Event) -> Result<(), JsValue> {
        let block = || {
            event.prevent_default();
            event.stop_immediate_propagation();
        };
        match event.type_().as_str() {
            "message" => {
                if let Some(message) = event.dyn_ref::<MessageEvent>() {
                    self.message(message)?;
                }
            }
            "scroll" | "resize" | "popstate" | "transitionend" | "animationend" | "pageshow" => {
                self.layout_changed()
            }
            "blur" => {
                if event
                    .target()
                    .is_some_and(|target| target.is_instance_of::<Window>())
                {
                    self.cancel_gesture()?;
                }
            }
            // The browser dispatches a compatibility click even when pointerup
            // committed the draft and the parent has already left selection mode.
            "click" | "mouseup" | "auxclick" | "contextmenu" if self.suppress_click => {
                block();
                if event.type_() == "click" || event.type_() == "auxclick" {
                    self.suppress_click = false;
                }
            }
            "pointerdown" => {
                self.suppress_click = false;
                if !self.selecting {
                    return Ok(());
                }
                block();
                self.sync_path()?;
                let Some(pointer) = event.dyn_ref::<PointerEvent>() else {
                    return Ok(());
                };
                // A fresh down for the same pointer also recovers an off-frame
                // release when the browser sent no intervening hover event.
                if self
                    .gesture
                    .as_ref()
                    .is_some_and(|g| g.id == pointer.pointer_id())
                {
                    self.cancel_gesture()?;
                    self.suppress_click = false;
                }
                if self.gesture.is_none()
                    && (pointer.button() == 0 || (pointer.button() == 2 && pointer.ctrl_key()))
                {
                    self.point = Some((pointer.client_x(), pointer.client_y()));
                    // The shield may not have mounted yet, or the page may
                    // replace its container while the iframe owns the pointer.
                    let owner = self
                        .document
                        .document_element()
                        .unwrap_or_else(|| self.overlay.host.clone().into());
                    self.gesture = Some(Gesture::begin(pointer, owner));
                    self.schedule();
                }
            }
            _ if !self.selecting => (),
            "pointermove" | "pointerup" | "pointercancel" | "lostpointercapture" => {
                block();
                let Some(pointer) = event.dyn_ref::<PointerEvent>() else {
                    return Ok(());
                };
                if self
                    .gesture
                    .as_ref()
                    .is_some_and(|g| g.id != pointer.pointer_id())
                {
                    return Ok(());
                }
                let point = (pointer.client_x(), pointer.client_y());
                match event.type_().as_str() {
                    "pointermove" => {
                        if self
                            .gesture
                            .as_ref()
                            .is_some_and(|g| g.missed_pointer_up(pointer))
                        {
                            self.cancel_gesture()?;
                        }
                        self.point = Some(point);
                        if let Some(g) = &mut self.gesture {
                            g.update(point);
                        }
                        self.schedule();
                    }
                    "pointerup" => {
                        self.suppress_click = true;
                        self.sync_path()?;
                        if let Some(mut gesture) = self.gesture.take() {
                            gesture.update(point);
                            let band = gesture.dragging.then(|| Band::new(gesture.start, point));
                            self.pick(point, band, gesture.additive)?;
                        }
                    }
                    "lostpointercapture"
                        if self
                            .gesture
                            .as_ref()
                            .is_some_and(|g| !g.lost_capture(pointer)) =>
                    {
                        ()
                    }
                    _ => self.cancel_gesture()?,
                }
            }
            "wheel" => {
                if let Some(wheel) = event.dyn_ref::<WheelEvent>()
                    && !wheel.ctrl_key()
                    && self.scroll_under_shield(wheel)
                {
                    block();
                }
            }
            "click" => {
                block();
                self.sync_path()?;
                if let Some(mouse) = event.dyn_ref::<MouseEvent>() {
                    self.pick(
                        (mouse.client_x(), mouse.client_y()),
                        None,
                        mouse.ctrl_key() || mouse.meta_key(),
                    )?;
                }
            }
            "cancel" => {
                block();
                self.cancel()?;
            }
            "keydown" => {
                let Some(keyboard) = event.dyn_ref::<KeyboardEvent>() else {
                    return Ok(());
                };
                match keyboard.key().as_str() {
                    "Enter" => {
                        block();
                        self.sync_path()?;
                        self.finish()?;
                    }
                    " " => block(),
                    "Escape" => {
                        block();
                        self.cancel()?;
                    }
                    _ => (),
                }
            }
            _ => block(),
        }
        Ok(())
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.controller.abort();
        self.window.clear_interval_with_handle(self.timer);
        if let Some(frame) = self.frame.take() {
            let _ = self.window.cancel_animation_frame(frame);
        }
        self.observer.disconnect();
        self.resize.disconnect();
        self.overlay.host.remove();
    }
}

type State = Rc<RefCell<Option<Inspector>>>;

// 관찰자와 애니메이션 콜백은 해제된 화면을 붙잡지 않는다.
fn callback(state: &State, run: fn(&mut Inspector)) -> Function {
    let weak = Rc::downgrade(state);
    Closure::<dyn Fn()>::new(move || {
        if let Some(state) = weak.upgrade()
            && let Ok(mut value) = state.try_borrow_mut()
            && let Some(inspector) = value.as_mut()
        {
            run(inspector);
        }
    })
    .into_js_value()
    .unchecked_into()
}

#[wasm_bindgen]
pub fn install(parent_origin: String, static_segments: JsValue) -> Result<JsValue, JsValue> {
    let window = web_sys::window().ok_or("미리보기 창을 찾을 수 없습니다.")?;
    let Some(parent) = window.parent()? else {
        return Ok(JsValue::UNDEFINED);
    };
    if parent == window {
        return Ok(JsValue::UNDEFINED);
    }
    let document = window
        .document()
        .ok_or("미리보기 문서를 찾을 수 없습니다.")?;
    let segments = if Array::is_array(&static_segments) {
        Array::from(&static_segments)
            .iter()
            .filter_map(|s| s.as_string())
            .collect()
    } else {
        Vec::new()
    };
    let state: State = Rc::default();
    let controller = AbortController::new()?;
    let options = AddEventListenerOptions::new();
    options.set_capture(true);
    options.set_passive(false);
    options.set_signal(&controller.signal());
    let overlay = Overlay::new(&document, &state, &options)?;
    let observer = MutationObserver::new(&callback(&state, |s| {
        if s.selecting || !s.pins.is_empty() {
            s.layout_changed();
        }
    }))?;
    let resize = ResizeObserver::new(&callback(&state, Inspector::layout_changed))?;
    let timer = window.set_interval_with_callback_and_timeout_and_arguments_0(
        &callback(&state, |s| {
            if !s.session.is_empty() && s.pathname != s.pathname() {
                s.schedule();
            }
        }),
        300,
    )?;
    let draw_frame = callback(&state, |s| {
        s.frame = None;
        let _ = s.draw();
    });
    *state.borrow_mut() = Some(Inspector {
        window: window.clone(),
        parent,
        document,
        origin: parent_origin,
        segments,
        session: String::new(),
        pins: Vec::new(),
        committed: None,
        selecting: false,
        focused: String::new(),
        point: None,
        pending: Vec::new(),
        gesture: None,
        range_scan: None,
        suppress_click: false,
        pathname: String::new(),
        path: String::new(),
        missing: None,
        overlay,
        task_label: "Task".into(),
        limit_label: "Select up to 20 elements".into(),
        controller,
        observer,
        resize,
        timer,
        frame: None,
        draw_frame,
    });
    let active = state.clone();
    let listener = Closure::<dyn Fn(Event)>::new(move |event: Event| {
        let Ok(mut current) = active.try_borrow_mut() else {
            return;
        };
        if event.type_() == "pagehide" {
            if !event
                .dyn_ref::<PageTransitionEvent>()
                .is_some_and(|e| e.persisted())
            {
                current.take();
            } else if let Some(inspector) = current.as_mut() {
                let _ = inspector.cancel_gesture();
            }
        } else if let Some(inspector) = current.as_mut() {
            let _ = inspector.event(&event);
        }
    })
    .into_js_value();
    for kind in [
        "message",
        "blur",
        "pointermove",
        "wheel",
        "pointerdown",
        "pointercancel",
        "lostpointercapture",
        "dragstart",
        "selectstart",
        "pointerup",
        "mousedown",
        "mouseup",
        "submit",
        "auxclick",
        "contextmenu",
        "dblclick",
        "cancel",
        "click",
        "keydown",
        "scroll",
        "resize",
        "popstate",
        "transitionend",
        "animationend",
        "pageshow",
        "pagehide",
    ] {
        if let Err(error) = window.add_event_listener_with_callback_and_add_event_listener_options(
            kind,
            listener.unchecked_ref(),
            &options,
        ) {
            state.borrow_mut().take();
            return Err(error);
        }
    }
    Ok(Closure::<dyn Fn()>::new(move || {
        state.borrow_mut().take();
    })
    .into_js_value())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_parent_can_start_and_use_a_session() {
        let origin = "http://localhost:4310";
        let check = |parent, from, channel, kind, session, current| {
            accepts(parent, from, origin, channel, kind, session, current)
        };
        assert!(check(true, origin, CHANNEL, "init", "abc", ""));
        assert!(check(true, origin, CHANNEL, "mode", "abc", "abc"));
        assert!(!check(false, origin, CHANNEL, "init", "abc", ""));
        assert!(!check(
            true,
            "http://localhost:43100",
            CHANNEL,
            "mode",
            "abc",
            "abc"
        ));
        assert!(!check(true, origin, "other", "init", "abc", ""));
        assert!(!check(true, origin, CHANNEL, "mode", "abc", "other"));
        assert!(!check(true, origin, CHANNEL, "init", "  ", ""));
        assert!(!check(true, origin, CHANNEL, "init", &"😀".repeat(129), ""));
    }

    #[test]
    fn identical_siblings_bind_only_to_the_draft_and_survive_save() {
        let span = json!({"path":"/home","tag":"span","selector":"span","role":"span",
            "label":"span","context":"","components":[],"rect":{"x":0,"y":0,"width":20,"height":10}});
        let mut group = span.clone();
        group["additionalTargets"] = json!([span]);
        let pins = parse_pins(
            &json!([
                {"id":"old","number":1,"target":group},
                {"id":"new","number":2,"target":group}
            ])
            .to_string(),
        )
        .unwrap();
        let mut selection = Committed {
            id: None,
            target: Target::deserialize(&group).unwrap(),
            nodes: Vec::new(),
        };
        assert!(!selection.bind(&pins, None));
        assert!(selection.bind(&pins, Some("new".into())));
        assert!(selection.bind(&pins[1..], None));
        assert!(!selection.bind(&pins[..1], Some("old".into())));
        group["additionalTargets"][0]["rect"]["x"] = json!(30);
        let changed =
            parse_pins(&json!([{"id":"new","number":2,"target":group}]).to_string()).unwrap();
        assert!(!selection.bind(&changed, None));
    }

    #[test]
    fn malformed_pins_are_rejected_together() {
        let valid = json!({"id":"a","number":1,"target":{"path":"/home","tag":"button",
            "selector":"button","role":"button","label":"보내기","context":"메시지 전달",
            "components":["SendDialog"],"attributes":{"disabled":"true"},"styles":{}}});
        assert_eq!(parse_pins(&json!([valid]).to_string()).unwrap().len(), 1);
        for invalid in [json!(1.5), json!(9007199254740992_i64), json!("1")] {
            let mut bad = valid.clone();
            bad["number"] = invalid;
            assert!(parse_pins(&json!([valid, bad]).to_string()).is_none());
        }
    }

    #[test]
    fn pins_allow_one_flat_same_path_group_up_to_twenty() {
        let child = json!({"path":"/home","tag":"input","selector":"input","role":"searchbox",
            "label":"검색","context":"","components":[]});
        let parse = |extra: Value| {
            let mut first = child.clone();
            first["additionalTargets"] = extra;
            parse_pins(&json!([{"id":"a","number":1,"target":first}]).to_string())
        };
        let pins = parse(json!(vec![child.clone(); 19])).unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].target.members().count(), 20);
        let mut other = child.clone();
        other["path"] = "/archive".into();
        let mut nested = child.clone();
        nested["additionalTargets"] = json!([child]);
        for bad in [
            json!(null),
            json!([]),
            json!([other]),
            json!([nested]),
            json!(vec![child.clone(); 20]),
        ] {
            assert!(parse(bad).is_none());
        }
    }
}
