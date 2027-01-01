//! JSON as it is written. The runtime of compiled programs uses this file too.

pub(crate) enum Json {
    Null,
    Bool(bool),
    /// Kept as written, so that nothing is rounded.
    Number(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

const MAX_DEPTH: usize = 200;
pub(crate) const MAX_STORED_DEPTH: usize = 5000;

pub(crate) fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 32 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn describe(json: &Json) -> &'static str {
    match json {
        Json::Null => "null",
        Json::Bool(_) => "true or false",
        Json::Number(_) => "a number",
        Json::Text(_) => "text",
        Json::List(_) => "a list",
        Json::Object(_) => "an object",
    }
}

pub(crate) fn parse(text: &str) -> Result<Json, String> {
    parse_to(text, MAX_DEPTH)
}

/// Reads what `encode_stored` wrote.
pub(crate) fn parse_stored(text: &str) -> Result<Json, String> {
    // A variant with fields takes two levels.
    parse_to(text, 3 * MAX_STORED_DEPTH)
}

fn parse_to(text: &str, max_depth: usize) -> Result<Json, String> {
    let mut reader = Reader { text, pos: 0, depth: 0, max_depth };
    let value = reader.value()?;
    reader.space();
    if reader.pos < text.len() {
        return Err(reader.problem("there is more text after the end"));
    }
    Ok(value)
}

struct Reader<'t> {
    text: &'t str,
    pos: usize,
    depth: usize,
    max_depth: usize,
}

impl Reader<'_> {
    fn problem(&self, what: &str) -> String {
        format!("{what} (line {})", self.text[..self.pos].matches('\n').count() + 1)
    }
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.pos += 1;
        }
    }
    fn eat(&mut self, part: &str) -> bool {
        let found = self.text[self.pos..].starts_with(part);
        if found {
            self.pos += part.len();
        }
        found
    }

    fn value(&mut self) -> Result<Json, String> {
        self.space();
        match self.peek() {
            Some('"') => self.string().map(Json::Text),
            Some('[' | '{') if self.depth >= self.max_depth => Err(self.problem("this is nested too deeply")),
            Some('[') => {
                self.pos += 1;
                self.depth += 1;
                let mut items = Vec::new();
                self.space();
                if !self.eat("]") {
                    loop {
                        items.push(self.value()?);
                        self.space();
                        if self.eat("]") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(self.problem("expected `,` or `]`"));
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::List(items))
            }
            Some('{') => {
                self.pos += 1;
                self.depth += 1;
                let mut entries = Vec::new();
                self.space();
                if !self.eat("}") {
                    loop {
                        self.space();
                        if self.peek() != Some('"') {
                            return Err(self.problem("expected a name in quotes"));
                        }
                        let name = self.string()?;
                        self.space();
                        if !self.eat(":") {
                            return Err(self.problem("expected `:`"));
                        }
                        entries.push((name, self.value()?));
                        self.space();
                        if self.eat("}") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(self.problem("expected `,` or `}`"));
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::Object(entries))
            }
            Some('-' | '0'..='9') => self.number(),
            _ if self.eat("true") => Ok(Json::Bool(true)),
            _ if self.eat("false") => Ok(Json::Bool(false)),
            _ if self.eat("null") => Ok(Json::Null),
            _ => Err(self.problem("expected a value")),
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some('0'..='9')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        self.eat("-");
        let leading_zero = self.peek() == Some('0');
        let whole = self.pos;
        let mut good = self.digits() && !(leading_zero && self.pos > whole + 1);
        if self.eat(".") {
            good &= self.digits();
        }
        if self.eat("e") || self.eat("E") {
            let _ = self.eat("+") || self.eat("-");
            good &= self.digits();
        }
        if good { Ok(Json::Number(self.text[start..self.pos].into())) } else { Err(self.problem("this number is not valid")) }
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else { return Err(self.problem("this text has no closing quote")) };
            self.pos += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(c) = self.peek() else { continue };
                    self.pos += c.len_utf8();
                    out.push(match c {
                        '"' | '\\' | '/' => c,
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'u' => self.unicode()?,
                        _ => return Err(self.problem("unknown escape")),
                    });
                }
                c if (c as u32) < 32 => return Err(self.problem("a line break or control character inside text")),
                c => out.push(c),
            }
        }
    }

    fn unicode(&mut self) -> Result<char, String> {
        let high = self.hex()?;
        let code = if (0xD800..0xDC00).contains(&high) && self.eat("\\u") {
            let low = self.hex()?;
            if !(0xDC00..0xE000).contains(&low) {
                return Err(self.problem("unknown character"));
            }
            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| self.problem("unknown character"))
    }

    fn hex(&mut self) -> Result<u32, String> {
        let digits = self.text.get(self.pos..self.pos + 4).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(digits) = digits else { return Err(self.problem("expected four hexadecimal digits")) };
        self.pos += 4;
        u32::from_str_radix(digits, 16).map_err(|e| e.to_string())
    }
}
