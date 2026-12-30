//! Uses windows with a mouse and a keyboard, without a screen.

use super::*;
use eframe::egui::{Event as Input, Modifiers, PointerButton, RawInput};

struct Robot<'s> {
    ctx: Context,
    app: App<'s>,
    size: Vec2,
    time: f64,
    /// Text that assistive tools can read.
    spoken: Vec<String>,
    /// How long the window may wait before it draws itself again.
    rest: Duration,
}

struct Lab<F>(F);

impl<F: FnMut(&mut Robot)> Frontend for Lab<F> {
    fn window(&mut self, _title: &str, session: &mut Session) -> Result<(), String> {
        let ctx = Context::default();
        ctx.enable_accesskit();
        set_style(&ctx);
        let app = App::new(session, |_| Ok(None));
        let mut robot = Robot { ctx, app, size: vec2(900.0, 640.0), time: 0.0, spoken: Vec::new(), rest: Duration::ZERO };
        robot.wait();
        (self.0)(&mut robot);
        Ok(())
    }
    fn ask(&mut self, _: Ask) -> Answer {
        Ok(None)
    }
}

fn with(source: &str, script: impl FnMut(&mut Robot)) {
    match invar::run(source, vec!["test".into()], &mut Vec::new(), &mut Lab(script)) {
        Ok(problem) => assert_eq!(problem, None),
        Err(report) => panic!("did not run: {:?} {:?}\n{source}", report.errors, report.skipped),
    }
}

/// Shows an entity with this body.
fn show(body: &str, script: impl FnMut(&mut Robot)) {
    with(&format!("entity S {{\n{body}\n}}\ntry ui.run(\"S\", S())"), script);
}

fn all(node: &Node) -> Vec<&Node> {
    std::iter::once(node).chain(node.children.iter().flat_map(all)).collect()
}

