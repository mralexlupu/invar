//! Draws windows. Layout and widgets are Sorrel's own; `egui` supplies text, input and accessibility.

use eframe::egui::{
    self, Align2, Color32, Context, CursorIcon, FontId, Galley, Id, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, Vec2, ViewportCommand, WidgetInfo, pos2, vec2,
};
use sorrel::ui::{Ask, Event, Frontend, Kind, News, Node, Session};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod keyboard;

const MARGIN: f32 = 14.0;
/// The height of buttons, fields and other widgets with one line of text.
const LINE: f32 = 30.0;
const BUTTON_PADDING: f32 = 14.0;
const ITEM_PADDING: f32 = 10.0;
const TICK_BOX: f32 = 18.0;
const TICK_GAP: f32 = 8.0;
const CORNER: f32 = 6.0;
const SCROLL_BAR: f32 = 12.0;
const TEXT_SIZE: f32 = 14.5;
const HEADING_SIZE: f32 = 21.0;
/// How often to tell the program that time passes, so that dates stay right.
const REFRESH: Duration = Duration::from_secs(60);
/// The first time comes soon after an event, because by then a save may have failed.
const SETTLE: Duration = Duration::from_secs(1);
/// How long a frame waits for the program, so that what is quick shows its result at once. This is more than the program
/// gives a handler that waits for something. A program that computes for longer does not hold up the window.
const PATIENCE: Duration = Duration::from_millis(100);

/// Shows why a program stopped.
pub fn show_problem(problem: &str) {
    let dialog = rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("The program stopped");
    dialog.set_description(problem).show();
}

pub struct Desktop;

impl Frontend for Desktop {
    fn window(&mut self, title: &str, session: &mut Session) -> Result<(), String> {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 640.0]).with_min_inner_size([240.0, 120.0]),
            ..Default::default()
        };
        let create: eframe::AppCreator<'_> = Box::new(|cc| {
            set_style(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            session.when_changed(move || ctx.request_repaint());
            Ok(Box::new(App::new(session, ask)))
        });
        eframe::run_native(title, options, create).map_err(|error| format!("cannot open a window: {error}"))
    }
    fn ask(&mut self, question: Ask) -> Result<Option<String>, String> {
        ask(question)
    }
}

type Answer = Result<Option<String>, String>;

fn ask(question: Ask) -> Answer {
    let path = match question {
        Ask::SavePath(name) => rfd::FileDialog::new().set_file_name(name).save_file(),
        Ask::OpenPath => rfd::FileDialog::new().pick_file(),
    };
    match path.map(|p| p.into_os_string().into_string()) {
        None => Ok(None),
        Some(Ok(path)) => Ok(Some(path)),
        Some(Err(_)) => Err("the name of this file cannot be written as text".into()),
    }
}

fn set_style(ctx: &Context) {
    ctx.all_styles_mut(|style| {
        for (kind, font) in &mut style.text_styles {
            font.size = if *kind == egui::TextStyle::Heading { HEADING_SIZE } else { TEXT_SIZE };
        }
        style.visuals.widgets.inactive.corner_radius = CORNER.into();
        style.visuals.widgets.hovered.corner_radius = CORNER.into();
        style.visuals.widgets.active.corner_radius = CORNER.into();
        let edge = if style.visuals.dark_mode { Color32::from_gray(80) } else { Color32::from_gray(185) };
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, edge);
        if style.visuals.dark_mode {
            style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(210);
        } else {
            style.visuals.panel_fill = Color32::from_gray(250);
            style.visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(30);
            style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(30);
        }
    });
}

/// The text of a field in which an input method is putting together characters. The program gets it once they are done.
struct Composing {
    field: u64,
    text: String,
}

struct App<'s> {
    session: &'s mut Session,
    ask: fn(Ask) -> Answer,
    layout: Layout,
    keyboard: keyboard::Keyboard,
    composing: Option<Composing>,
    /// The size that the layout is for, and `None` when it is out of date.
    laid_out: Option<Vec2>,
    is_sized: bool,
    refreshed: Instant,
    /// How long to wait before the next refresh.
    pause: Duration,
    /// How long to wait for the program after an event.
    patience: Duration,
}

impl eframe::App for App<'_> {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

impl<'s> App<'s> {
    fn new(session: &'s mut Session, ask: fn(Ask) -> Answer) -> Self {
        App { session, ask, layout: Layout::default(), keyboard: Default::default(), composing: None, laid_out: None, is_sized: false, refreshed: Instant::now(), pause: REFRESH, patience: PATIENCE }
    }

    fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let ask = self.ask;
        match self.session.poll(&mut |question| ask(question)) {
            News::None => {}
            News::Screen => self.laid_out = None,
            News::End => {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
        }
        if !self.is_sized {
            self.is_sized = true;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Measure::new(&ctx).window(&self.session.screen.root)));
        }
        let window = ctx.content_rect();
        ui.painter().rect_filled(window, 0.0, ui.visuals().panel_fill);
        let area = window.shrink(MARGIN);
        if self.laid_out != Some(area.size()) {
            self.layout = Measure::new(&ctx).layout(&self.session.screen.root, area.size());
            self.laid_out = Some(area.size());
        }
        let mut events = Vec::new();
        let screen = &self.session.screen;
        let mut by_shortcut = Vec::new();
        let is_composing = self.composing.is_some();
        self.keyboard.handle(&ctx, screen, &self.layout, area.size(), is_composing, &mut by_shortcut);
        let mut pen = Pen { layout: &self.layout, keyboard: &self.keyboard, composing: &mut self.composing, events: &mut events };
        let mut inside = ui.new_child(UiBuilder::new().max_rect(area).id_salt("window"));
        if self.layout.height > area.height() + 0.5 {
            let size = vec2(area.width() - SCROLL_BAR, self.layout.height);
            let by = pen.scrolled_by(None);
            scroll(&mut inside, area, Id::unique("window"), size, by, |ui, origin| draw(ui, &screen.root, origin, &mut pen));
        } else {
            draw(&mut inside, &screen.root, area.min.to_vec2(), &mut pen);
        }
        // Going elsewhere keeps what was put together so far. This comes before a click on what the user went to.
        if let Some(left) = self.composing.take_if(|c| !ctx.memory(|m| m.has_focus(Id::unique(c.field)))) {
            events.insert(0, Event::Write(left.field, left.text));
        }
        for event in &events {
            if let Event::Click(id) | Event::Tick(id, _) = event {
                self.keyboard.used(&screen.root, *id);
            }
        }
        // After what was typed in the same moment. Keys pressed amid a composition belong to the input method.
        if self.composing.is_none() {
            events.append(&mut by_shortcut);
        }
        match &screen.error {
            Some(error) => {
                if show_error(&ctx, error) {
                    events.push(Event::Refresh);
                }
            }
            // The answer wakes the window.
            None if self.session.is_behind() => {}
            None if self.refreshed.elapsed() >= self.pause => events.push(Event::Refresh),
            None => ctx.request_repaint_after(self.pause.saturating_sub(self.refreshed.elapsed())),
        }
        for event in events {
            self.pause = if event == Event::Refresh { REFRESH } else { SETTLE };
            if !self.session.post(event, self.patience, &mut |question| ask(question)) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            self.refreshed = Instant::now();
            self.laid_out = None;
            ctx.request_repaint();
        }
    }
}

/// Shows a message on top of the window. Returns true when the user closes it.
fn show_error(ctx: &Context, error: &str) -> bool {
    let modal = egui::Modal::new(Id::unique("error")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.add_space(4.0);
        ui.heading("That did not work");
        ui.add_space(8.0);
        ui.label(error);
        ui.add_space(14.0);
        let button = ui.add_sized([80.0, LINE], egui::Button::new("OK"));
        if ui.memory(|m| m.focused().is_none()) {
            button.request_focus();
        }
        button.clicked()
    });
    modal.inner || modal.should_close()
}

// ---------------------------------------------------------------- Layout

/// Where each widget goes. Those inside a `Scroll` are placed from its content's corner, others from the window's.
#[derive(Default)]
struct Layout {
    rects: HashMap<u64, Rect>,
    /// The size of what each `Scroll` holds.
    contents: HashMap<u64, Vec2>,
    height: f32,
}

/// Works out sizes. Widths come first, because the height of text depends on its width.
struct Measure<'c> {
    ctx: &'c Context,
    widths: RefCell<HashMap<u64, f32>>,
    heights: RefCell<HashMap<(u64, u32), f32>>,
}

fn is_wide(kind: Kind) -> bool {
    kind.holds_widgets() || matches!(kind, Kind::Text | Kind::Heading | Kind::ListItem | Kind::TextField | Kind::TextArea)
}

