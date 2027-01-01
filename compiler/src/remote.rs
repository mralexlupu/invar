//! Shows the windows of a program that runs elsewhere. The two sides send each other lines of JSON, each whenever it has something
//! to say.
//!
//! `relay` is the program's side, and `view` the one that shows the windows. The runtime of compiled programs uses this file too,
//! in the version for tests.

use crate::json_text::{Json, parse_stored, quote};
use crate::ui::{Ask, Ends, Event, Frontend, Kind, Message, Node, Reply, Screen, Shortcut};
use std::io::{BufRead, Write};

const KINDS: [Kind; 13] = [
    Kind::Column, Kind::Row, Kind::Scroll, Kind::Spacer, Kind::Text, Kind::Heading, Kind::Button, Kind::ListItem, Kind::Checkbox, Kind::TextField,
    Kind::TextArea, Kind::NumberField, Kind::DateField,
];

// ---------------------------------------------------------------- Writing

fn list(parts: &[String]) -> String {
    format!("[{}]", parts.join(","))
}
fn maybe<T>(value: &Option<T>, write: impl Fn(&T) -> String) -> String {
    value.as_ref().map_or("null".into(), write)
}
fn write_node(node: &Node) -> String {
    let kind = KINDS.iter().position(|k| *k == node.kind).unwrap_or_default();
    let size = |n: &Option<f32>| maybe(n, |n| format!("{n:?}"));
    list(&[
        node.id.to_string(), kind.to_string(), quote(&node.text), quote(&node.hint), size(&node.width), size(&node.height), size(&node.grow),
        format!("{:?}", node.spacing), node.enabled.to_string(), node.on.to_string(), node.invalid.to_string(),
        maybe(&node.shortcut, |s| quote(&s.to_string())), list(&node.children.iter().map(write_node).collect::<Vec<_>>()),
    ])
}
fn write_screen(screen: &Screen) -> String {
    list(&[write_node(&screen.root), maybe(&screen.error, |e| quote(e))])
}
fn write_event(event: &Event) -> String {
    match event {
        Event::Click(id) => format!("[\"click\",{id}]"),
        Event::Write(id, text) => format!("[\"write\",{id},{}]", quote(text)),
        Event::Enter(id) => format!("[\"enter\",{id}]"),
        Event::Tick(id, on) => format!("[\"tick\",{id},{on}]"),
        Event::Refresh => "[\"refresh\"]".into(),
        Event::Close => "[\"close\"]".into(),
    }
}
fn write_message(message: &Message) -> String {
    match message {
        Message::Open(title, screen) => format!("[\"open\",{},{}]", quote(title), write_screen(screen)),
        Message::Show(screen, is_answer) => format!("[\"show\",{},{is_answer}]", write_screen(screen)),
        Message::Ask(Ask::SavePath(name)) => format!("[\"save\",{}]", quote(name)),
        Message::Ask(Ask::OpenPath) => "[\"open path\"]".into(),
        Message::End => "[\"end\"]".into(),
    }
}
fn write_reply(reply: &Reply) -> String {
    match reply {
        Reply::Event(event) => write_event(event),
        Reply::Failed(problem) => format!("[\"failed\",{}]", quote(problem)),
        Reply::Answer(Ok(path)) => format!("[\"answer\",{}]", maybe(path, |p| quote(p))),
        Reply::Answer(Err(problem)) => format!("[\"problem\",{}]", quote(problem)),
    }
}

// ---------------------------------------------------------------- Reading

