//! A settings file of JSON or JSON with comments, read as spans of its text, so
//! that one member can be added or taken out and every other byte stays: the
//! comments, the order, the commas, the indentation.

use std::ops::Range;

/// One value of the file and where it stands.
#[derive(Debug)]
pub struct Value {
    pub span: Range<usize>,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    Object(Vec<Member>),
    Array(Vec<Value>),
    /// A string (its text without quotes, escapes as written), a number, true,
    /// false or null.
    Scalar(String),
}

#[derive(Debug)]
pub struct Member {
    pub key: String,
    /// From the opening quote of the key.
    pub start: usize,
    pub value: Value,
}

pub struct Document {
    pub text: String,
    pub root: Value,
}

impl Document {
    pub fn parse(text: &str) -> Result<Document, String> {
        let mut parser = Parser {
            bytes: text.as_bytes(),
            at: 0,
        };
        parser.skip();
        let root = parser.value(0)?;
        parser.skip();
        if parser.at != text.len() {
            return Err(parser.error("more text after the end of the document"));
        }
        if !matches!(root.kind, Kind::Object(_)) {
            return Err("the document is not an object".to_string());
        }
        Ok(Document {
            text: text.to_string(),
            root,
        })
    }

    /// The value at a path of member names.
    pub fn get(&self, path: &[&str]) -> Option<&Value> {
        let mut value = &self.root;
        for name in path {
            match &value.kind {
                Kind::Object(members) => {
                    value = &members.iter().find(|member| member.key == *name)?.value
                }
                _ => return None,
            }
        }
        Some(value)
    }

    /// The text of a scalar at a path: `true`, `false`, a string without its quotes.
    pub fn scalar(&self, path: &[&str]) -> Option<&str> {
        match &self.get(path)?.kind {
            Kind::Scalar(text) => Some(text),
            _ => None,
        }
    }

    /// The text with `value` (JSON) as the member at `path`; objects on the way
    /// that are not there are made. Everything else stays as it is.
    pub fn with_member(&self, path: &[&str], value: &serde_json::Value) -> Result<String, String> {
        // The deepest object that is there.
        let mut object = &self.root;
        let mut depth = 0;
        while depth + 1 < path.len() {
            match &object.kind {
                Kind::Object(members) => match members.iter().find(|m| m.key == path[depth]) {
                    Some(member) => {
                        if !matches!(member.value.kind, Kind::Object(_)) {
                            return Err(format!("`{}` is not an object", path[..=depth].join(".")));
                        }
                        object = &member.value;
                        depth += 1;
                    }
                    None => break,
                },
                _ => unreachable!("only objects are walked"),
            }
        }
        let Kind::Object(members) = &object.kind else {
            unreachable!("only objects are walked");
        };
        if members.iter().any(|member| member.key == path[depth]) {
            return Err(format!("`{}` is already there", path[..=depth].join(".")));
        }
        // What goes in: the rest of the path around the value.
        let mut nested = value.clone();
        for name in path[depth + 1..].iter().rev() {
            let mut map = serde_json::Map::new();
            map.insert((*name).to_string(), nested);
            nested = serde_json::Value::Object(map);
        }
        let key = serde_json::to_string(path[depth]).expect("a string");

        let text = &self.text;
        let open = object.span.start;
        let close = object.span.end - 1;
        let unit = indent_unit(text);
        let outer = line_indent(text, open);
        let inner = match members.first() {
            Some(first) => line_indent(text, first.start),
            None => format!("{outer}{unit}"),
        };
        let rendered = render(&nested, &inner, &unit);
        let member = format!("{key}: {rendered}");

        let mut out = String::with_capacity(text.len() + member.len() + 16);
        match members.last() {
            Some(last) => {
                // After the last member's own line, so that its comment stays with it.
                let end = last.value.span.end;
                let mut after = end;
                let bytes = text.as_bytes();
                let mut cursor = end;
                while cursor < close && matches!(bytes[cursor], b' ' | b'\t') {
                    cursor += 1;
                }
                let comma = cursor < close && bytes[cursor] == b',';
                if comma {
                    after = cursor + 1;
                    cursor = after;
                }
                // A comment on the same line belongs to that member.
                let mut probe = cursor;
                while probe < close && matches!(bytes[probe], b' ' | b'\t') {
                    probe += 1;
                }
                if text[probe..close].starts_with("//") {
                    after = text[probe..close]
                        .find('\n')
                        .map(|at| probe + at)
                        .unwrap_or(close);
                } else if text[probe..close].starts_with("/*") {
                    if let Some(at) = text[probe..close].find("*/") {
                        let stop = probe + at + 2;
                        if !text[probe..stop].contains('\n') {
                            after = stop;
                        }
                    }
                }
                out.push_str(&text[..end]);
                if !comma {
                    out.push(',');
                    out.push_str(&text[end..after]);
                } else {
                    out.push_str(&text[end..after]);
                }
                out.push('\n');
                out.push_str(&inner);
                out.push_str(&member);
                // A file that ends its members with a comma keeps doing so.
                if comma {
                    out.push(',');
                }
                out.push_str(&text[after..]);
            }
            None => {
                // `{}`, or braces around blank space or comments only.
                let between = &text[open + 1..close];
                if between.trim().is_empty() {
                    out.push_str(&text[..=open]);
                    out.push('\n');
                    out.push_str(&inner);
                    out.push_str(&member);
                    out.push('\n');
                    out.push_str(&outer);
                    out.push_str(&text[close..]);
                } else {
                    out.push_str(&text[..=open]);
                    out.push('\n');
                    out.push_str(&inner);
                    out.push_str(&member);
                    out.push_str(&text[open + 1..]);
                }
            }
        }
        Document::parse(&out)
            .map_err(|error| format!("the change would break the file: {error}"))?;
        Ok(out)
    }

