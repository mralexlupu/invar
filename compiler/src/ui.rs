//! What passes between a running program and whatever draws its window.
//!
//! The program runs on its own thread and describes the window as plain data. The other side draws it and
//! sends back what the user does. The program answers each event with a new screen, and sends more of them when its tasks
//! change something in between. The side that draws never depends on a quick answer: until one comes, it shows what the user
//! wrote and ticked on top of the last screen.

use crate::tasks::Hub;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Column,
    Row,
    /// A column that scrolls when its content does not fit.
    Scroll,
    Spacer,
    Text,
    Heading,
    Button,
    ListItem,
    Checkbox,
    TextField,
    TextArea,
    NumberField,
    DateField,
}

impl Kind {
    pub fn is_field(self) -> bool {
        matches!(self, Kind::TextField | Kind::TextArea | Kind::NumberField | Kind::DateField)
    }
    pub fn holds_widgets(self) -> bool {
        matches!(self, Kind::Column | Kind::Row | Kind::Scroll)
    }
}

/// Keys that use a button from anywhere in its window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    /// On a Mac this is the command key.
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// A capital letter, a digit, `F1` to `F12`, `Enter`, `Delete` or `Escape`.
    pub key: String,
}

impl Shortcut {
    /// Reads something like `Ctrl+Shift+S`. Fails with advice.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parts: Vec<&str> = text.split('+').collect();
        let key = parts.pop().unwrap_or_default().to_string();
        let mut found = Shortcut { ctrl: false, shift: false, alt: false, key };
        for part in parts {
            let place = match part {
                "Ctrl" => &mut found.ctrl,
                "Shift" => &mut found.shift,
                "Alt" => &mut found.alt,
                _ => return Err("write it like `Ctrl+S`, `Ctrl+Shift+S` or `F5`".into()),
            };
            if std::mem::replace(place, true) {
                return Err(format!("`{part}` is there twice"));
            }
        }
        let key = found.key.as_str();
        let is_function = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=12).contains(&n) && key == format!("F{n}"));
        let is_sign = key.len() == 1 && key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        if !is_function && !is_sign && !["Enter", "Delete", "Escape"].contains(&key) {
            return Err("the key is a capital letter, a digit, `F1` to `F12`, `Enter`, `Delete` or `Escape`".into());
        }
        if !found.ctrl && !is_function && key != "Escape" {
            return Err("add `Ctrl`, because the key alone is needed for typing and for using widgets".into());
        }
        if found.ctrl && !found.alt && !found.shift && ["A", "C", "V", "X", "Y", "Z", "Q", "0"].contains(&key) {
            return Err(format!("`{text}` already has a meaning in every window"));
        }
        if found.alt && key == "F4" {
            return Err("this closes the window on many systems".into());
        }
        Ok(found)
    }
}

impl std::fmt::Display for Shortcut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (name, is_held) in [("Ctrl+", self.ctrl), ("Shift+", self.shift), ("Alt+", self.alt)] {
            if is_held {
                f.write_str(name)?;
            }
        }
        f.write_str(&self.key)
    }
}

/// One widget.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Stays the same while the widget keeps its place or its key.
    pub id: u64,
    pub kind: Kind,
    /// Its label, or the content of a field.
    pub text: String,
    pub hint: String,
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Its share of the leftover space.
    pub grow: Option<f32>,
    pub spacing: f32,
    /// False for a button whose action is not allowed now.
    pub enabled: bool,
    /// Selected or ticked.
    pub on: bool,
    /// A field whose text is not a value of its type.
    pub invalid: bool,
    pub shortcut: Option<Shortcut>,
    pub children: Vec<Node>,
}

/// Everything a window shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub root: Node,
    /// An error to show on top, until the next event.
    pub error: Option<String>,
}

/// What the user did.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Used a button or a list item.
    Click(u64),
    /// Changed the text of a field.
    Write(u64, String),
    /// Pressed Enter in a field with one line.
    Enter(u64),
    /// Changed a checkbox.
    Tick(u64, bool),
    /// Nothing, but time passed, so the date may be different.
    Refresh,
    Close,
}