fn parts(json: &Json) -> &[Json] {
    if let Json::List(items) = json { items } else { &[] }
}
fn text(json: &Json) -> Option<String> {
    if let Json::Text(text) = json { Some(text.clone()) } else { None }
}
fn number<T: std::str::FromStr>(json: &Json) -> Option<T> {
    if let Json::Number(text) = json { text.parse().ok() } else { None }
}
fn read_node(json: &Json) -> Option<Node> {
    let [id, kind, label, hint, width, height, grow, spacing, enabled, on, invalid, shortcut, children] = parts(json) else { return None };
    let is = |json: &Json| matches!(json, Json::Bool(true));
    Some(Node {
        id: number(id)?,
        kind: *KINDS.get(number::<usize>(kind)?)?,
        text: text(label)?,
        hint: text(hint)?,
        width: number(width),
        height: number(height),
        grow: number(grow),
        spacing: number(spacing)?,
        enabled: is(enabled),
        on: is(on),
        invalid: is(invalid),
        shortcut: text(shortcut).and_then(|s| Shortcut::parse(&s).ok()),
        children: parts(children).iter().map(read_node).collect::<Option<_>>()?,
    })
}
fn read_screen(json: &Json) -> Option<Screen> {
    let [root, error] = parts(json) else { return None };
    Some(Screen { root: read_node(root)?, error: text(error) })
}
fn read_event(line: &Json) -> Option<Event> {
    let [name, rest @ ..] = parts(line) else { return None };
    Some(match (text(name)?.as_str(), rest) {
        ("click", [id]) => Event::Click(number(id)?),
        ("write", [id, new]) => Event::Write(number(id)?, text(new)?),
        ("enter", [id]) => Event::Enter(number(id)?),
        ("tick", [id, on]) => Event::Tick(number(id)?, matches!(on, Json::Bool(true))),
        ("refresh", []) => Event::Refresh,
        ("close", []) => Event::Close,
        _ => return None,
    })
}

fn read_message(line: &Json) -> Option<Message> {
    let [name, rest @ ..] = parts(line) else { return None };
    Some(match (text(name)?.as_str(), rest) {
        ("open", [title, screen]) => Message::Open(text(title)?, read_screen(screen)?),
        ("show", [screen, is_answer]) => Message::Show(read_screen(screen)?, matches!(is_answer, Json::Bool(true))),
        ("save", [name]) => Message::Ask(Ask::SavePath(text(name)?)),
        ("open path", []) => Message::Ask(Ask::OpenPath),
        ("end", []) => Message::End,
        _ => return None,
    })
}
fn read_reply(line: &Json) -> Option<Reply> {
    Some(match parts(line) {
        [name, problem] if text(name)? == "failed" => Reply::Failed(text(problem)?),
        [name, path] if text(name)? == "answer" => Reply::Answer(Ok(text(path))),
        [name, problem] if text(name)? == "problem" => Reply::Answer(Err(text(problem)?)),
        _ => Reply::Event(read_event(line)?),
    })
}

/// Reads lines until the other side is gone or writes something else.
fn each_line<T>(from: impl BufRead, read: impl Fn(&Json) -> Option<T>) -> impl Iterator<Item = T> {
    from.lines().map_while(move |line| read(&parse_stored(&line.ok()?).ok()?))
}

// ---------------------------------------------------------------- Both sides

/// Passes on what a program says until it ends. `close` tells the other side that nothing more will come.
pub(crate) fn relay(Ends { to, from, .. }: Ends, lines: impl BufRead + Send + 'static, mut out: impl Write, close: impl FnOnce()) {
    std::thread::spawn(move || {
        for reply in each_line(lines, read_reply) {
            if !to.send(reply) {
                return;
            }
        }
    });
    for message in from {
        // If nobody listens, the thread above ends too, and the program hears that.
        let _ = writeln!(out, "{}", write_message(&message));
    }
    close();
}

/// Shows what a program on the other side asks for, until it ends.
pub fn view(lines: impl BufRead + Send, mut out: impl Write + Send, frontend: &mut dyn Frontend) {
    let (mut link, ends) = crate::ui::connect(crate::hub::Hub::new());
    let replies = std::mem::replace(&mut link.from, std::sync::mpsc::channel().1);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in each_line(lines, read_message) {
                link.send(message);
            }
        });
        scope.spawn(move || {
            for reply in replies {
                let _ = writeln!(out, "{}", write_reply(&reply));
            }
        });
        crate::ui::serve(ends, frontend);
    });
}