    /// The text without the member at `path`; None when it is not there.
    pub fn without_member(&self, path: &[&str]) -> Result<Option<String>, String> {
        let Some((last, parents)) = path.split_last() else {
            return Ok(None);
        };
        let Some(parent) = self.get(parents) else {
            return Ok(None);
        };
        let Kind::Object(members) = &parent.kind else {
            return Ok(None);
        };
        let Some(at) = members.iter().position(|member| member.key == *last) else {
            return Ok(None);
        };
        let text = &self.text;
        let bytes = text.as_bytes();
        let member = &members[at];
        let close = parent.span.end - 1;

        // From the start of the member's line when only blanks come before it.
        let mut start = member.start;
        let line_start = text[..start].rfind('\n').map_or(0, |at| at + 1);
        let own_line = text[line_start..start].trim().is_empty();
        if own_line {
            start = line_start;
        }
        let mut end = member.value.span.end;
        let mut cursor = end;
        while cursor < close && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        let comma = cursor < close && bytes[cursor] == b',';
        if comma {
            end = cursor + 1;
        }
        // Its own line goes whole, comment and line break with it.
        if own_line {
            let mut probe = end;
            while probe < close && matches!(bytes[probe], b' ' | b'\t') {
                probe += 1;
            }
            let rest = &text[probe..close];
            if rest.starts_with("//") {
                end = rest.find('\n').map_or(close, |n| probe + n + 1);
            } else if rest.starts_with('\n') {
                end = probe + 1;
            } else if rest.starts_with("\r\n") {
                end = probe + 2;
            }
        }
        let mut out = String::with_capacity(text.len());
        if !comma && at > 0 {
            // The last member: the comma of the one before it goes.
            let previous = &members[at - 1];
            let mut at_comma = previous.value.span.end;
            while at_comma < start && bytes[at_comma] != b',' {
                at_comma += 1;
            }
            if at_comma < start && bytes[at_comma] == b',' {
                out.push_str(&text[..at_comma]);
                out.push_str(&text[at_comma + 1..start]);
                out.push_str(&text[end..]);
            } else {
                out.push_str(&text[..start]);
                out.push_str(&text[end..]);
            }
        } else {
            out.push_str(&text[..start]);
            out.push_str(&text[end..]);
        }
        Document::parse(&out)
            .map_err(|error| format!("the change would break the file: {error}"))?;
        Ok(Some(out))
    }
}