impl Robot<'_> {
    fn frame(&mut self, events: Vec<Input>) {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let output = self.ctx.clone().run_ui(input, |ui| self.app.show(ui));
        if let Some(update) = &output.platform_output.accesskit_update {
            self.spoken = update.nodes.iter().flat_map(|(_, n)| [n.label(), n.value()]).flatten().map(String::from).collect();
        }
        self.rest = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        output.drop_without_applying_deltas();
    }
    fn wait(&mut self) {
        for _ in 0..3 {
            self.frame(Vec::new());
        }
    }
    fn node(&self, name: &str) -> &Node {
        let nodes = all(&self.app.session.screen.root);
        nodes.into_iter().find(|n| n.text == name || n.hint == name).unwrap_or_else(|| panic!("no `{name}`"))
    }
    /// Where a widget is, if it is not in a `Scroll`.
    fn rect(&self, name: &str) -> Rect {
        self.app.layout.rects[&self.node(name).id].translate(Vec2::splat(MARGIN))
    }
    fn click_at(&mut self, pos: Pos2) {
        self.frame(vec![Input::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        self.frame(vec![Input::PointerGone]);
        self.wait();
        self.time += 1.0;
    }
    fn click(&mut self, name: &str) {
        self.click_at(self.rect(name).center());
    }
    fn key(&mut self, key: egui::Key) {
        for pressed in [true, false] {
            let modifiers = Modifiers::NONE;
            self.frame(vec![Input::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
        }
        self.wait();
    }
    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.frame(vec![Input::Text(c.to_string())]);
        }
        self.wait();
    }
}

#[test]
fn mouse_and_keyboard_use_buttons() {
    let body = "Int n\nfunc add() { n += 1 }\nview {\n Text(\"n = {n}\")\n Button(\"Add\", add)\n Checkbox(\"big\", bind: big)\n if big { Text(\"big\") }\n}\nBool big";
    show(body, |robot| {
        robot.click("Add");
        robot.node("n = 1");
        robot.key(egui::Key::Tab);
        robot.key(egui::Key::Enter);
        robot.node("n = 2");
        robot.key(egui::Key::Tab);
        robot.key(egui::Key::Space);
        assert!(robot.node("big").on);
        assert!(robot.spoken.iter().any(|s| s == "Add"), "{:?}", robot.spoken);
    });
}

#[test]
fn typing_in_fields() {
    let body = "String name\nInt count = 20\nMoney price\nview {\n TextField(bind: name, hint: \"Name\")\n NumberField(bind: count, hint: \"Count\")\n MoneyField(bind: price, hint: \"Price\")\n Text(\"{name}/{count}/{price}\")\n}";
    show(body, |robot| {
        robot.click("Name");
        robot.type_text("Ștefan 王");
        robot.key(egui::Key::Backspace);
        robot.node("Ștefan /20/0.00");
        // Going to a number selects it, so typing replaces it.
        robot.click("Count");
        robot.type_text("35");
        robot.node("Ștefan /35/0.00");
        robot.key(egui::Key::Tab);
        robot.type_text("12.5");
        robot.node("Ștefan /35/12.50");
        assert_eq!(robot.node("Price").text, "12.5");
        robot.type_text("x");
        assert!(robot.node("Price").invalid);
        robot.key(egui::Key::Backspace);
        assert!(!robot.node("Price").invalid);
    });
}

#[test]
fn errors_cover_the_window_until_closed() {
    let body = "Int n\nfunc bad() { try fs.write_text(\"/no/such/folder/x\", \"\") }\nfunc add() { n += 1 }\nview {\n Button(\"Bad\", bad)\n Button(\"Add\", add)\n Text(\"n = {n}\")\n}";
    show(body, |robot| {
        robot.click("Bad");
        let error = robot.app.session.screen.error.clone().unwrap();
        assert!(robot.spoken.contains(&error), "{:?}", robot.spoken);
        robot.click("Add");
        // The click outside closed the message, and did nothing else.
        robot.node("n = 0");
        assert_eq!(robot.app.session.screen.error, None);
        robot.click("Bad");
        robot.key(egui::Key::Enter);
        assert_eq!(robot.app.session.screen.error, None);
        robot.click("Add");
        robot.node("n = 1");
    });
}

#[test]
fn disabled_buttons_do_nothing() {
    let source = "entity D {\n Int n\n rule \"r\": n >= 0\n action up() when n < 1 { n += 1 }\n}\nstore H {\n table D ds\n action make() { return ds.add(D()) }\n}\nentity S(D! d) {\n view {\n Button(\"Up\", action: d.up())\n Text(\"n = {d.n}\")\n }\n}\nH! h = H.in_memory()\nD! d = try h.make()\ntry ui.run(\"S\", S(d))";
    with(source, |robot| {
        robot.click("Up");
        robot.click("Up");
        robot.node("n = 1");
        assert!(!robot.node("Up").enabled && robot.app.session.screen.error.is_none());
    });
}

#[test]
fn layout_shares_out_the_space() {
    let body = "String note\nview {\n Row(spacing: 10) {\n  Column(width: 200) { Text(\"side\") }\n  Column(grow: 1, spacing: 0) {\n   Row {\n    Text(\"left\")\n    Spacer()\n    Button(\"right\", () => { })\n   }\n   TextArea(bind: note, hint: \"note\", grow: 1)\n   Text(\"end\")\n  }\n  Column(grow: 3) { Heading(\"wide\") }\n }\n}";
    show(body, |robot| {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1.0, "{a} is not {b}");
        // 900 wide, less margins, spacing and the fixed column, leaves 652: a quarter and three quarters.
        near(robot.rect("left").left(), MARGIN + 210.0);
        near(robot.rect("right").right(), MARGIN + 210.0 + 163.0);
        near(robot.rect("wide").left(), MARGIN + 210.0 + 163.0 + 10.0);
        near(robot.rect("wide").right(), 900.0 - MARGIN);
        near(robot.rect("end").bottom(), 640.0 - MARGIN);
        near(robot.rect("note").bottom(), robot.rect("end").top());
        near(robot.rect("left").center().y, robot.rect("right").center().y);
        robot.size = vec2(700.0, 400.0);
        robot.wait();
        near(robot.rect("end").bottom(), 400.0 - MARGIN);
    });
}