/// Whether a widget in a row uses the whole height of that row.
fn is_tall(kind: Kind) -> bool {
    kind.holds_widgets() || kind == Kind::TextArea
}

fn gaps(node: &Node) -> f32 {
    node.spacing * node.children.len().saturating_sub(1) as f32
}

impl<'c> Measure<'c> {
    fn new(ctx: &'c Context) -> Self {
        Measure { ctx, widths: RefCell::default(), heights: RefCell::default() }
    }

    /// A good size for a new window.
    fn window(&self, root: &Node) -> Vec2 {
        fn grows(node: &Node) -> bool {
            node.kind != Kind::Spacer && node.grow.is_some() || node.children.iter().any(grows)
        }
        let least = if grows(root) { vec2(900.0, 640.0) } else { vec2(340.0, 160.0) };
        let width = (self.width(root) + 2.0 * MARGIN).clamp(least.x, 1000.0);
        let height = (self.height(root, width - 2.0 * MARGIN) + 2.0 * MARGIN).clamp(least.y, 720.0);
        vec2(width, height)
    }

    fn layout(&self, root: &Node, size: Vec2) -> Layout {
        let mut height = self.height(root, size.x);
        let mut width = size.x;
        if height > size.y {
            width -= SCROLL_BAR;
            height = self.height(root, width);
        }
        let mut layout = Layout { height, ..Layout::default() };
        self.place(root, Rect::from_min_size(Pos2::ZERO, vec2(width, height.max(size.y))), &mut layout);
        layout
    }

    fn text(&self, node: &Node, width: f32) -> Vec2 {
        galley(self.ctx, node, width).size()
    }

    /// The width a widget takes when there is enough space.
    fn width(&self, node: &Node) -> f32 {
        if let Some(width) = node.width {
            return width;
        }
        if let Some(width) = self.widths.borrow().get(&node.id) {
            return *width;
        }
        let text = || self.text(node, f32::INFINITY).x.ceil();
        let width = match node.kind {
            Kind::Column | Kind::Scroll => node.children.iter().map(|c| self.width(c)).fold(0.0, f32::max),
            Kind::Row => node.children.iter().map(|c| self.width(c)).sum::<f32>() + gaps(node),
            Kind::Spacer => 0.0,
            Kind::Text | Kind::Heading => text(),
            Kind::Button => text() + 2.0 * BUTTON_PADDING,
            Kind::ListItem => text() + 2.0 * ITEM_PADDING,
            Kind::Checkbox => text() + TICK_BOX + TICK_GAP,
            Kind::TextField => 180.0,
            Kind::TextArea => 240.0,
            Kind::NumberField => 90.0,
            Kind::DateField => 120.0,
        };
        self.widths.borrow_mut().insert(node.id, width);
        width
    }

    fn width_in_column(&self, node: &Node, available: f32) -> f32 {
        if node.width.is_none() && is_wide(node.kind) { available } else { self.width(node).min(available) }
    }

    fn widths_in_row(&self, node: &Node, available: f32) -> Vec<f32> {
        let children = &node.children;
        let fixed = |c: &Node| if c.grow.is_some() { c.width.unwrap_or(0.0) } else { self.width(c) };
        let mut widths: Vec<f32> = children.iter().map(fixed).collect();
        let left = available - gaps(node) - widths.iter().sum::<f32>();
        if left >= 0.0 {
            share(left, children, &mut widths);
            return widths;
        }
        let shrinks = |c: &Node| c.width.is_none() && is_wide(c.kind);
        let flexible: f32 = children.iter().zip(&widths).filter(|(c, _)| shrinks(c)).map(|(_, w)| w).sum();
        for (child, width) in children.iter().zip(&mut widths) {
            if shrinks(child) && flexible > 0.0 {
                *width = (*width + left * *width / flexible).max(width.min(40.0));
            }
        }
        widths
    }

    /// The least height a widget needs at a width.
    fn height(&self, node: &Node, width: f32) -> f32 {
        if let Some(height) = node.height {
            return height;
        }
        let key = (node.id, width.to_bits());
        if let Some(height) = self.heights.borrow().get(&key) {
            return *height;
        }
        let height = match node.kind {
            Kind::Scroll if node.grow.is_some() => 3.0 * LINE,
            Kind::Column | Kind::Scroll => {
                node.children.iter().map(|c| self.height(c, self.width_in_column(c, width))).sum::<f32>() + gaps(node)
            }
            Kind::Row => {
                let widths = self.widths_in_row(node, width);
                node.children.iter().zip(widths).map(|(c, w)| self.height(c, w)).fold(0.0, f32::max)
            }
            Kind::Spacer => 0.0,
            Kind::Text | Kind::Heading => self.text(node, width).y.ceil(),
            Kind::TextArea => 3.0 * LINE,
            _ => LINE,
        };
        self.heights.borrow_mut().insert(key, height);
        height
    }

