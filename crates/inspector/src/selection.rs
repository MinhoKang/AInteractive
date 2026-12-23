use crate::{
    Inspector,
    locator::{CONTROLS, capture, selectable, visible},
};
use serde::Deserialize;
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Element, Node, NodeList, PointerEvent, Window};

pub const LIMIT: usize = 20;
type Point = (i32, i32);

pub struct Gesture {
    pub id: i32,
    pub start: Point,
    pub additive: bool,
    pub dragging: bool,
    buttons_reported_at_down: bool,
    owner: Element,
    progress: Option<Progress>,
}

impl Gesture {
    pub fn begin(event: &PointerEvent, owner: Element) -> Self {
        let id = event.pointer_id();
        let _ = owner.set_pointer_capture(id);
        Self {
            id,
            start: (event.client_x(), event.client_y()),
            additive: event.ctrl_key() || event.meta_key(),
            dragging: false,
            buttons_reported_at_down: event.buttons() != 0,
            owner,
            progress: None,
        }
    }

    pub fn missed_pointer_up(&self, event: &PointerEvent) -> bool {
        event.pointer_type() == "mouse"
            && missed_mouse_up(
                self.buttons_reported_at_down,
                event.buttons(),
                self.owner.has_pointer_capture(self.id),
            )
    }

    pub fn lost_capture(&self, event: &PointerEvent) -> bool {
        // A touch target can lose implicit capture to our explicit capture.
        !self.owner.is_connected()
            || (!self.owner.has_pointer_capture(self.id)
                && event
                    .target()
                    .is_some_and(|target| target.dyn_ref::<Element>() == Some(&self.owner)))
    }

    pub fn update(&mut self, point: Point) {
        self.dragging |= is_drag(self.start, point);
    }
}

impl Drop for Gesture {
    fn drop(&mut self) {
        let _ = self.owner.release_pointer_capture(self.id);
    }
}

fn missed_mouse_up(buttons_reported_at_down: bool, buttons: u16, has_capture: bool) -> bool {
    // WKWebView can report zero buttons throughout a native drag.
    buttons_reported_at_down && buttons == 0 && !has_capture
}