/// A question that the system's own dialogs answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Where to save. Holds the suggested file name.
    SavePath(String),
    OpenPath,
}

/// Shows windows and dialogs.
pub trait Frontend {
    /// Shows a window until the user closes it or the session ends. Fails if there can be no window here.
    fn window(&mut self, title: &str, session: &mut Session) -> Result<(), String>;
    /// `None` means that the user cancelled.
    fn ask(&mut self, ask: Ask) -> Result<Option<String>, String>;
}

/// For programs that run where there is nobody to look at a window, such as in tests.
pub struct NoWindows;

impl Frontend for NoWindows {
    fn window(&mut self, _title: &str, _session: &mut Session) -> Result<(), String> {
        Err("windows cannot open here".into())
    }
    fn ask(&mut self, _ask: Ask) -> Result<Option<String>, String> {
        Err("dialogs cannot open here".into())
    }
}

pub(crate) enum Message {
    Open(String, Screen),
    /// The second value says whether this answers an event.
    Show(Screen, bool),
    Ask(Ask),
    /// The program is done with the window.
    End,
}

pub(crate) enum Reply {
    Event(Event),
    /// The window could not open.
    Failed(String),
    Answer(Result<Option<String>, String>),
}

type Waker = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

fn wake(waker: &Waker) {
    if let Some(wake) = &*waker.lock().unwrap_or_else(|e| e.into_inner()) {
        wake();
    }
}

/// The program's end of the conversation.
pub(crate) struct Link {
    pub hub: Arc<Hub>,
    /// Empty only while this is dropped.
    to: Option<Sender<Message>>,
    pub from: Receiver<Reply>,
    waker: Waker,
}

impl Link {
    pub fn send(&self, message: Message) {
        if let Some(to) = &self.to {
            // If nobody listens, `from` has ended too.
            let _ = to.send(message);
        }
        wake(&self.waker);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.to = None;
        wake(&self.waker);
    }
}

/// Sends to the program, and lets it look.
pub(crate) struct ToProgram {
    hub: Arc<Hub>,
    to: Option<Sender<Reply>>,
}

impl ToProgram {
    fn send(&self, reply: Reply) -> bool {
        let sent = self.to.as_ref().is_some_and(|to| to.send(reply).is_ok());
        self.hub.poke();
        sent
    }
}

impl Clone for ToProgram {
    fn clone(&self) -> Self {
        ToProgram { hub: self.hub.clone(), to: self.to.clone() }
    }
}

impl Drop for ToProgram {
    fn drop(&mut self) {
        self.to = None;
        self.hub.poke();
    }
}

/// An open window, as seen by the side that draws it.
pub struct Session {
    pub screen: Screen,
    to: ToProgram,
    from: Receiver<Message>,
    waker: Waker,
    ended: bool,
    /// What the program has not answered yet, oldest first.
    unanswered: VecDeque<Event>,
}

/// What happened since the last look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    None,
    Screen,
    /// The program is done with the window.
    End,
}

type Asked<'a> = &'a mut dyn FnMut(Ask) -> Result<Option<String>, String>;

impl Session {
    /// Passes on an event and waits for the new screen, however long it takes. Returns false once the program is done with
    /// the window. `ask` answers questions that come up on the way.
    pub fn send(&mut self, event: Event, ask: Asked) -> bool {
        self.pass_on(event);
        while !self.ended && self.is_behind() {
            self.wait(ask);
        }
        !self.ended
    }

    /// As `send`, but waits only this long, and not at all while the program is still busy with earlier events. After that
    /// `poll` gives the new screen.
    pub fn post(&mut self, event: Event, patience: Duration, ask: Asked) -> bool {
        let until = Instant::now() + patience;
        let was_behind = self.is_behind();
        self.pass_on(event);
        while !self.ended && !was_behind && self.is_behind() {
            match self.from.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(message) => {
                    self.take(message, ask);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => self.ended = true,
            }
        }
        !self.ended
    }

    /// Whether the program has yet to answer an event.
    pub fn is_behind(&self) -> bool {
        !self.unanswered.is_empty()
    }