    fn place(&self, node: &Node, rect: Rect, layout: &mut Layout) {
        layout.rects.insert(node.id, rect);
        match node.kind {
            Kind::Column => self.place_column(node, rect, layout),
            Kind::Row => {
                let widths = self.widths_in_row(node, rect.width());
                let heights: Vec<f32> = node.children.iter().zip(&widths).map(|(c, w)| self.height(c, *w)).collect();
                let lines = node.children.iter().zip(&heights).filter(|(c, _)| !is_tall(c.kind)).map(|(_, h)| *h);
                let line = lines.fold(0.0, f32::max);
                let mut x = rect.left();
                for ((child, width), height) in node.children.iter().zip(widths).zip(heights) {
                    let (top, height) = match child.height {
                        None if is_tall(child.kind) => (rect.top(), rect.height()),
                        _ if is_tall(child.kind) => (rect.top(), height),
                        _ => (rect.top() + (line - height) / 2.0, height),
                    };
                    self.place(child, Rect::from_min_size(pos2(x, top), vec2(width, height)), layout);
                    x += width + node.spacing;
                }
            }
            Kind::Scroll => {
                let content = |width: f32| {
                    let heights = node.children.iter().map(|c| self.height(c, self.width_in_column(c, width)));
                    vec2(width, heights.sum::<f32>() + gaps(node))
                };
                let mut size = content(rect.width());
                if size.y > rect.height() {
                    size = content((rect.width() - SCROLL_BAR).max(0.0));
                }
                size.y = size.y.max(rect.height());
                layout.contents.insert(node.id, size);
                self.place_column(node, Rect::from_min_size(Pos2::ZERO, size), layout);
            }
            _ => {}
        }
    }

    fn place_column(&self, node: &Node, rect: Rect, layout: &mut Layout) {
        let widths: Vec<f32> = node.children.iter().map(|c| self.width_in_column(c, rect.width())).collect();
        let mut heights: Vec<f32> = node.children.iter().zip(&widths).map(|(c, w)| self.height(c, *w)).collect();
        share(rect.height() - gaps(node) - heights.iter().sum::<f32>(), &node.children, &mut heights);
        let mut y = rect.top();
        for ((child, width), height) in node.children.iter().zip(widths).zip(heights) {
            self.place(child, Rect::from_min_size(pos2(rect.left(), y), vec2(width, height)), layout);
            y += height + node.spacing;
        }
    }
}

/// Divides leftover space between the widgets that grow.
fn share(left: f32, children: &[Node], sizes: &mut [f32]) {
    let total: f32 = children.iter().filter_map(|c| c.grow).sum();
    if total > 0.0 && left > 0.0 {
        for (child, size) in children.iter().zip(sizes) {
            *size += left * child.grow.unwrap_or(0.0) / total;
        }
    }
}

// ---------------------------------------------------------------- Drawing

fn font(kind: Kind) -> FontId {
    FontId::proportional(if kind == Kind::Heading { HEADING_SIZE } else { TEXT_SIZE })
}

/// The text of a widget. Only plain text continues on the next line.
fn galley(ctx: &Context, node: &Node, width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple(node.text.clone(), font(node.kind), Color32::PLACEHOLDER, width);
    if !matches!(node.kind, Kind::Text | Kind::Heading) {
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    }
    ctx.fonts_mut(|f| f.layout_job(job))
}

/// What drawing needs, and the events that it finds.
struct Pen<'p> {
    layout: &'p Layout,
    keyboard: &'p keyboard::Keyboard,
    composing: &'p mut Option<Composing>,
    events: &'p mut Vec<Event>,
}

impl Pen<'_> {
    /// How far a key scrolls this `Scroll`, or the window.
    fn scrolled_by(&self, id: Option<u64>) -> f32 {
        self.keyboard.scroll.filter(|(which, _)| *which == id).map_or(0.0, |(_, by)| by)
    }
}

