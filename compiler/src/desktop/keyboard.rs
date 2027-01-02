//! What keys do in a window, apart from typing in a field.
//!
//! Tab goes through the widgets in the order in which the view lists them. All list items that are directly in the same
//! `Row`, `Column` or `Scroll` are one stop, and the arrow keys go through those.

use super::*;
use eframe::egui::{Event as Input, FocusDirection, Key, Modifiers};
use std::collections::HashSet;

/// How much of what is visible stays so when a key scrolls by a page.
const OVERLAP: f32 = 40.0;
const FAR: f32 = 1.0e7;

#[derive(Default)]
pub(super) struct Keyboard {
    /// Which widget had the focus last, and its place among the stops. Tab goes on from there, even if it is gone.
    last: Option<(u64, usize)>,
    /// List items that Tab stops at.
    pub items: HashSet<u64>,
    /// The `Scroll` that a key scrolls in the next frame, and how far. `None` stands for the window.
    pub scroll: Option<(Option<u64>, f32)>,
    /// What had the focus when an error covered the window.
    covered: Option<Option<Id>>,
    /// Keys pressed amid a composition. They count in the next frame if it is over by then.
    held: Vec<(Key, Modifiers)>,
}

/// The widgets with keys that a screen has.
struct Stops<'n> {
    all: Vec<u64>,
    /// The list items around the one with the focus.
    list: Vec<&'n Node>,
    /// The widget with the focus, and the `Scroll` widgets around it, from the outside in.
    focused: Option<(&'n Node, Vec<u64>)>,
    items: HashSet<u64>,
}

impl<'n> Stops<'n> {
    fn find(root: &'n Node, focused: Option<Id>, last: Option<u64>) -> Self {
        let mut stops = Stops { all: Vec::new(), list: Vec::new(), focused: None, items: HashSet::new() };
        stops.add(root, focused, last, &mut Vec::new());
        stops
    }

    fn add(&mut self, node: &'n Node, focused: Option<Id>, last: Option<u64>, scrolls: &mut Vec<u64>) {
        let has_focus = |n: &Node| focused == Some(Id::unique(n.id));
        if node.kind == Kind::Scroll {
            scrolls.push(node.id);
        }
        let items: Vec<&Node> = node.children.iter().filter(|c| c.kind == Kind::ListItem && c.enabled).collect();
        let current = items.iter().find(|i| has_focus(i));
        let stop = current.or_else(|| items.iter().find(|i| Some(i.id) == last)).or_else(|| items.iter().find(|i| i.on)).or(items.first()).map(|i| i.id);
        self.items.extend(stop);
        if current.is_some() {
            self.list = items;
        }
        for child in &node.children {
            if child.kind.holds_widgets() {
                self.add(child, focused, last, scrolls);
                continue;
            }
            let is_stop = match child.kind {
                Kind::Spacer | Kind::Text | Kind::Heading => false,
                Kind::ListItem => stop == Some(child.id),
                _ => child.enabled,
            };
            if is_stop {
                self.all.push(child.id);
                if has_focus(child) {
                    self.focused = Some((child, scrolls.clone()));
                }
            }
        }
        if node.kind == Kind::Scroll {
            scrolls.pop();
        }
    }
}

