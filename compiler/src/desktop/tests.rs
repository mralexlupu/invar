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
    /// Where the window tells an input method that the cursor is.
    cursor: Option<Rect>,
    /// What was last copied.
    copied: Option<String>,
}

struct Lab<F>(F);

impl<F: FnMut(&mut Robot)> Frontend for Lab<F> {
    fn window(&mut self, _title: &str, session: &mut Session) -> Result<(), String> {
        let ctx = Context::default();
        ctx.enable_accesskit();
        set_style(&ctx);
        let mut app = App::new(session, |_| Ok(None));
        // Slow computers must not change what the tests see.
        app.patience = Duration::from_secs(60);
        let mut robot = Robot { ctx, app, size: vec2(900.0, 640.0), time: 0.0, spoken: Vec::new(), rest: Duration::ZERO, cursor: None, copied: None };
        robot.wait();
        (self.0)(&mut robot);
        Ok(())
    }
    fn ask(&mut self, _: Ask) -> Answer {
        Ok(None)
    }
}

fn with(source: &str, script: impl FnMut(&mut Robot)) {
    match sorrel::run(source, vec!["test".into()], &mut Vec::new(), &mut Lab(script)) {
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
        self.cursor = output.platform_output.ime.as_ref().map(|i| i.cursor_rect);
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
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
        // Tab goes on from what the mouse used.
        robot.key(egui::Key::Tab);
        robot.key(egui::Key::Space);
        assert!(robot.node("big").on);
        robot.key(egui::Key::Tab);
        robot.key(egui::Key::Enter);
        robot.node("n = 2");
        assert!(robot.spoken.iter().any(|s| s == "Add"), "{:?}", robot.spoken);
    });
}

