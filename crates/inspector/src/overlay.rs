use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
use wasm_bindgen::prelude::*;
use web_sys::{
    AddEventListenerOptions, Document, Element, Event, HtmlElement, ShadowRoot, ShadowRootInit,
    ShadowRootMode, WheelEvent,
};

use crate::{
    Inspector, State,
    locator::{selectable, visible},
    selection::Band,
};

pub struct Overlay {
    pub host: HtmlElement,
    shadow: ShadowRoot,
    outlines: HtmlElement,
    pub(super) shield: HtmlElement,
    badges: HashMap<(String, usize), HtmlElement>,
    observed: Vec<Element>,
}

impl Overlay {
    pub fn new(
        document: &Document,
        state: &State,
        options: &AddEventListenerOptions,
    ) -> Result<Self, JsValue> {
        let div = || {
            document
                .create_element("div")
                .map(JsCast::unchecked_into::<HtmlElement>)
        };
        let host = div()?;
        host.style().set_css_text("all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;z-index:2147483647!important");
        let shadow = host.attach_shadow(&ShadowRootInit::new(ShadowRootMode::Closed))?;
        let outlines = div()?;
        outlines.style().set_css_text("pointer-events:none");
        let shield = div()?;
        shield.style().set_css_text(
            "position:fixed;inset:0;cursor:crosshair;pointer-events:auto;user-select:none;touch-action:none",
        );
        shadow.append_child(&outlines)?;
        shadow.append_child(&shield)?;
        let weak = Rc::downgrade(state);
        let click = Closure::<dyn Fn(Event)>::new(move |event: Event| {
            if let Some(id) = event
                .target()
                .and_then(|n| n.dyn_into::<Element>().ok())
                .and_then(|el| el.get_attribute("data-pin"))
                && let Some(state) = weak.upgrade()
                && let Ok(value) = state.try_borrow()
                && let Some(s) = value.as_ref()
                && !s.selecting
                && s.pins.iter().any(|pin| pin.id == id)
            {
                event.stop_propagation();
                let _ = s.send("pin", json!({"id":id}));
            }
        })
        .into_js_value();
        shadow.add_event_listener_with_callback_and_add_event_listener_options(
            "click",
            click.unchecked_ref(),
            options,
        )?;
        Ok(Self {
            host,
            shadow,
            outlines,
            shield,
            badges: HashMap::new(),
            observed: Vec::new(),
        })
    }

    fn mark(&self, document: &Document, area: Band, style: &str) -> Result<(), JsValue> {
        let el: HtmlElement = document.create_element("div")?.unchecked_into();
        el.style().set_css_text(&format!(
            "position:fixed;pointer-events:none;left:{}px;top:{}px;width:{}px;height:{}px;{}",
            area.left, area.top, area.width, area.height, style
        ));
        self.outlines.append_child(&el)?;
        Ok(())
    }

    fn badge(
        &mut self,
        document: &Document,
        key: &(String, usize),
    ) -> Result<&HtmlElement, JsValue> {
        if !self.badges.contains_key(key) {
            let button: HtmlElement = document.create_element("button")?.unchecked_into();
            button.set_attribute("type", "button")?;
            button.set_attribute("data-pin", &key.0)?;
            button.set_tab_index(-1);
            self.shadow.append_child(&button)?;
            self.badges.insert(key.clone(), button);
        }
        Ok(&self.badges[key])
    }
}

impl Inspector {
    fn under_shield(&self, x: i32, y: i32) -> Option<Element> {
        let shield = self.overlay.shield.style();
        shield.set_property("pointer-events", "none").ok()?;
        let node = self.document.element_from_point(x as f32, y as f32);
        shield.set_property("pointer-events", "auto").ok()?;
        node.filter(|n| *n != *self.overlay.host)
    }