fn scroll(ui: &mut Ui, rect: Rect, id: Id, size: Vec2, by: f32, content: impl FnOnce(&mut Ui, Vec2)) {
    let mut inside = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(id));
    egui::ScrollArea::vertical().id_salt(id).auto_shrink(false).show(&mut inside, |ui| {
        let (_, content_rect) = ui.allocate_space(size);
        if by != 0.0 {
            ui.scroll_with_delta(vec2(0.0, by));
        }
        content(ui, content_rect.min.to_vec2());
    });
}

fn draw(ui: &mut Ui, node: &Node, origin: Vec2, pen: &mut Pen) {
    let Some(rect) = pen.layout.rects.get(&node.id).map(|r| r.translate(origin)) else { return };
    let id = Id::unique(node.id);
    match node.kind {
        Kind::Column | Kind::Row => {
            for child in &node.children {
                draw(ui, child, origin, pen);
            }
        }
        Kind::Scroll => {
            let size = pen.layout.contents.get(&node.id).copied().unwrap_or(rect.size());
            let by = pen.scrolled_by(Some(node.id));
            scroll(ui, rect, id, size, by, |ui, origin| {
                for child in &node.children {
                    draw(ui, child, origin, pen);
                }
            });
        }
        Kind::Spacer => {}
        Kind::Text | Kind::Heading => {
            // Unlike `Sense::click_and_drag()`, this keeps the keyboard focus away from plain text.
            let response = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &node.text));
            if response.hovered() {
                ui.set_cursor_icon(CursorIcon::Text);
            }
            let galley = galley(ui.ctx(), node, rect.width());
            // This also lets the user select and copy the text.
            let color = ui.visuals().text_color();
            egui::text_selection::LabelSelectionState::label_text_selection(ui, &response, rect.min, galley, color, Stroke::NONE);
        }
        Kind::Button | Kind::ListItem | Kind::Checkbox => draw_control(ui, node, rect, id, pen),
        _ => draw_field(ui, node, rect, id, pen),
    }
}

/// Draws something that can be clicked.
fn draw_control(ui: &mut Ui, node: &Node, rect: Rect, id: Id, pen: &mut Pen) {
    let sense = match node.kind {
        _ if !node.enabled => Sense::hover(),
        // The arrow keys lead to the others.
        Kind::ListItem if !pen.keyboard.items.contains(&node.id) => Sense::CLICK,
        _ => Sense::click(),
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| match node.kind {
        Kind::Checkbox => WidgetInfo::selected(Role::CheckBox, node.enabled, node.on, &node.text),
        Kind::ListItem => WidgetInfo::selected(Role::Button, node.enabled, node.on, &node.text),
        _ => WidgetInfo::labeled(Role::Button, node.enabled, &node.text),
    });
    if response.clicked() {
        pen.events.push(match node.kind {
            Kind::Checkbox => Event::Tick(node.id, !node.on),
            _ => Event::Click(node.id),
        });
    }
    show_focus(ui, &response);
    let visuals = ui.visuals();
    let look = if node.enabled { *ui.style().interact(&response) } else { visuals.widgets.inactive };
    let mut color = if node.enabled { look.fg_stroke.color } else { visuals.weak_text_color() };
    let painter = ui.painter();
    let (left, room) = match node.kind {
        Kind::Checkbox => {
            let square = Rect::from_center_size(pos2(rect.left() + TICK_BOX / 2.0, rect.center().y), Vec2::splat(TICK_BOX - 1.0));
            painter.rect(square, 4.0, visuals.extreme_bg_color, look.bg_stroke, StrokeKind::Inside);
            if node.on {
                let at = |x: f32, y: f32| square.min + vec2(x, y) * square.width();
                let stroke = Stroke::new(2.0, color);
                painter.line_segment([at(0.22, 0.52), at(0.42, 0.72)], stroke);
                painter.line_segment([at(0.42, 0.72), at(0.78, 0.28)], stroke);
            }
            (TICK_BOX + TICK_GAP, rect.width() - TICK_BOX - TICK_GAP)
        }
        Kind::ListItem => {
            if node.on {
                painter.rect_filled(rect, CORNER, visuals.selection.bg_fill);
                color = visuals.selection.stroke.color;
            } else if response.hovered() {
                painter.rect_filled(rect, CORNER, look.weak_bg_fill);
            }
            (ITEM_PADDING, rect.width() - 2.0 * ITEM_PADDING)
        }
        _ => {
            painter.rect(rect, CORNER, look.weak_bg_fill, look.bg_stroke, StrokeKind::Inside);
            (0.0, rect.width() - 8.0)
        }
    };
    let galley = galley(ui.ctx(), node, room.max(0.0));
    let (align, anchor) = match node.kind {
        Kind::Button => (Align2::CENTER_CENTER, rect.center()),
        _ => (Align2::LEFT_CENTER, pos2(rect.left() + left, rect.center().y)),
    };
    let place = align.anchor_size(anchor, galley.size());
    let is_cut = galley.elided;
    painter.galley(place.min, galley, color);
    let shortcut = node.shortcut.as_ref().map(|s| s.to_string());
    let tip: Vec<&str> = is_cut.then_some(node.text.as_str()).into_iter().chain(shortcut.as_deref()).collect();
    if !tip.is_empty() {
        response.on_hover_text(tip.join("\n"));
    }
}