#[test]
fn typing_in_fields() {
    let body = "String name\nInt count = 20\nDecimal price\nview {\n TextField(bind: name, hint: \"Name\")\n NumberField(bind: count, hint: \"Count\")\n NumberField(bind: price, hint: \"Price\")\n Text(\"{name}/{count}/{price}\")\n}";
    show(body, |robot| {
        robot.click("Name");
        robot.type_text("Ștefan 王");
        robot.key(egui::Key::Backspace);
        robot.node("Ștefan /20/0");
        // Going to a number selects it, so typing replaces it.
        robot.click("Count");
        robot.type_text("35");
        robot.node("Ștefan /35/0");
        robot.key(egui::Key::Tab);
        robot.type_text("12.5");
        robot.node("Ștefan /35/12.5");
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

/// The text or hint of the widget with the focus.
fn focus(robot: &Robot) -> String {
    let id = robot.ctx.memory(|m| m.focused());
    let nodes = all(&robot.app.session.screen.root);
    nodes.into_iter().find(|n| Some(Id::unique(n.id)) == id).map_or("nothing".into(), |n| if n.hint.is_empty() { n.text.clone() } else { n.hint.clone() })
}

impl Robot<'_> {
    fn keys(&mut self, modifiers: Modifiers, key: egui::Key) {
        for pressed in [true, false] {
            self.frame(vec![Input::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
        }
        self.wait();
    }
    /// Presses a key and checks where the focus is then.
    fn goes(&mut self, key: egui::Key, expected: &str) {
        self.key(key);
        assert_eq!(focus(self), expected, "after {key:?}");
    }
}

use egui::Key;

#[test]
fn a_list_is_one_stop() {
    let body = "Int n = 4\nInt[] rows = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]\nview {\n Button(\"before\", () => { })\n Scroll(height: 100, spacing: 0) {\n  for i in rows {\n   Text(\"over {i}\")\n   ListItem(\"row {i}\", selected: i == n, on_click: () => { n = i })\n  }\n }\n Button(\"after\", () => { })\n Text(\"n = {n}\")\n}";
    show(body, |robot| {
        robot.goes(Key::Tab, "before");
        // It starts at the selected one.
        robot.goes(Key::Tab, "row 4");
        robot.goes(Key::Tab, "after");
        robot.keys(Modifiers::SHIFT, Key::Tab);
        assert_eq!(focus(robot), "row 4");
        robot.goes(Key::ArrowDown, "row 5");
        robot.goes(Key::ArrowDown, "row 6");
        robot.goes(Key::ArrowUp, "row 5");
        // Moving does not choose.
        robot.node("n = 4");
        robot.key(Key::Enter);
        robot.node("n = 5");
        assert_eq!(focus(robot), "row 5");
        robot.goes(Key::End, "row 12");
        robot.goes(Key::ArrowDown, "row 12");
        robot.goes(Key::PageUp, "row 10");
        robot.goes(Key::Home, "row 1");
        robot.goes(Key::ArrowUp, "row 1");
        robot.goes(Key::PageDown, "row 3");
        robot.goes(Key::Tab, "after");
        robot.goes(Key::Tab, "before");
        robot.keys(Modifiers::SHIFT, Key::Tab);
        assert_eq!(focus(robot), "after");
    });
}

#[test]
fn what_the_focus_goes_to_comes_into_view() {
    let body = "Int n\nInt[] rows = [1, 2, 3, 4, 5, 6, 7, 8, 9]\nview {\n Text(\"n = {n}\")\n Scroll(height: 100, spacing: 0) {\n  for i in rows { ListItem(\"row {i}\", on_click: () => { n = i }) }\n }\n}";
    show(body, |robot| {
        let bottom = pos2(100.0, robot.rect("n = 0").bottom() + 8.0 + 85.0);
        robot.key(Key::Tab);
        robot.goes(Key::End, "row 9");
        for _ in 0..30 {
            robot.wait();
        }
        robot.click_at(bottom);
        robot.node("n = 9");
    });
}

#[test]
fn tab_goes_on_where_it_was() {
    let body = "String[] all = [\"a\", \"b\", \"c\"]\nBool on = true\nview {\n Button(\"first\", () => { })\n for x in all { Button(x, () => { all = all.filter(y => y != x) }, key: x) }\n if on { Button(\"off\", () => { on = false }) }\n Button(\"last\", () => { })\n Text(\"plain\")\n}";
    show(body, |robot| {
        robot.key(Key::Tab);
        robot.key(Key::Tab);
        robot.goes(Key::Tab, "b");
        // It removes itself. Nothing gets the focus at once, so that pressing Enter again does nothing.
        robot.goes(Key::Enter, "nothing");
        robot.goes(Key::Enter, "nothing");
        robot.goes(Key::Tab, "c");
        robot.goes(Key::Tab, "off");
        robot.goes(Key::Space, "nothing");
        robot.keys(Modifiers::SHIFT, Key::Tab);
        assert_eq!(focus(robot), "c");
        robot.goes(Key::Escape, "nothing");
        robot.goes(Key::Tab, "last");
        robot.click("plain");
        robot.goes(Key::Tab, "first");
    });
    let source = "entity D {\n Int n\n rule \"r\": n >= 0\n action up() when n < 1 { n += 1 }\n}\nstore H {\n table D ds\n action make() { return ds.add(D()) }\n}\nentity S(D! d) {\n view {\n Button(\"a\", () => { })\n Button(\"Up\", action: d.up())\n Button(\"b\", () => { })\n }\n}\nH! h = H.in_memory()\nD! d = try h.make()\ntry ui.run(\"S\", S(d))";
    with(source, |robot| {
        robot.key(Key::Tab);
        robot.key(Key::Tab);
        robot.key(Key::Enter);
        assert!(!robot.node("Up").enabled);
        robot.goes(Key::Tab, "b");
        robot.goes(Key::Tab, "a");
        robot.goes(Key::Tab, "b");
    });
}

#[test]
fn enter_in_a_field() {
    let body = "String name\nInt count\nString[] done\nfunc add() {\n done += [\"{name}{count}\"]\n name = \"\"\n}\nview {\n TextField(bind: name, hint: \"Name\", on_enter: add)\n NumberField(bind: count, hint: \"Count\", on_enter: add)\n TextField(bind: name, hint: \"Plain\")\n Text(\"{done}\")\n}";
    show(body, |robot| {
        robot.click("Name");
        robot.type_text("a");
        robot.goes(Key::Enter, "Name");
        // The focus stays, so the next one can follow at once.
        robot.type_text("b");
        robot.goes(Key::Enter, "Name");
        robot.node("[\"a0\", \"b0\"]");
        robot.key(Key::Tab);
        robot.type_text("7x");
        assert!(robot.node("Count").invalid);
        robot.goes(Key::Enter, "Count");
        robot.node("[\"a0\", \"b0\"]");
        robot.key(Key::Backspace);
        robot.key(Key::Enter);
        robot.node("[\"a0\", \"b0\", \"7\"]");
        robot.key(Key::Tab);
        robot.goes(Key::Enter, "Plain");
        robot.node("[\"a0\", \"b0\", \"7\"]");
    });
}

#[test]
fn shortcuts_work_from_anywhere() {
    let body = "Int n\nString s\nview {\n TextField(bind: s, hint: \"field\")\n TextArea(bind: s, hint: \"area\")\n Button(\"Save\", () => { n += 1 }, shortcut: \"Ctrl+S\")\n Button(\"All\", () => { n += 10 }, shortcut: \"Ctrl+Shift+S\")\n Button(\"Send\", () => { n += 100 }, shortcut: \"Ctrl+Enter\")\n Button(\"Again\", () => { n += 1000 }, shortcut: \"F5\")\n Text(\"n = {n}\")\n Button(\"Bad\", () => try fs.write_text(\"/no/such/folder/x\", \"\"))\n}";
    show(body, |robot| {
        robot.keys(Modifiers::COMMAND, Key::S);
        robot.node("n = 1");
        robot.keys(Modifiers::COMMAND | Modifiers::SHIFT, Key::S);
        robot.node("n = 11");
        robot.click("area");
        robot.keys(Modifiers::COMMAND, Key::Enter);
        robot.node("n = 111");
        assert_eq!((robot.node("area").text.as_str(), focus(robot).as_str()), ("", "area"));
        robot.key(Key::S);
        robot.key(Key::F5);
        robot.node("n = 1111");
        // Holding the keys down does it once.
        for repeat in [false, true, true] {
            robot.frame(vec![Input::Key { key: Key::S, physical_key: None, pressed: true, repeat, modifiers: Modifiers::COMMAND }]);
        }
        robot.node("n = 1112");
        // Not under an error message.
        robot.click("Bad");
        robot.key(Key::F5);
        assert!(robot.app.session.screen.error.is_some());
        robot.node("n = 1112");
    });
}

#[test]
fn an_error_gives_the_focus_back() {
    let body = "view {\n Button(\"a\", () => { })\n Button(\"Bad\", () => try fs.write_text(\"/no/such/folder/x\", \"\"))\n Button(\"b\", () => { })\n}";
    show(body, |robot| {
        for close in [Key::Enter, Key::Escape] {
            robot.click("a");
            robot.goes(Key::Tab, "Bad");
            robot.key(Key::Enter);
            assert!(robot.app.session.screen.error.is_some());
            robot.key(close);
            assert!(robot.app.session.screen.error.is_none());
            assert_eq!(focus(robot), "Bad", "after {close:?}");
            robot.goes(Key::Tab, "b");
        }
    });
}

#[test]
fn keys_scroll() {
    let rows = "for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30] { Button(\"b{i}\", () => { n = i }) }";
    // Where the click lands shows how far it is scrolled.
    let click = |robot: &mut Robot, pos: Pos2| -> i64 {
        for _ in 0..30 {
            robot.wait();
        }
        robot.click_at(pos);
        let root = robot.app.session.screen.root.clone();
        all(&root).iter().find_map(|node| node.text.strip_prefix("n = ")).unwrap().parse().unwrap()
    };
    show(&format!("Int n\nview {{\n {rows}\n Text(\"n = {{n}}\")\n}}"), |robot| {
        let top = pos2(30.0, 30.0);
        assert_eq!(click(robot, top), 1);
        robot.key(Key::PageDown);
        let after = click(robot, top);
        assert!((12..=17).contains(&after), "{after}");
        robot.key(Key::PageUp);
        assert_eq!(click(robot, top), 1);
        robot.key(Key::End);
        assert!(click(robot, top) > 13);
        robot.key(Key::Home);
        assert_eq!(click(robot, top), 1);
    });
    // Text alone has nothing that can get the focus.
    show(&format!("Int n\nview {{\n Scroll(height: 200) {{ {rows} }}\n Text(\"n = {{n}}\")\n}}"), |robot| {
        let top = pos2(30.0, 30.0);
        robot.key(Key::PageDown);
        assert!((4..=6).contains(&click(robot, top)));
    });
}

fn draft(text: &str) -> Input {
    Input::Ime(egui::ImeEvent::Preedit { text: text.into(), active_range_chars: None })
}

fn done(text: &str) -> Input {
    Input::Ime(egui::ImeEvent::Commit(text.into()))
}

fn press(key: Key, modifiers: Modifiers) -> Input {
    Input::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn release(key: Key) -> Input {
    Input::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }
}

const COMPOSE: &str = "String s = \"ab\"\nString other\nInt n\nString[] log\nview {\n Button(\"Save\", () => { log += [s] }, shortcut: \"Ctrl+S\")\n TextField(bind: s, hint: \"F\", on_enter: () => { log += [\"enter {s}\"] })\n TextField(bind: other, hint: \"G\")\n NumberField(bind: n, hint: \"N\")\n Text(\"[{s}] [{other}] {n}\")\n Text(\"{log}\")\n}";

/// Starts to write `你` at the end of the first field.
fn compose(robot: &mut Robot) {
    robot.click("F");
    robot.key(Key::End);
    for text in ["n", "ni", "你"] {
        robot.frame(vec![draft(text)]);
        robot.wait();
    }
}

#[test]
fn composed_text_arrives_when_it_is_done() {
    show(COMPOSE, |robot| {
        compose(robot);
        assert_eq!(robot.app.composing.as_ref().map(|c| c.text.as_str()), Some("ab你"));
        robot.node("[ab] [] 0");
        // The list of candidates belongs at the cursor.
        let (cursor, field) = (robot.cursor.unwrap(), robot.rect("F"));
        assert!(field.contains(cursor.center()), "{cursor:?} {field:?}");
        // Some systems end it like this, others only with the last event.
        robot.frame(vec![draft("")]);
        robot.frame(vec![done("你好")]);
        robot.wait();
        robot.node("[ab你好] [] 0");
        assert!(robot.app.composing.is_none());
        // Korean: one syllable ends as the next begins.
        robot.frame(vec![draft("한")]);
        robot.frame(vec![done("한"), draft("ㄱ")]);
        robot.wait();
        robot.node("[ab你好] [] 0");
        robot.frame(vec![done("글")]);
        robot.wait();
        robot.node("[ab你好한글] [] 0");
        robot.type_text("!");
        robot.node("[ab你好한글!] [] 0");
    });
}

#[test]
fn a_dropped_composition_changes_nothing() {
    show(COMPOSE, |robot| {
        compose(robot);
        robot.frame(vec![draft("")]);
        robot.wait();
        robot.node("[ab] [] 0");
        assert!(robot.app.composing.is_none());
        robot.type_text("c");
        robot.node("[abc] [] 0");
    });
}

#[test]
fn leaving_a_field_keeps_composed_text() {
    show(COMPOSE, |robot| {
        compose(robot);
        // The button is before the field, and still sees the text.
        robot.click("Save");
        robot.node("[ab你] [] 0");
        robot.node("[\"ab你\"]");
        compose(robot);
        robot.click("G");
        robot.type_text("x");
        robot.node("[ab你你] [x] 0");
    });
}

#[test]
fn keys_amid_a_composition() {
    show(COMPOSE, |robot| {
        compose(robot);
        for (key, modifiers) in [(Key::Enter, Modifiers::NONE), (Key::Tab, Modifiers::NONE), (Key::S, Modifiers::COMMAND)] {
            robot.frame(vec![press(key, modifiers), release(key)]);
            robot.wait();
            assert_eq!(robot.app.composing.as_ref().map(|c| c.text.as_str()), Some("ab你"), "after {key:?}");
        }
        robot.node("[]");
        // A key can also end it, and then does its work with the whole text.
        robot.frame(vec![done("你"), press(Key::S, Modifiers::COMMAND), release(Key::S)]);
        robot.wait();
        robot.node("[\"ab你\"]");
        robot.frame(vec![draft("好")]);
        robot.frame(vec![done("好"), press(Key::Enter, Modifiers::NONE), release(Key::Enter)]);
        robot.wait();
        robot.node("[\"ab你\", \"enter ab你好\"]");
        robot.frame(vec![draft("吗")]);
        robot.frame(vec![done("吗"), press(Key::Tab, Modifiers::NONE), release(Key::Tab)]);
        robot.wait();
        robot.node("[ab你好吗] [] 0");
        robot.type_text("x");
        robot.node("[ab你好吗] [x] 0");
    });
}

#[test]
fn wide_digits_are_numbers() {
    show(COMPOSE, |robot| {
        robot.click("N");
        robot.frame(vec![draft("−１２")]);
        robot.wait();
        assert!(!robot.node("N").invalid);
        robot.frame(vec![done("−１２")]);
        robot.wait();
        robot.node("[ab] [] -12");
        assert!(!robot.node("N").invalid);
    });
}

#[test]
fn cut_copy_and_paste() {
    show(COMPOSE, |robot| {
        robot.click("F");
        robot.keys(Modifiers::COMMAND, Key::A);
        robot.frame(vec![Input::Copy]);
        assert_eq!(robot.copied.take().as_deref(), Some("ab"));
        robot.frame(vec![Input::Cut]);
        robot.wait();
        assert_eq!(robot.copied.take().as_deref(), Some("ab"));
        robot.node("[] [] 0");
        robot.click("G");
        // Lines from elsewhere fit in a field with one line.
        robot.frame(vec![Input::Paste("x 王\ny".into())]);
        robot.wait();
        robot.node("[] [x 王 y] 0");
        robot.click("N");
        robot.frame(vec![Input::Paste(" 42\n".into())]);
        robot.wait();
        robot.node("[] [x 王 y] 42");
        // It is stored before a shortcut in the same moment runs.
        robot.click("F");
        robot.frame(vec![Input::Paste("new".into()), press(Key::S, Modifiers::COMMAND), release(Key::S)]);
        robot.wait();
        robot.node("[\"new\"]");
    });
}

/// Draws until the program has answered everything.
fn catch_up(robot: &mut Robot) {
    let begun = Instant::now();
    while robot.app.session.is_behind() {
        assert!(begun.elapsed() < Duration::from_secs(60), "the program never answered");
        std::thread::sleep(Duration::from_millis(5));
        robot.frame(Vec::new());
    }
    robot.wait();
}

/// Output that holds up the whole program until the test lets it go on.
struct Gate(std::sync::mpsc::Receiver<()>);

impl std::io::Write for Gate {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        // It also goes on if the test has failed.
        let _ = self.0.recv();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_busy_program_does_not_hold_up_the_window() {
    let source = "entity S {\n Int n\n String name\n Bool big\n func work() {\n print(\"working\")\n n += 1\n }\n view {\n Button(\"Work\", work)\n TextField(bind: name, hint: \"Name\")\n Checkbox(\"big\", bind: big)\n Text(\"{n}/{name}/{big}\")\n }\n}\ntry ui.run(\"S\", S())";
    let (open, gate) = std::sync::mpsc::channel();
    let mut open = Some(open);
    let script = |robot: &mut Robot| {
        let open = open.take().unwrap();
        robot.app.patience = Duration::from_millis(1);
        robot.click("Work");
        assert!(robot.app.session.is_behind());
        // There is nothing to draw until the program answers.
        robot.time += 10.0;
        robot.wait();
        assert!(robot.rest > Duration::from_secs(1), "{:?}", robot.rest);
        robot.click("Name");
        robot.type_text("abc");
        robot.key(egui::Key::Backspace);
        robot.click("big");
        // The window shows what the user did, and the program knows nothing of it yet.
        assert_eq!(robot.node("Name").text, "ab");
        assert!(robot.node("big").on);
        robot.node("0//false");
        drop(open);
        catch_up(robot);
        robot.node("1/ab/true");
        assert_eq!(robot.node("Name").text, "ab");
    };
    match sorrel::run(source, vec!["test".into()], &mut Gate(gate), &mut Lab(script)) {
        Ok(problem) => assert_eq!(problem, None),
        Err(report) => panic!("did not run: {:?} {:?}", report.errors, report.skipped),
    }
}