#[test]
fn long_text_wraps_and_tall_windows_scroll() {
    let long = "word ".repeat(300);
    let body = format!("Int n\nview {{\n Row {{\n  Text(\"{long}\")\n  Button(\"stay\", () => {{ }})\n }}\n for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] {{ Button(\"b{{i}}\", () => {{ n = i }}) }}\n Text(\"n = {{n}}\")\n}}");
    show(&body, |robot| {
        assert!(robot.rect("stay").right() <= 900.0 - MARGIN && robot.rect(&long).height() > 40.0);
        assert!(robot.rect("n = 0").bottom() > 640.0);
        // The keyboard reaches what is out of sight, and brings it into view.
        for _ in 0..13 {
            robot.key(egui::Key::Tab);
        }
        robot.key(egui::Key::Space);
        robot.node("n = 12");
    });
}

#[test]
fn a_scroll_shows_the_rest_with_the_wheel() {
    let body = "Int n\nInt[] rows = [1, 2, 3, 4, 5, 6, 7, 8, 9]\nview {\n Text(\"n = {n}\")\n Scroll(height: 100, spacing: 0) {\n  for i in rows { ListItem(\"row {i}\", on_click: () => { n = i }) }\n }\n}";
    show(body, |robot| {
        let top = robot.rect("n = 0").bottom() + 8.0;
        let middle = pos2(100.0, top + 85.0);
        robot.click_at(middle);
        robot.node("n = 3");
        robot.frame(vec![Input::PointerMoved(middle)]);
        robot.frame(vec![Input::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -1000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }]);
        for _ in 0..30 {
            robot.wait();
        }
        robot.click_at(middle);
        robot.node("n = 9");
    });
}

#[test]
fn an_idle_window_rests() {
    show("String name\nview {\n TextField(bind: name, hint: \"Name\")\n Button(\"a\", () => { })\n Scroll(height: 20) { Text(\"b\") }\n}", |robot| {
        robot.wait();
        assert!(robot.rest > Duration::from_secs(1), "{:?}: {:?}", robot.rest, robot.ctx.repaint_causes());
        robot.click("a");
        robot.time += 5.0;
        // Someone who stops using the window is noticed after a while.
        assert_eq!(robot.app.pause, SETTLE);
        robot.app.refreshed -= SETTLE;
        robot.wait();
        assert!(robot.rest > Duration::from_secs(1), "{:?}: {:?}", robot.rest, robot.ctx.repaint_causes());
    });
}

#[test]
fn many_widgets_are_fast_enough() {
    let body = "Int n\nInt[] rows = [0].filter(i => i > 0)\nfunc fill() {\n Int i = 0\n while i < 5000 {\n  rows += [i]\n  i += 1\n }\n}\nview {\n Button(\"Fill\", fill)\n Scroll(grow: 1) { for i in rows { ListItem(\"row {i}\", on_click: () => { n = i }) } }\n}";
    show(body, |robot| {
        robot.click("Fill");
        let start = Instant::now();
        robot.frame(Vec::new());
        let time = start.elapsed();
        assert_eq!(robot.app.layout.rects.len(), 5003);
        assert!(time < Duration::from_secs(2), "one frame took {time:?}");
        println!("one frame with 5000 rows took {time:?}");
    });
}

#[test]
fn a_window_changes_on_its_own() {
    let body = "Int n\nfunc begin() { ui.start(() => { scope s { n = s.spawn(() => 41 + 1).join() } }) }\nview { Text(\"n {n}\")\n Button(\"Begin\", begin) }";
    show(body, |robot| {
        robot.click("Begin");
        // Only the program has news now; nobody touches the window.
        for _ in 0..500 {
            if all(&robot.app.session.screen.root).iter().any(|n| n.text == "n 42") {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
            robot.frame(Vec::new());
        }
        panic!("the window did not change");
    });
}