    fn pass_on(&mut self, event: Event) {
        self.ended |= event == Event::Close || !self.to.send(Reply::Event(event.clone()));
        self.unanswered.push_back(event);
        self.show_unanswered();
    }

    /// Shows what the user did since the screen was made, as the program will most likely show it too.
    fn show_unanswered(&mut self) {
        fn find(node: &mut Node, id: u64) -> Option<&mut Node> {
            if node.id == id { Some(node) } else { node.children.iter_mut().find_map(|c| find(c, id)) }
        }
        if self.is_behind() {
            // Every event closes the message.
            self.screen.error = None;
        }
        for event in &self.unanswered {
            match event {
                Event::Write(id, text) => {
                    if let Some(node) = find(&mut self.screen.root, *id) {
                        node.text.clone_from(text);
                    }
                }
                Event::Tick(id, on) => {
                    if let Some(node) = find(&mut self.screen.root, *id) {
                        node.on = *on;
                    }
                }
                _ => {}
            }
        }
    }

    fn take(&mut self, message: Message, ask: Asked) -> News {
        match message {
            Message::Show(screen, is_answer) => {
                if is_answer {
                    self.unanswered.pop_front();
                }
                self.screen = screen;
                self.show_unanswered();
                return News::Screen;
            }
            Message::Ask(question) => {
                self.ended |= !self.to.send(Reply::Answer(ask(question)));
            }
            // It never opens a second window.
            Message::Open(..) | Message::End => self.ended = true,
        }
        if self.ended { News::End } else { News::None }
    }

    /// Takes what the program has sent, without waiting.
    pub fn poll(&mut self, ask: Asked) -> News {
        let mut news = News::None;
        while !self.ended {
            match self.from.try_recv() {
                Ok(message) => {
                    if self.take(message, ask) == News::Screen {
                        news = News::Screen;
                    }
                }
                Err(TryRecvError::Empty) => return news,
                Err(TryRecvError::Disconnected) => self.ended = true,
            }
        }
        News::End
    }

    /// Waits for the next thing that the program sends.
    pub fn wait(&mut self, ask: Asked) -> News {
        while !self.ended {
            match self.from.recv() {
                Ok(message) => match self.take(message, ask) {
                    News::None => {}
                    news => return news,
                },
                Err(_) => self.ended = true,
            }
        }
        News::End
    }

    /// What to call, from another thread, when `poll` has something to take.
    pub fn when_changed(&mut self, wake: impl Fn() + Send + 'static) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(wake));
    }
}

/// What the side that draws needs for a conversation.
pub(crate) struct Ends {
    to: ToProgram,
    from: Receiver<Message>,
    waker: Waker,
}

/// Makes both ends, for the program and for `serve`.
pub(crate) fn connect(hub: Arc<Hub>) -> (Link, Ends) {
    let (to_front, from_program) = channel();
    let (to_program, from_front) = channel();
    let waker = Waker::default();
    let link = Link { hub: hub.clone(), to: Some(to_front), from: from_front, waker: waker.clone() };
    (link, Ends { to: ToProgram { hub, to: Some(to_program) }, from: from_program, waker })
}

/// Shows what the program asks for until it ends.
pub(crate) fn serve(Ends { to, mut from, waker }: Ends, frontend: &mut dyn Frontend) {
    while let Ok(message) = from.recv() {
        let reply = match message {
            Message::Open(title, screen) => {
                let mut session = Session { screen, to: to.clone(), from, waker: waker.clone(), ended: false, unanswered: VecDeque::new() };
                let result = frontend.window(&title, &mut session);
                *waker.lock().unwrap_or_else(|e| e.into_inner()) = None;
                from = session.from;
                match result {
                    Ok(()) => Reply::Event(Event::Close),
                    Err(problem) => Reply::Failed(problem),
                }
            }
            Message::Ask(question) => Reply::Answer(frontend.ask(question)),
            Message::Show(..) | Message::End => continue,
        };
        if !to.send(reply) {
            return;
        }
    }
}