fn is_drag(a: Point, b: Point) -> bool {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)) >= 5
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl Band {
    pub fn new(a: Point, b: Point) -> Self {
        Self {
            left: a.0.min(b.0).into(),
            top: a.1.min(b.1).into(),
            width: a.0.abs_diff(b.0).max(1).into(),
            height: a.1.abs_diff(b.1).max(1).into(),
        }
    }

    fn overlap(&self, left: f64, top: f64, right: f64, bottom: f64) -> Option<Self> {
        let left = left.max(self.left);
        let top = top.max(self.top);
        let width = right.min(self.left + self.width) - left;
        let height = bottom.min(self.top + self.height) - top;
        (width > 0. && height > 0.).then_some(Self {
            left,
            top,
            width,
            height,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Issue {
    Overflow,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Progress {
    count: usize,
    issue: Option<Issue>,
}

impl Progress {
    // The parent accepts counts up to LIMIT. Overflow rejects the whole range.
    fn message(self, preview: bool) -> Value {
        let mut data = json!({"count": self.count});
        if preview {
            data["preview"] = true.into();
        }
        match self.issue {
            Some(Issue::Overflow) => data["overflow"] = true.into(),
            Some(Issue::Invalid) => data["invalid"] = true.into(),
            None => (),
        }
        data
    }
}

fn preview_progress<T: Clone + PartialEq>(pending: &[T], hits: Result<Vec<T>, Issue>) -> Progress {
    let mut union = pending.to_vec();
    let issue = hits.and_then(|nodes| merge(&mut union, nodes, false)).err();
    Progress {
        count: if issue == Some(Issue::Overflow) {
            LIMIT
        } else {
            union.len()
        },
        issue,
    }
}

type Hits = Vec<(Element, Band)>;
const FRAME_BUDGET: usize = 1024;
const SEMANTIC: &str = "[data-ai-label],[data-ai-component],img,svg,video,canvas,[role=img]";
const TEXT_BLOCKS: &str = "h1,h2,h3,h4,h5,h6,p,li,label,[role=heading]";
const ORDINARY: &str = "div,span,strong,em,small,td,th,dt,dd,code,pre,section,article,aside,header,footer,main,nav,figure,figcaption,b,i,a";

fn has_text(value: &str) -> bool {
    value
        .chars()
        .any(|ch| !ch.is_whitespace() && !matches!(ch, '\u{200b}' | '\u{feff}'))
}

fn direct_text(node: &Element) -> bool {
    let mut child = node.first_child();
    while let Some(part) = child {
        if part.node_type() == Node::TEXT_NODE
            && part.node_value().is_some_and(|text| has_text(&text))
        {
            return true;
        }
        child = part.next_sibling();
    }
    false
}

fn painted_leaf(window: &Window, node: &Element) -> bool {
    let Ok(Some(style)) = window.get_computed_style(node) else {
        return false;
    };
    let css = |key| style.get_property_value(key).unwrap_or_default();
    !matches!(
        css("background-color").as_str(),
        "" | "transparent" | "rgba(0, 0, 0, 0)"
    ) || css("background-image") != "none"
        || css("box-shadow") != "none"
        || [
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ]
        .iter()
        .any(|key| css(key) != "0px")
}

// Cache only viewport geometry for this gesture. A new band reuses the reverse
// DOM traversal, but still checks exposure in the actual intersection.
pub(super) struct RangeScan {
    root: Element,
    nodes: NodeList,
    remaining: u32,
    viewport: Band,
    visible: Vec<(Element, Band)>,
    band: Band,
    checked: usize,
    hits: Hits,
}

impl RangeScan {
    fn new(root: &Element, viewport: Band, band: Band) -> Result<Self, Issue> {
        let nodes = root
            .query_selector_all(&format!("{CONTROLS},{SEMANTIC},{TEXT_BLOCKS},{ORDINARY}"))
            .map_err(|_| Issue::Invalid)?;
        Ok(Self {
            root: root.clone(),
            remaining: nodes.length(),
            nodes,
            viewport,
            visible: Vec::new(),
            band,
            checked: 0,
            hits: Vec::new(),
        })
    }

    fn advance(
        &mut self,
        inspector: &Inspector,
        band: Band,
        mut budget: usize,
    ) -> Result<bool, Issue> {
        if self.band != band {
            self.band = band;
            self.checked = 0;
            self.hits.clear();
        }
        while self.hits.len() <= LIMIT {
            if self.checked == self.visible.len() && self.remaining == 0 {
                return Ok(true);
            }
            if budget == 0 {
                return Ok(false);
            }
            let cached = self.checked < self.visible.len();
            if !cached {
                budget -= 1;
                self.remaining -= 1;
                let node: Element = self
                    .nodes
                    .item(self.remaining)
                    .ok_or(Issue::Invalid)?
                    .unchecked_into();
                if node == *inspector.overlay.host {
                    continue;
                }
                let r = node.get_bounding_client_rect();
                if self
                    .viewport
                    .overlap(r.left(), r.top(), r.right(), r.bottom())
                    .is_none()
                {
                    continue;
                }
                self.visible.push((
                    node,
                    Band {
                        left: r.left(),
                        top: r.top(),
                        width: r.width(),
                        height: r.height(),
                    },
                ));
            }
            let (node, rect) = &self.visible[self.checked];
            self.checked += 1;
            let Some(area) = band.overlap(
                rect.left,
                rect.top,
                rect.left + rect.width,
                rect.top + rect.height,
            ) else {
                continue;
            };
            // Cached off-band rectangles need no DOM calls.
            if cached {
                budget -= 1;
            }
            if self
                .hits
                .iter()
                .any(|(child, _)| node.contains(Some(child)))
                || selectable(node.clone()) != *node
            {
                continue;
            }
            let control = node.matches(CONTROLS).unwrap_or(false);
            if !control {
                let children = node.child_element_count() > 0;
                let text = direct_text(node);
                // Keep a text label and its decorative icon together. Never
                // collapse an interactive child into its surrounding text.
                if node.matches("svg,i,span,img").unwrap_or(false)
                    && !node
                        .matches("[data-ai-label],[data-ai-component]")
                        .unwrap_or(false)
                    && node.parent_element().is_some_and(|parent| {
                        (parent.matches(ORDINARY).unwrap_or(false)
                            || parent.matches(TEXT_BLOCKS).unwrap_or(false))
                            && direct_text(&parent)
                    })
                {
                    continue;
                }
                if !text && !node.matches(SEMANTIC).unwrap_or(false) {
                    let meaningful = if children {
                        node.matches(TEXT_BLOCKS).unwrap_or(false)
                            && node.text_content().is_some_and(|text| has_text(&text))
                    } else {
                        painted_leaf(&inspector.window, node)
                    };
                    if !meaningful {
                        continue;
                    }
                }
                // A drag in empty space inside a card should not pick the card.
                if children
                    && !text
                    && area == band
                    && (rect.width > band.width || rect.height > band.height)
                {
                    continue;
                }
            }
            if visible(&inspector.window, node) && inspector.exposed(node, &area) {
                self.hits.push((node.clone(), *rect));
            }
        }
        Err(Issue::Overflow)
    }
}

// Apply a range atomically. A rejected gesture must leave the earlier picks intact.
fn merge<T: PartialEq>(pending: &mut Vec<T>, hits: Vec<T>, toggle: bool) -> Result<(), Issue> {
    if hits.is_empty() {
        return Err(Issue::Invalid);
    }
    let before = pending.len();
    for hit in hits {
        if let Some(i) = pending.iter().position(|item| *item == hit) {
            if toggle {
                pending.remove(i);
            }
        } else if pending.len() == LIMIT {
            pending.truncate(before);
            return Err(Issue::Overflow);
        } else {
            pending.push(hit);
        }
    }
    Ok(())
}

fn group(mut targets: Vec<Value>) -> Value {
    let rest = targets.split_off(1);
    let mut first = targets.remove(0);
    if !rest.is_empty() {
        first["additionalTargets"] = Value::Array(rest);
    }
    first
}

impl Inspector {
    pub fn reset_selection(&mut self) {
        self.suppress_click |= self.gesture.is_some();
        self.gesture = None;
        self.range_scan = None;
        self.pending.clear();
        self.point = None;
        self.schedule();
    }

    fn report(&self, issue: Option<Issue>) -> Result<(), JsValue> {
        self.send(
            "selection",
            Progress {
                count: self.pending.len(),
                issue,
            }
            .message(false),
        )
    }

    pub(super) fn cancel_gesture(&mut self) -> Result<(), JsValue> {
        let Some(gesture) = self.gesture.take() else {
            return Ok(());
        };
        self.range_scan = None;
        self.point = None;
        self.suppress_click = true;
        self.schedule();
        if gesture.dragging {
            self.report(None)?;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), JsValue> {
        if self.pending.is_empty() || self.gesture.is_some() {
            return Ok(());
        }
        let mut targets = Vec::new();
        let modal = self.modal();
        for node in &self.pending {
            if !node.is_connected()
                || modal.as_ref().is_some_and(|m| !m.contains(Some(node)))
                || !visible(&self.window, node)
                || node.get_client_rects().length() == 0
            {
                self.reset_selection();
                return self.report(Some(Issue::Invalid));
            }
            targets.push(capture(&self.window, node, &self.path)?);
        }
        let target = group(targets);
        self.send("selected", json!({"target": target}))?;
        self.committed = crate::Target::deserialize(&target)
            .ok()
            .map(|target| crate::Committed {
                id: None,
                target,
                nodes: std::mem::take(&mut self.pending),
            });
        self.selecting = false;
        self.reset_selection();
        Ok(())
    }

    pub fn pick(
        &mut self,
        point: Point,
        band: Option<Band>,
        additive: bool,
    ) -> Result<(), JsValue> {
        self.point = Some(point);
        self.schedule();
        let hits = match band {
            Some(area) => self
                .modal()
                .or_else(|| self.document.body().map(Into::into))
                .ok_or(Issue::Invalid)
                .and_then(|root| self.range(&root, area, usize::MAX))
                .and_then(|hits| hits.ok_or(Issue::Invalid))
                .map(|hits| hits.into_iter().map(|(node, _)| node).collect()),
            None => Ok(self.hit(point.0, point.1).into_iter().collect()),
        };
        self.range_scan = None;
        let result =
            hits.and_then(|hits| merge(&mut self.pending, hits, additive && band.is_none()));
        if additive || result.is_err() || band.is_some() {
            self.report(result.err())?;
        }
        if !additive && result.is_ok() {
            self.finish()?;
        }
        Ok(())
    }

    pub(super) fn preview(
        &mut self,
        root: &Element,
        band: Band,
    ) -> Result<(Vec<Band>, bool), JsValue> {
        let hits = match self.range(root, band, FRAME_BUDGET) {
            Ok(None) => {
                self.schedule();
                return Ok((Vec::new(), false));
            }
            Ok(Some(hits)) => Ok(hits),
            Err(issue) => Err(issue),
        };
        let progress = preview_progress(
            &self.pending,
            hits.as_ref()
                .map(|nodes| nodes.iter().map(|(node, _)| node.clone()).collect())
                .map_err(|issue| *issue),
        );
        if let Some(gesture) = &mut self.gesture
            && gesture.progress != Some(progress)
        {
            gesture.progress = Some(progress);
            self.send("selection", progress.message(true))?;
        }
        let outlines = hits
            .unwrap_or_default()
            .into_iter()
            .filter(|(node, _)| !self.pending.contains(node))
            .map(|(_, rect)| rect)
            .collect();
        Ok((outlines, progress.issue == Some(Issue::Overflow)))
    }

    fn range(&mut self, root: &Element, band: Band, budget: usize) -> Result<Option<Hits>, Issue> {
        let viewport = Band {
            left: 0.,
            top: 0.,
            width: self
                .window
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .ok_or(Issue::Invalid)?,
            height: self
                .window
                .inner_height()
                .ok()
                .and_then(|v| v.as_f64())
                .ok_or(Issue::Invalid)?,
        };
        let band = band
            .overlap(0., 0., viewport.width, viewport.height)
            .ok_or(Issue::Invalid)?;
        let mut scan = match self.range_scan.take() {
            Some(scan) if scan.root == *root && scan.viewport == viewport => scan,
            _ => RangeScan::new(root, viewport, band)?,
        };
        let shield = self.overlay.shield.style();
        shield
            .set_property("pointer-events", "none")
            .map_err(|_| Issue::Invalid)?;
        let result = scan.advance(self, band, budget);
        let _ = shield.set_property("pointer-events", "auto");
        let hits = result.map(|done| done.then(|| scan.hits.iter().rev().cloned().collect()));
        self.range_scan = Some(scan);
        hits
    }

    fn exposed(&self, node: &Element, area: &Band) -> bool {
        let mut ancestor = Some(node.clone());
        while let Some(el) = ancestor {
            if self
                .window
                .get_computed_style(&el)
                .ok()
                .flatten()
                .and_then(|s| s.get_property_value("opacity").ok())
                .as_deref()
                == Some("0")
            {
                return false;
            }
            ancestor = el.parent_element();
        }
        let disabled = node
            .matches(":disabled,[aria-disabled=true]")
            .unwrap_or(false);
        [
            (0.5, 0.5),
            (0.15, 0.15),
            (0.85, 0.85),
            (0.15, 0.85),
            (0.85, 0.15),
        ]
        .into_iter()
        .any(|(x, y)| {
            self.document
                .element_from_point(
                    (area.left + area.width * x) as f32,
                    (area.top + area.height * y) as f32,
                )
                .is_some_and(|top| {
                    node.contains(Some(&top)) || (disabled && top.contains(Some(node)))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_buttons_only_signal_missed_release_after_reliable_down_without_capture() {
        assert!(!missed_mouse_up(false, 0, true));
        assert!(!missed_mouse_up(false, 0, false));
        assert!(!missed_mouse_up(true, 0, true));
        assert!(!missed_mouse_up(true, 1, false));
        assert!(missed_mouse_up(true, 0, false));
    }

    #[test]
    fn jitter_is_click_and_reverse_drag_uses_the_same_area() {
        assert!(!is_drag((5, 6), (9, 5)));
        assert!(is_drag((5, 6), (10, 5)));
        let area = Band::new((90, 70), (10, 20));
        assert_eq!(area, Band::new((10, 20), (90, 70)));
        assert_eq!(area.overlap(90., 50., 100., 60.), None);
        assert_eq!(
            area.overlap(75., 50., 110., 80.),
            Some(Band::new((75, 50), (90, 70)))
        );
    }

    #[test]
    fn toggle_click_and_union_drag_preserve_pick_order() {
        let mut pending = vec![2, 1];
        merge(&mut pending, vec![2], true).unwrap();
        assert_eq!(pending, [1]);
        merge(&mut pending, vec![3], true).unwrap();
        merge(&mut pending, vec![1, 2, 3], false).unwrap();
        assert_eq!(pending, [1, 3, 2]);
        merge(&mut pending, vec![1], false).unwrap();
        assert_eq!(pending, [1, 3, 2]);
    }

    #[test]
    fn empty_or_oversized_gestures_do_not_partially_apply() {
        let mut pending: Vec<_> = (0..19).collect();
        let before = pending.clone();
        assert_eq!(merge(&mut pending, vec![], false), Err(Issue::Invalid));
        assert_eq!(
            merge(&mut pending, vec![18, 19, 20], false),
            Err(Issue::Overflow)
        );
        assert_eq!(pending, before);
        merge(&mut pending, vec![19], false).unwrap();
        assert_eq!(pending.len(), 20);
    }

    #[test]
    fn preview_counts_union_without_toggling_or_changing_pending() {
        let pending = [4, 1];
        let progress = preview_progress(&pending, Ok(vec![1, 2, 4, 2]));
        assert_eq!(progress.message(true), json!({"count":3,"preview":true}));
        assert_eq!(progress, preview_progress(&pending, Ok(vec![4, 1, 3])));
        assert_eq!(progress.message(false), json!({"count":3}));
        assert_eq!(pending, [4, 1]);
    }

    #[test]
    fn preview_rejects_empty_and_oversize_ranges_and_restores_regular_progress() {
        let pending: Vec<_> = (0..19).collect();
        let full = preview_progress(&pending, Ok(vec![18, 19]));
        assert_eq!(full.message(true), json!({"count":20,"preview":true}));
        let overflow = preview_progress(&pending, Ok(vec![18, 19, 20]));
        assert_eq!(overflow, preview_progress(&pending, Err(Issue::Overflow)));
        assert_eq!(
            overflow.message(true),
            json!({"count":20,"preview":true,"overflow":true})
        );
        let empty = preview_progress(&pending, Ok(vec![]));
        assert_eq!(
            empty.message(true),
            json!({"count":19,"preview":true,"invalid":true})
        );
        assert_eq!(
            Progress {
                count: pending.len(),
                issue: None
            }
            .message(false),
            json!({"count":19})
        );
    }

    #[test]
    fn text_candidates_ignore_indentation_and_invisible_spacers() {
        assert!(!has_text(" \n\t\u{00a0}\u{200b}\u{feff}"));
        assert!(has_text("  검색 \n"));
    }

    #[test]
    fn single_stays_flat_and_group_uses_first_pick() {
        let first = json!({"path":"/home","label":"search"});
        let next = json!({"path":"/home","label":"send"});
        assert_eq!(group(vec![first.clone()]), first);
        let grouped = group(vec![first, next.clone()]);
        assert_eq!(grouped["label"], "search");
        assert_eq!(grouped["additionalTargets"], json!([next]));
    }
}
