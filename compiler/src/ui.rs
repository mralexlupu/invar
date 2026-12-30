//! What passes between a running program and whatever draws its window.
//!
//! The program runs on its own thread and describes the window as plain data. The other side draws it and
//! sends back what the user does. They take turns, so what is on the screen always matches the program.

use std::sync::mpsc::{Receiver, Sender, channel};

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
    MoneyField,
    DateField,
}

impl Kind {
    pub fn is_field(self) -> bool {
        matches!(self, Kind::TextField | Kind::TextArea | Kind::NumberField | Kind::MoneyField | Kind::DateField)
    }
    pub fn holds_widgets(self) -> bool {
        matches!(self, Kind::Column | Kind::Row | Kind::Scroll)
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
    Show(Screen),
    Ask(Ask),
}

pub(crate) enum Reply {
    Event(Event),
    /// The window could not open.
    Failed(String),
    Answer(Result<Option<String>, String>),
}

/// The program's end of the conversation.
pub(crate) struct Link {
    pub to: Sender<Message>,
    pub from: Receiver<Reply>,
}

/// An open window, as seen by the side that draws it.
pub struct Session {
    pub screen: Screen,
    to: Sender<Reply>,
    from: Receiver<Message>,
    ended: bool,
}

impl Session {
    /// Passes on an event and waits for the new screen. Returns false once the program is done with the window.
    /// `ask` answers questions that come up on the way.
    pub fn send(&mut self, event: Event, ask: &mut dyn FnMut(Ask) -> Result<Option<String>, String>) -> bool {
        self.ended |= event == Event::Close || self.to.send(Reply::Event(event)).is_err();
        while !self.ended {
            match self.from.recv() {
                Ok(Message::Show(screen)) => {
                    self.screen = screen;
                    return true;
                }
                Ok(Message::Ask(question)) => self.ended = self.to.send(Reply::Answer(ask(question))).is_err(),
                // The program stopped, or it never opens a second window.
                Ok(Message::Open(..)) | Err(_) => self.ended = true,
            }
        }
        false
    }
}

/// Makes both ends, for the program and for `serve`.
pub(crate) fn connect() -> (Link, (Sender<Reply>, Receiver<Message>)) {
    let (to_front, from_program) = channel();
    let (to_program, from_front) = channel();
    (Link { to: to_front, from: from_front }, (to_program, from_program))
}

/// Shows what the program asks for until it ends.
pub(crate) fn serve((to, mut from): (Sender<Reply>, Receiver<Message>), frontend: &mut dyn Frontend) {
    while let Ok(message) = from.recv() {
        let reply = match message {
            Message::Open(title, screen) => {
                let mut session = Session { screen, to: to.clone(), from, ended: false };
                let result = frontend.window(&title, &mut session);
                from = session.from;
                match result {
                    Ok(()) => Reply::Event(Event::Close),
                    Err(problem) => Reply::Failed(problem),
                }
            }
            Message::Ask(question) => Reply::Answer(frontend.ask(question)),
            Message::Show(_) => continue,
        };
        if to.send(reply).is_err() {
            return;
        }
    }
}
