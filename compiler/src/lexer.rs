//! Turns source text into tokens.

use crate::diag::{Diag, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// A name or a keyword; the parser decides which.
    Word(String),
    Int(String),
    Float(String),
    Str(Vec<StrTok>),
    Char(char),
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrTok {
    Text(String),
    /// The tokens between `{` and `}`, ending with `Eof`.
    Code(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// True when a line break comes before this token.
    pub new_line: bool,
}

/// Longest first, so that `==` is not read as two `=`.
const SYMBOLS: &[&str] = &[
    "=>", "==", "!=", "<=", ">=", "+%", "-%", "*%", "+=", "-=", "*=", "/=", "??", "?.", "=", "<", ">", "+",
    "-", "*", "/", "%", "?", "!", ".", ",", ":", ";", "(", ")", "[", "]", "{", "}", "|", "@",
];

const MAX_NESTED_STRINGS: usize = 32;

pub fn lex(source: &str) -> (Vec<Token>, Vec<Diag>) {
    let mut lexer = Lexer { source, pos: 0, diags: Vec::new(), nesting: 0 };
    if source.starts_with('\u{feff}') {
        lexer.pos = '\u{feff}'.len_utf8();
    }
    let tokens = lexer.tokens(false);
    (tokens, lexer.diags)
}

/// Moves tokens, also those inside strings, as if `base` bytes came before the source.
pub fn shift(tokens: &mut [Token], base: usize) {
    for token in tokens {
        token.span = Span::new(token.span.start + base, token.span.end + base);
        if let Tok::Str(parts) = &mut token.tok {
            for part in parts {
                if let StrTok::Code(tokens) = part {
                    shift(tokens, base);
                }
            }
        }
    }
}

struct Lexer<'a> {
    source: &'a str,
    pos: usize,
    diags: Vec<Diag>,
    nesting: usize,
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.pos..]
    }
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }
    fn error(&mut self, start: usize, message: impl Into<String>, help: Option<&str>) {
        let mut diag = Diag::new(Span::new(start, self.pos), message);
        diag.help = help.map(String::from);
        self.diags.push(diag);
    }

    /// Reads to the end of the file or, inside a string, to the `}` that ends the code.
    fn tokens(&mut self, in_string: bool) -> Vec<Token> {
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut new_line = false;
        loop {
            let start = self.pos;
            let Some(c) = self.peek() else { break };
            if c == '\n' {
                if in_string {
                    break;
                }
                new_line = true;
                self.bump();
                continue;
            }
            if c.is_whitespace() {
                self.bump();
                continue;
            }
            if self.rest().starts_with("//") {
                self.pos += self.rest().find('\n').unwrap_or(self.rest().len());
                continue;
            }
            if in_string && c == '}' && depth == 0 {
                break;
            }
            let tok = if c.is_alphabetic() || c == '_' {
                Tok::Word(self.word())
            } else if c.is_ascii_digit() {
                self.number()
            } else if c == '"' {
                self.string()
            } else if c == '\'' {
                self.char_literal()
            } else if let Some(word) = self.foreign_operator() {
                word
            } else if let Some(symbol) = self.symbol() {
                match symbol {
                    "{" => depth += 1,
                    "}" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                Tok::Sym(symbol)
            } else {
                continue;
            };
            out.push(Token { tok, span: Span::new(start, self.pos), new_line });
            new_line = false;
        }
        out.push(Token { tok: Tok::Eof, span: Span::new(self.pos, self.pos), new_line });
        out
    }

    fn word(&mut self) -> String {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            self.bump();
        }
        self.source[start..self.pos].to_string()
    }

    fn number(&mut self) -> Tok {
        let start = self.pos;
        let digits = |lexer: &mut Self| {
            while lexer.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
                lexer.bump();
            }
        };
        digits(self);
        let mut float = false;
        let mut ahead = self.rest().chars();
        if ahead.next() == Some('.') && ahead.next().is_some_and(|c| c.is_ascii_digit()) {
            float = true;
            self.bump();
            digits(self);
        }
        let text = self.source[start..self.pos].replace('_', "");
        if self.peek().is_some_and(char::is_alphabetic) {
            self.word();
            self.error(start, "a number cannot run into a name", Some("put a space or an operator between them"));
        }
        if float { Tok::Float(text) } else { Tok::Int(text) }
    }

    /// Reports `&&` or `||`, then reads it as the word that was meant.
    fn foreign_operator(&mut self) -> Option<Tok> {
        let start = self.pos;
        let (written, instead) =
            [("&&", "and"), ("||", "or")].into_iter().find(|(written, _)| self.rest().starts_with(written))?;
        self.pos += written.len();
        self.error(start, format!("`{written}` is not an operator"), Some(&format!("write `{instead}`")));
        Some(Tok::Word(instead.into()))
    }

    fn symbol(&mut self) -> Option<&'static str> {
        let start = self.pos;
        if let Some(symbol) = SYMBOLS.iter().find(|s| self.rest().starts_with(**s)) {
            self.pos += symbol.len();
            return Some(symbol);
        }
        let c = self.bump().unwrap_or(' ');
        self.error(start, format!("unexpected character `{c}`"), None);
        None
    }

    /// Reads the character after a backslash.
    fn escape(&mut self, start: usize) -> Option<char> {
        match self.peek() {
            Some(c) if c != '\n' => {
                self.bump();
                match c {
                    'n' => Some('\n'),
                    't' => Some('\t'),
                    'r' => Some('\r'),
                    '\\' | '"' | '\'' | '{' | '}' => Some(c),
                    _ => {
                        self.error(start, format!("unknown escape `\\{c}`"), Some("write `\\\\` for a backslash"));
                        None
                    }
                }
            }
            _ => None,
        }
    }

    fn char_literal(&mut self) -> Tok {
        let start = self.pos;
        self.bump();
        let mut value = Vec::new();
        loop {
            match self.peek() {
                None | Some('\n') => {
                    self.error(start, "this character has no closing `'`", None);
                    return Tok::Char(' ');
                }
                Some('\'') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    let at = self.pos;
                    self.bump();
                    value.push(self.escape(at).unwrap_or(' '));
                }
                Some(c) => {
                    self.bump();
                    value.push(c);
                }
            }
        }
        if value.len() != 1 {
            self.error(start, "a `Char` holds exactly one character", Some("use double quotes for a `String`"));
        }
        Tok::Char(value.first().copied().unwrap_or(' '))
    }

    fn string(&mut self) -> Tok {
        let start = self.pos;
        self.bump();
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            match self.peek() {
                None | Some('\n') => {
                    self.error(start, "this string has no closing `\"`", Some("a string must end on the line it starts on"));
                    break;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    let at = self.pos;
                    self.bump();
                    text.extend(self.escape(at));
                }
                Some('{') => {
                    let open = self.pos;
                    self.bump();
                    if self.nesting >= MAX_NESTED_STRINGS {
                        self.error(open, "strings are nested too deeply", None);
                        self.pos = self.source.len();
                        break;
                    }
                    self.nesting += 1;
                    let code = self.tokens(true);
                    self.nesting -= 1;
                    if self.peek() != Some('}') {
                        self.error(open, "this `{` has no closing `}`", Some("write `\\{` for a literal brace"));
                        break;
                    }
                    self.bump();
                    if !text.is_empty() {
                        parts.push(StrTok::Text(std::mem::take(&mut text)));
                    }
                    parts.push(StrTok::Code(code));
                }
                Some(c) => {
                    self.bump();
                    text.push(c);
                }
            }
        }
        if !text.is_empty() {
            parts.push(StrTok::Text(text));
        }
        Tok::Str(parts)
    }
}
