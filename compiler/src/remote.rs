//! Shows the windows of a program that runs elsewhere. The two sides send each other lines of JSON.
//!
//! The program's side is a `Frontend`, and `view` is the side that shows the windows. The runtime of compiled programs uses
//! this file too, in the version for tests.

use crate::json_text::{Json, parse_stored, quote};
use crate::ui::{Ask, Event, Frontend, Kind, Link, Message, Node, Reply, Screen, Session, Shortcut};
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
fn write_ask(ask: &Ask) -> String {
    match ask {
        Ask::SavePath(name) => format!("[\"save\",{}]", quote(name)),
        Ask::OpenPath => "[\"open path\"]".into(),
    }
}
fn write_answer(answer: &Result<Option<String>, String>) -> String {
    match answer {
        Ok(path) => format!("[\"answer\",{}]", maybe(path, |p| quote(p))),
        Err(problem) => format!("[\"problem\",{}]", quote(problem)),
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

/// The next line, or `None` if the other side is gone.
fn read_line(from: &mut dyn BufRead) -> Option<Json> {
    let mut line = String::new();
    from.read_line(&mut line).ok().filter(|n| *n > 0)?;
    parse_stored(&line).ok()
}

// ---------------------------------------------------------------- The program's side

/// Sends windows and questions to whoever calls `view`.
pub struct Remote<R, W> {
    pub from: R,
    pub to: W,
}

impl<R: BufRead, W: Write> Remote<R, W> {
    fn question(&mut self, ask: &Ask) -> Result<Option<String>, String> {
        let gone = || "the window is gone".to_string();
        writeln!(self.to, "{}", write_ask(ask)).map_err(|_| gone())?;
        let line = read_line(&mut self.from).ok_or_else(gone)?;
        match parts(&line) {
            [name, path] if text(name).as_deref() == Some("answer") => Ok(text(path)),
            [_, problem] => Err(text(problem).unwrap_or_default()),
            _ => Err(gone()),
        }
    }
}

impl<R: BufRead, W: Write> Frontend for Remote<R, W> {
    fn window(&mut self, title: &str, session: &mut Session) -> Result<(), String> {
        let _ = writeln!(self.to, "[\"open\",{},{}]", quote(title), write_screen(&session.screen));
        loop {
            let line = read_line(&mut self.from);
            if let Some([name, problem]) = line.as_ref().map(parts)
                && text(name).as_deref() == Some("failed")
            {
                return Err(text(problem).unwrap_or_default());
            }
            let event = line.as_ref().and_then(read_event).unwrap_or(Event::Close);
            if !session.send(event, &mut |ask| self.question(&ask)) {
                let _ = writeln!(self.to, "[\"end\"]");
                return Ok(());
            }
            let _ = writeln!(self.to, "[\"show\",{}]", write_screen(&session.screen));
        }
    }
    fn ask(&mut self, ask: Ask) -> Result<Option<String>, String> {
        self.question(&ask)
    }
}

// ---------------------------------------------------------------- The other side

/// Shows what a program on the other side asks for, until it ends.
pub fn view(mut from: impl BufRead + Send, mut to: impl Write + Send, frontend: &mut dyn Frontend) {
    let (link, ends) = crate::ui::connect(crate::tasks::Hub::new());
    std::thread::scope(|scope| {
        scope.spawn(move || pass_on(&link, &mut from, &mut to));
        crate::ui::serve(ends, frontend);
    });
}

/// The program sends something and then waits, so there is always one answer to pass back.
fn pass_on(link: &Link, from: &mut dyn BufRead, to: &mut dyn Write) -> Option<()> {
    while let Some(line) = read_line(from) {
        let [name, rest @ ..] = parts(&line) else { return None };
        link.send(match (text(name)?.as_str(), rest) {
            ("open", [title, screen]) => Message::Open(text(title)?, read_screen(screen)?),
            ("show", [screen]) => Message::Show(read_screen(screen)?, true),
            ("save", [name]) => Message::Ask(Ask::SavePath(text(name)?)),
            ("open path", []) => Message::Ask(Ask::OpenPath),
            ("end", []) => {
                // The one who closed the window does not wait for anything.
                continue;
            }
            _ => return None,
        });
        let answer = match link.from.recv().ok()? {
            Reply::Event(event) => write_event(&event),
            Reply::Failed(problem) => format!("[\"failed\",{}]", quote(&problem)),
            Reply::Answer(answer) => write_answer(&answer),
        };
        writeln!(to, "{answer}").ok()?;
    }
    Some(())
}
