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
    "..<", "..=", "..", "=>", "==", "!=", "<=", ">=", "+%", "-%", "*%", "+=", "-=", "*=", "/=", "??", "?.", "=", "<", ">", "+",
    "-", "*", "/", "%", "?", "!", ".", ",", ":", ";", "(", ")", "[", "]", "{", "}", "|", "@",
];

/// Around text of several lines.
const LONG: &str = "\"\"\"";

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
            let tok = if self.rest().starts_with("r\"") {
                self.bump();
                self.string(true)
            } else if c.is_alphabetic() || c == '_' {
                Tok::Word(self.word())
            } else if c.is_ascii_digit() {
                self.number()
            } else if c == '"' {
                self.string(false)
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

    /// Reads `{code}` in a string. Gives `false` if it has no end.
    fn code(&mut self, text: &mut String, parts: &mut Vec<StrTok>) -> bool {
        let open = self.pos;
        self.bump();
        if self.nesting >= MAX_NESTED_STRINGS {
            self.error(open, "strings are nested too deeply", None);
            self.pos = self.source.len();
            return false;
        }
        self.nesting += 1;
        let code = self.tokens(true);
        self.nesting -= 1;
        if self.peek() != Some('}') {
            self.error(open, "this `{` has no closing `}`", Some("write `\\{` for a literal brace"));
            return false;
        }
        self.bump();
        if !text.is_empty() {
            parts.push(StrTok::Text(std::mem::take(text)));
        }
        parts.push(StrTok::Code(code));
        true
    }

    /// Reads text of several lines, from after its opening `"""`.
    fn long_string(&mut self, start: usize, raw: bool) -> Tok {
        let mut parts = Vec::new();
        let mut text = String::new();
        if self.nesting > 0 {
            self.error(start, "text of several lines cannot be inside `{ }`", Some("give it a name first"));
            self.pos += self.rest().find('\n').unwrap_or(self.rest().len());
            return Tok::Str(parts);
        }
        let opening = self.rest().split('\n').next().unwrap_or("");
        if !opening.trim().is_empty() {
            self.error(start, "the text starts on the line after `\"\"\"`", Some("add a line break here, and one before the closing `\"\"\"`"));
            if let Some(end) = opening.find(LONG) {
                self.pos += end + LONG.len();
                return Tok::Str(parts);
            }
        }
        self.pos += opening.len();
        // The closing line says how much indentation is not part of the text.
        let closing = self.rest().split('\n').skip(1).find(|line| line.trim_start().starts_with(LONG));
        let Some(closing) = closing else {
            self.error(start, "this text has no closing `\"\"\"`", Some("put it on a line of its own"));
            self.pos = self.source.len();
            return Tok::Str(parts);
        };
        let indent = &closing[..closing.len() - closing.trim_start().len()];
        let mut is_first = true;
        let mut complained = false;
        loop {
            // The line break before this line.
            self.bump();
            let line = self.rest().split('\n').next().unwrap_or("");
            if line.trim_start().starts_with(LONG) {
                self.pos += indent.len() + LONG.len();
                break;
            }
            if !std::mem::take(&mut is_first) {
                text.push('\n');
            }
            let end = self.pos + line.strip_suffix('\r').unwrap_or(line).len();
            if line.starts_with(indent) {
                self.pos += indent.len();
            } else if line.trim().is_empty() {
                self.pos = end;
            } else if !std::mem::replace(&mut complained, true) {
                let at = self.pos;
                self.pos = end;
                self.error(at, "this line is indented less than the closing `\"\"\"`", Some("the closing `\"\"\"` sets how much indentation is left out"));
                self.pos = at;
            }
            while self.pos < end {
                match self.peek() {
                    Some('"') if self.rest().starts_with(LONG) => {
                        let at = self.pos;
                        self.pos += LONG.len();
                        self.error(at, "the closing `\"\"\"` goes on a line of its own", None);
                        return Tok::Str(parts);
                    }
                    Some('\\') if !raw => {
                        let at = self.pos;
                        self.bump();
                        if self.pos == end {
                            self.error(at, "nothing follows this `\\`", Some("write `\\\\` for a backslash"));
                        } else {
                            text.extend(self.escape(at));
                        }
                    }
                    Some('{') if !raw => {
                        if !self.code(&mut text, &mut parts) {
                            self.pos = self.pos.max(end);
                        }
                    }
                    Some(c) => {
                        self.bump();
                        text.push(c);
                    }
                    None => break,
                }
            }
            self.pos += self.rest().find('\n').unwrap_or(self.rest().len());
        }
        if !text.is_empty() {
            parts.push(StrTok::Text(text));
        }
        Tok::Str(parts)
    }

    /// Reads a string. In a raw one, `\` and `{` mean nothing special.
    fn string(&mut self, raw: bool) -> Tok {
        let start = self.pos;
        if self.rest().starts_with(LONG) {
            self.pos += LONG.len();
            return self.long_string(start, raw);
        }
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
                Some('\\') if !raw => {
                    let at = self.pos;
                    self.bump();
                    text.extend(self.escape(at));
                }
                Some('{') if !raw => {
                    if !self.code(&mut text, &mut parts) {
                        break;
                    }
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