/// The indentation of the line that holds `at`.
fn line_indent(text: &str, at: usize) -> String {
    let line = text[..at].rfind('\n').map_or(0, |n| n + 1);
    text[line..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// One step of indentation, as the file has it: a tab, or the spaces of the
/// first indented line (two when no line is).
fn indent_unit(text: &str) -> String {
    for line in text.lines() {
        let indent: String = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if !indent.is_empty() && !line.trim_start().is_empty() {
            return if indent.starts_with('\t') {
                "\t".to_string()
            } else {
                indent
            };
        }
    }
    "  ".to_string()
}

/// A value as indented text; `base` is the indentation of the line it starts on.
fn render(value: &serde_json::Value, base: &str, unit: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).expect("a value");
    let mut out = String::new();
    for (number, line) in pretty.lines().enumerate() {
        if number > 0 {
            out.push('\n');
            out.push_str(base);
            let spaces = line.len() - line.trim_start().len();
            for _ in 0..spaces / 2 {
                out.push_str(unit);
            }
        }
        out.push_str(line.trim_start());
    }
    out
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn error(&self, what: &str) -> String {
        let line = 1 + self.bytes[..self.at.min(self.bytes.len())]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        format!("{what} (line {line})")
    }

    /// Blanks and comments.
    fn skip(&mut self) {
        loop {
            while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
            // A byte order mark counts as a blank.
            if self.bytes[self.at..].starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.at += 3;
                continue;
            }
            if self.bytes[self.at..].starts_with(b"//") {
                while self.at < self.bytes.len() && self.bytes[self.at] != b'\n' {
                    self.at += 1;
                }
            } else if self.bytes[self.at..].starts_with(b"/*") {
                match find(&self.bytes[self.at + 2..], b"*/") {
                    Some(end) => self.at += 2 + end + 2,
                    None => self.at = self.bytes.len(),
                }
            } else {
                return;
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > 64 {
            return Err(self.error("nested too deep"));
        }
        let start = self.at;
        let Some(&byte) = self.bytes.get(self.at) else {
            return Err(self.error("the document ends too soon"));
        };
        let kind = match byte {
            b'{' => {
                self.at += 1;
                let mut members: Vec<Member> = Vec::new();
                loop {
                    self.skip();
                    match self.bytes.get(self.at) {
                        Some(b'}') => {
                            self.at += 1;
                            break;
                        }
                        Some(b'"') => {
                            let key_start = self.at;
                            let key = self.string()?;
                            self.skip();
                            if self.bytes.get(self.at) != Some(&b':') {
                                return Err(self.error("a `:` is missing"));
                            }
                            self.at += 1;
                            self.skip();
                            let value = self.value(depth + 1)?;
                            members.push(Member {
                                key,
                                start: key_start,
                                value,
                            });
                            self.skip();
                            match self.bytes.get(self.at) {
                                Some(b',') => self.at += 1,
                                Some(b'}') => {}
                                _ => return Err(self.error("a `,` or `}` is missing")),
                            }
                        }
                        _ => return Err(self.error("a member name or `}` is missing")),
                    }
                }
                Kind::Object(members)
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip();
                    match self.bytes.get(self.at) {
                        Some(b']') => {
                            self.at += 1;
                            break;
                        }
                        Some(_) => {
                            items.push(self.value(depth + 1)?);
                            self.skip();
                            match self.bytes.get(self.at) {
                                Some(b',') => self.at += 1,
                                Some(b']') => {}
                                _ => return Err(self.error("a `,` or `]` is missing")),
                            }
                        }
                        None => return Err(self.error("the document ends too soon")),
                    }
                }
                Kind::Array(items)
            }
            b'"' => Kind::Scalar(self.string()?),
            _ => {
                while self.at < self.bytes.len()
                    && !matches!(
                        self.bytes[self.at],
                        b',' | b'}' | b']' | b'/' | b' ' | b'\t' | b'\r' | b'\n'
                    )
                {
                    self.at += 1;
                }
                let word = &self.bytes[start..self.at];
                let word = std::str::from_utf8(word).map_err(|_| self.error("not text"))?;
                let known =
                    matches!(word, "true" | "false" | "null") || word.parse::<f64>().is_ok();
                if !known {
                    self.at = start;
                    return Err(self.error("a value is not one"));
                }
                Kind::Scalar(word.to_string())
            }
        };
        Ok(Value {
            span: start..self.at,
            kind,
        })
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let start = self.at;
        while let Some(&byte) = self.bytes.get(self.at) {
            match byte {
                b'"' => {
                    let text = std::str::from_utf8(&self.bytes[start..self.at])
                        .map_err(|_| self.error("not text"))?
                        .to_string();
                    self.at += 1;
                    return Ok(text);
                }
                b'\\' => self.at += 2,
                b'\n' => break,
                _ => self.at += 1,
            }
        }
        Err(self.error("a string does not end"))
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