impl Keyboard {
    /// Does what the keys of this frame ask for, before anything is drawn.
    pub fn handle(&mut self, ctx: &Context, screen: &sorrel::ui::Screen, layout: &Layout, area: Vec2, is_composing: bool, events: &mut Vec<Event>) {
        self.scroll = None;
        let held = std::mem::take(&mut self.held);
        if screen.error.is_some() {
            // The message has a button of its own.
            if self.covered.is_none() {
                self.covered = Some(ctx.memory(|m| m.focused()));
            }
            return;
        }
        // For one more frame after the message closed, nothing under it can have the focus.
        if self.covered.is_some() && ctx.memory(|m| m.top_modal_layer().is_some()) {
            ctx.request_repaint();
        } else if let Some(id) = self.covered.take().flatten() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        shortcuts(ctx, &screen.root, events);
        let stops = Stops::find(&screen.root, ctx.memory(|m| m.focused()), self.last.map(|(id, _)| id));
        if let Some((node, _)) = &stops.focused {
            self.last = stops.all.iter().position(|id| *id == node.id).map(|place| (node.id, place));
        }
        self.items = stops.items.clone();
        let is_field = stops.focused.as_ref().is_some_and(|(n, _)| n.kind.is_field());
        let is_area = stops.focused.as_ref().is_some_and(|(n, _)| n.kind == Kind::TextArea);
        let pressed: Vec<(Key, Modifiers)> = ctx.input(|i| {
            let keys = i.events.iter().filter_map(|e| if let Input::Key { key, pressed: true, modifiers, .. } = e { Some((*key, *modifiers)) } else { None });
            held.into_iter().filter(|_| !is_composing).chain(keys).collect()
        });
        if is_composing {
            // The text that ends it may be in this frame, and has to reach the field before the focus moves.
            if !pressed.is_empty() {
                ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
                ctx.request_repaint();
            }
            self.held = pressed;
            return;
        }
        let mut target = stops.focused.as_ref().map(|(n, _)| n.id);
        let before = target;
        for (key, modifiers) in pressed {
            if key == Key::Tab && !modifiers.ctrl && !modifiers.alt && !modifiers.command {
                target = self.next_stop(&stops.all, target, modifiers.shift);
                ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
            } else if modifiers.any() {
                continue;
            } else if !stops.list.is_empty() {
                let Some(place) = stops.list.iter().position(|n| Some(n.id) == target) else { continue };
                let page = stops.focused.as_ref().and_then(|(_, scrolls)| scrolls.last()).and_then(|id| layout.rects.get(id)).map_or(area.y, |r| r.height());
                let page = ((page / LINE) as usize).saturating_sub(1).max(1);
                let last = stops.list.len() - 1;
                let next = match key {
                    Key::ArrowUp => place.saturating_sub(1),
                    Key::ArrowDown => (place + 1).min(last),
                    Key::PageUp => place.saturating_sub(page),
                    Key::PageDown => (place + page).min(last),
                    Key::Home => 0,
                    Key::End => last,
                    _ => continue,
                };
                target = Some(stops.list[next].id);
                // Otherwise `egui` moves on from there.
                ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
            } else if !is_area {
                let distance = |height: f32| match key {
                    Key::PageUp => (height - OVERLAP).max(LINE),
                    Key::PageDown => -(height - OVERLAP).max(LINE),
                    Key::Home if !is_field => FAR,
                    Key::End if !is_field => -FAR,
                    _ => 0.0,
                };
                let around = stops.focused.as_ref().map_or(&[][..], |(_, scrolls)| &scrolls[..]);
                if let Some((which, height)) = scrolled(&screen.root, layout, area, around)
                    && distance(height) != 0.0
                {
                    self.scroll = Some((which, distance(height)));
                }
            }
        }
        if let Some(id) = target
            && target != before
        {
            // A list item that gets the focus is the stop of its list from now on.
            if let Some(old) = before.filter(|_| stops.list.iter().any(|n| n.id == id)) {
                self.items.remove(&old);
                self.items.insert(id);
            }
            ctx.memory_mut(|m| m.request_focus(Id::unique(id)));
        }
    }

    /// Lets Tab go on from a widget that was used, also with the mouse, which does not give it the focus.
    pub fn used(&mut self, root: &Node, id: u64) {
        let stops = Stops::find(root, None, Some(id));
        if let Some(place) = stops.all.iter().position(|other| *other == id) {
            self.last = Some((id, place));
        }
    }

    fn next_stop(&self, all: &[u64], from: Option<u64>, back: bool) -> Option<u64> {
        let len = all.len();
        if len == 0 {
            return None;
        }
        let place = |id: u64| all.iter().position(|other| *other == id);
        let next = match (from.or(self.last.map(|(id, _)| id)).and_then(place), self.last) {
            (Some(at), _) => if back { at + len - 1 } else { at + 1 },
            // What had the focus is gone, and what came after it has its place now.
            (None, Some((_, gap))) => if back { gap.min(len) + len - 1 } else { gap },
            (None, None) => if back { len - 1 } else { 0 },
        };
        Some(all[next % len])
    }
}

/// Which part of a window keys scroll, and the height of what is visible of it.
fn scrolled(root: &Node, layout: &Layout, area: Vec2, around: &[u64]) -> Option<(Option<u64>, f32)> {
    let height = |id: u64| {
        let (rect, content) = (layout.rects.get(&id)?, layout.contents.get(&id)?);
        (content.y > rect.height() + 0.5).then(|| rect.height())
    };
    if let Some(found) = around.iter().rev().find_map(|id| Some((Some(*id), height(*id)?))) {
        return Some(found);
    }
    if layout.height > area.y + 0.5 {
        return Some((None, area.y));
    }
    fn first(node: &Node, height: &dyn Fn(u64) -> Option<f32>) -> Option<(Option<u64>, f32)> {
        height(node.id).map(|h| (Some(node.id), h)).or_else(|| node.children.iter().find_map(|c| first(c, height)))
    }
    first(root, &height)
}

/// Uses the buttons whose shortcuts were pressed, and takes those keys away from everything else.
fn shortcuts(ctx: &Context, root: &Node, events: &mut Vec<Event>) {
    fn find<'n>(node: &'n Node, found: &mut Vec<&'n Node>) {
        if node.shortcut.is_some() {
            found.push(node);
        }
        node.children.iter().for_each(|c| find(c, found));
    }
    let mut buttons = Vec::new();
    find(root, &mut buttons);
    if buttons.is_empty() {
        return;
    }
    // If two have the same, the first one that can be used counts.
    buttons.sort_by_key(|b| !b.enabled);
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let Input::Key { key, pressed: true, repeat, modifiers, .. } = event else { return true };
            let is_it = |b: &&&Node| {
                b.shortcut.as_ref().is_some_and(|s| {
                    Key::from_name(&s.key) == Some(*key) && s.ctrl == modifiers.command && s.shift == modifiers.shift && s.alt == modifiers.alt
                })
            };
            let Some(button) = buttons.iter().find(is_it) else { return true };
            // Holding the keys down uses it only once.
            if button.enabled && !repeat {
                events.push(Event::Click(button.id));
            }
            false
        });
    });
}