    // A fixed shield would otherwise route wheel events past scrollable lists.
    pub(super) fn scroll_under_shield(&self, wheel: &WheelEvent) -> bool {
        let mut next = self.under_shield(wheel.client_x(), wheel.client_y());
        while let Some(node) = next {
            if node.local_name() == "body" {
                break;
            }
            let dx = wheel.delta_x();
            let dy = wheel.delta_y();
            let can_move = |delta: f64, pos: i32, max: i32| {
                (delta < 0. && pos > 0) || (delta > 0. && pos < max)
            };
            let x = can_move(
                dx,
                node.scroll_left(),
                node.scroll_width() - node.client_width(),
            );
            let y = can_move(
                dy,
                node.scroll_top(),
                node.scroll_height() - node.client_height(),
            );
            if (x || y)
                && let Ok(Some(style)) = self.window.get_computed_style(&node)
            {
                let scrolls = |axis: &str| {
                    matches!(
                        style.get_property_value(axis).as_deref(),
                        Ok("auto" | "scroll" | "overlay")
                    )
                };
                if (x && scrolls("overflow-x")) || (y && scrolls("overflow-y")) {
                    let unit = match wheel.delta_mode() {
                        1 => 16.,
                        2 => f64::from(node.client_height()),
                        _ => 1.,
                    };
                    node.scroll_by_with_x_and_y(dx * unit, dy * unit);
                    return true;
                }
            }
            next = node.parent_element();
        }
        false
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Element> {
        let node = self.under_shield(x, y)?;
        // pointer-events가 꺼진 비활성 컨트롤은 실제 좌표와 상위 영역을 함께 확인한다.
        let region = node
            .closest("dialog,[role=dialog],[role=alertdialog]")
            .ok()
            .flatten();
        let selector = ":disabled,[aria-disabled=true]";
        let disabled = match region {
            Some(dialog) => dialog.query_selector_all(selector),
            None => self.document.query_selector_all(selector),
        }
        .ok()?;
        for i in 0..disabled.length() {
            let control: Element = disabled.item(i)?.unchecked_into();
            if !control
                .matches("button,input,textarea,select,[role=button]")
                .ok()?
                || !node.contains(Some(&control))
                || !visible(&self.window, &control)
            {
                continue;
            }
            let rect = control.get_bounding_client_rect();
            if (rect.left()..rect.right()).contains(&f64::from(x))
                && (rect.top()..rect.bottom()).contains(&f64::from(y))
            {
                return Some(control);
            }
        }
        Some(selectable(node))
    }

    pub(super) fn modal(&self) -> Option<Element> {
        self.document
            .query_selector_all("dialog:modal")
            .ok()
            .and_then(|nodes| {
                nodes
                    .item(nodes.length().checked_sub(1)?)
                    .map(JsCast::unchecked_into::<Element>)
            })
    }

    pub fn draw(&mut self) -> Result<(), JsValue> {
        self.sync_path()?;
        let modal = self.modal();
        let Some(container) = modal
            .clone()
            .or_else(|| self.document.body().map(Into::into))
        else {
            return Ok(());
        };
        let host = &self.overlay.host;
        if !self.selecting && self.pins.is_empty() {
            host.remove();
        } else if host.parent_element().as_ref() != Some(&container) {
            container.append_child(host)?;
            if host.matches(":popover-open") == Ok(false) {
                let _ = host.set_popover(Some("manual"));
                let _ = host.show_popover();
            }
        }
        self.overlay.shield.set_hidden(!self.selecting);
        self.overlay.outlines.set_text_content(None);
        let mut highlights = Vec::new();
        if self.selecting {
            highlights.extend(self.pending.iter().cloned());
            if let Some(point) = self.point {
                if let Some(g) = self.gesture.as_ref().filter(|g| g.dragging) {
                    let band = Band::new(g.start, point);
                    let (outlines, overflow) = self.preview(&container, band)?;
                    let style = if overflow {
                        "outline:2px dashed #dc2626;background:#dc262622"
                    } else {
                        "outline:1px dashed #272c33;background:#40485222"
                    };
                    self.overlay.mark(&self.document, band, style)?;
                    if overflow {
                        let warning: HtmlElement =
                            self.document.create_element("div")?.unchecked_into();
                        warning.set_text_content(Some(&self.limit_label));
                        warning.style().set_css_text("position:fixed;top:8px;left:8px;background:#b91c1c;color:white;padding:6px 10px;border-radius:5px;font:600 13px sans-serif;pointer-events:none");
                        self.overlay.outlines.append_child(&warning)?;
                    } else {
                        for rect in outlines {
                            self.overlay.mark(&self.document, rect,
                                "outline:2px solid #0891b2;box-shadow:0 0 0 1px white;background:#06b6d42b")?;
                        }
                    }
                    // Keep the existing pin observers. Temporary hits must never
                    // trigger ResizeObserver or repeat pin location on each move.
                    for node in highlights {
                        if node.is_connected() && container.contains(Some(&node)) {
                            self.overlay.mark(&self.document, bounds(&node.get_bounding_client_rect()),
                                "outline:2px solid #272c33;box-shadow:0 0 0 3px white;background:#4048522b")?;
                        }
                    }
                    return Ok(());
                } else if let Some(node) = self.hit(point.0, point.1)
                    && !self.pending.contains(&node)
                {
                    let r = node.get_bounding_client_rect();
                    self.overlay.mark(
                        &self.document,
                        bounds(&r),
                        "outline:2px dashed #404852;background:#4048521a",
                    )?;
                }
            }
        }
        let mut active = HashSet::new();
        let mut nodes: Vec<Element> = Vec::new();
        let mut missing = Vec::new();
        let width = self.window.inner_width()?.as_f64().unwrap_or_default();
        for pin in &self.pins {
            let mut incomplete = false;
            for (index, target) in pin.target.members().enumerate() {
                let Some(node) = self
                    .locate(pin, index, target)
                    .filter(|node| modal.as_ref().is_none_or(|m| m.contains(Some(node))))
                else {
                    incomplete = true;
                    continue;
                };
                let key = (pin.id.clone(), index);
                if !self.selecting && self.focused == pin.id {
                    highlights.push(node.clone());
                }
                let button = self.overlay.badge(&self.document, &key)?;
                active.insert(key);
                let rect = node.get_bounding_client_rect();
                let offset = nodes.iter().filter(|&n| n == &node).count() as f64 * 26.;
                nodes.push(node);
                let left = (width - 24.).min(rect.right() - 8.) - offset;
                let top = rect.top() - 8.;
                let pointer = if self.selecting { "none" } else { "auto" };
                button.set_text_content(Some(&pin.number.to_string()));
                button
                    .set_attribute("aria-label", &format!("{} {}", self.task_label, pin.number))?;
                button.style().set_css_text(&format!("position:fixed;left:{left}px;top:{top}px;pointer-events:{pointer};cursor:pointer;background:#272c33;color:white;border:2px solid white;border-radius:7px;height:24px;min-width:24px;font:bold 12px sans-serif;padding:0 3px"));
            }
            if incomplete {
                missing.push(pin.id.clone());
            }
        }
        self.overlay.badges.retain(|id, button| {
            let keep = active.contains(id);
            if !keep {
                button.remove();
            }
            keep
        });
        for node in highlights {
            if node.is_connected() && modal.as_ref().is_none_or(|m| m.contains(Some(&node))) {
                self.overlay.mark(
                    &self.document,
                    bounds(&node.get_bounding_client_rect()),
                    "outline:2px solid #272c33;box-shadow:0 0 0 3px white;background:#4048522b",
                )?;
                nodes.push(node);
            }
        }
        let observed = &mut self.overlay.observed;
        observed.retain(|node| {
            let keep = nodes.contains(node);
            if !keep {
                self.resize.unobserve(node);
            }
            keep
        });
        for node in nodes {
            if !observed.contains(&node) {
                self.resize.observe(&node);
                observed.push(node);
            }
        }
        if self.missing.as_ref() != Some(&missing) {
            self.send("missing", json!({"ids":missing}))?;
            self.missing = Some(missing);
        }
        Ok(())
    }
}

fn bounds(r: &web_sys::DomRect) -> Band {
    Band {
        left: r.left(),
        top: r.top(),
        width: r.width(),
        height: r.height(),
    }
}