fn show_focus(ui: &Ui, response: &Response) {
    if response.gained_focus() {
        ui.scroll_to_rect(response.rect, None);
    }
    if response.has_focus() {
        let stroke = Stroke::new(2.0, ui.visuals().selection.stroke.color);
        ui.painter().rect_stroke(response.rect, CORNER, stroke, StrokeKind::Outside);
    }
}

/// Whether an input method is still putting together characters after the events of this frame.
fn composes(ui: &Ui, before: bool) -> bool {
    ui.input(|i| {
        i.events.iter().fold(before, |now, event| match event {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => !text.is_empty(),
            egui::Event::Ime(egui::ImeEvent::Commit(_)) | egui::Event::Text(_) | egui::Event::Paste(_) => false,
            _ => now,
        })
    })
}

fn draw_field(ui: &mut Ui, node: &Node, rect: Rect, id: Id, pen: &mut Pen) {
    let begun = pen.composing.as_ref().filter(|c| c.field == node.id).map(|c| c.text.clone());
    let was_composing = begun.is_some();
    let had_focus = ui.memory(|m| m.has_focus(id));
    let mut text = begun.unwrap_or_else(|| node.text.clone());
    let mut inside = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(id));
    let hint = egui::RichText::new(&node.hint);
    let response = if node.kind == Kind::TextArea {
        let area = egui::ScrollArea::vertical().id_salt(id).auto_shrink(false);
        let edit = TextEdit::multiline(&mut text).id(id).hint_text(hint).font(font(node.kind)).margin(vec2(8.0, 6.0));
        area.show(&mut inside, |ui| ui.add(edit.desired_width(f32::INFINITY).min_size(rect.size()))).inner
    } else {
        // Enter would take the focus away.
        let edit = TextEdit::singleline(&mut text).return_key(None).id(id).hint_text(hint).font(font(node.kind)).margin(vec2(8.0, 4.0));
        inside.add_sized(rect.size(), edit.align(Align2::LEFT_CENTER))
    };
    if node.invalid {
        ui.painter().rect_stroke(rect, CORNER, Stroke::new(1.5, ui.visuals().error_fg_color), StrokeKind::Inside);
    }
    if response.gained_focus() {
        ui.scroll_to_rect(rect, None);
        // Someone who goes to a number usually wants to replace it.
        if !matches!(node.kind, Kind::TextField | Kind::TextArea)
            && let Some(mut state) = TextEdit::load_state(ui.ctx(), id)
        {
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
            state.cursor.set_char_range(Some(all));
            TextEdit::store_state(ui.ctx(), id, state);
        }
    }
    if had_focus && composes(ui, was_composing) {
        if let Some(left) = pen.composing.replace(Composing { field: node.id, text }).filter(|c| c.field != node.id) {
            pen.events.push(Event::Write(left.field, left.text));
        }
    } else if had_focus && (was_composing || response.changed()) {
        *pen.composing = None;
        if text != node.text {
            pen.events.push(Event::Write(node.id, text));
        }
    } else if response.changed() {
        pen.events.push(Event::Write(node.id, text));
    }
    let is_enter = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. } if !modifiers.any());
    if node.kind != Kind::TextArea && pen.composing.is_none() && response.has_focus() && ui.input(|i| i.events.iter().any(is_enter)) {
        pen.events.push(Event::Enter(node.id));
    }
    if !node.hint.is_empty() && !node.text.is_empty() {
        response.on_hover_text(&node.hint);
    }
}

#[cfg(test)]
mod tests;
