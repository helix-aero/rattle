// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Erases what Rattle adds to Rust: ghost code, contracts, levels and marks.
//!
//! What is left of the backend's own dialect is Rust with the same meaning, wherever the original's
//! proofs hold: they show that no operator overflows and that every index is in bounds.

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Space,
    Word,
    Number,
    Literal,
    Lifetime,
    Mark,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
}

fn lex(text: &str) -> Result<Vec<Token<'_>>, String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let rest = &text[at..];
        let first = rest.chars().next().unwrap();
        let kind = if first.is_whitespace() {
            while text[at..].chars().next().is_some_and(char::is_whitespace) {
                at += text[at..].chars().next().unwrap().len_utf8();
            }
            Kind::Space
        } else if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            Kind::Space
        } else if first == '"' || rest.starts_with("b\"") {
            at += if first == 'b' { 2 } else { 1 };
            while bytes[at] != b'"' {
                at += if bytes[at] == b'\\' { 2 } else { 1 };
            }
            at += 1;
            Kind::Literal
        } else if first == '\'' || rest.starts_with("b'") {
            let body = if first == 'b' { 2 } else { 1 };
            let mut chars = rest[body..].char_indices();
            let (_, one) = chars.next().ok_or("a quote ends the file")?;
            let after = chars.next();
            if one == '\\' {
                at += body + 2;
                while bytes[at] != b'\'' {
                    at += 1;
                }
                at += 1;
                Kind::Literal
            } else if after.is_some_and(|(_, c)| c == '\'') {
                at += body + one.len_utf8() + 1;
                Kind::Literal
            } else {
                at += 1;
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                    at += 1;
                }
                Kind::Lifetime
            }
        } else if first.is_ascii_digit() {
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                at += 1;
            }
            Kind::Number
        } else if first == '_' || first.is_alphabetic() {
            while text[at..].chars().next().is_some_and(|c| c == '_' || c.is_alphanumeric()) {
                at += text[at..].chars().next().unwrap().len_utf8();
            }
            Kind::Word
        } else {
            at += first.len_utf8();
            Kind::Mark
        };
        let text = if rest.starts_with("//") { "" } else { &text[start..at] };
        tokens.push(Token { kind, text });
    }
    Ok(tokens)
}

struct Eraser<'a> {
    tokens: Vec<Token<'a>>,
    at: usize,
    out: String,
    own: &'a str,
    names: &'a [&'a str],
    last: &'a str,
}

const CLAUSES: &[&str] = &["requires", "ensures", "canceled", "panics_only_if", "total_if", "always"];
const MARKS: &[&str] = &["total", "never_panics", "partial", "unconfined", "confined", "targets", "dialect"];

pub fn translate(text: &str, own: &str, names: &[&str]) -> Result<String, String> {
    let mut eraser = Eraser {
        tokens: lex(text)?,
        at: 0,
        out: String::with_capacity(text.len()),
        own,
        names,
        last: "",
    };
    while eraser.at < eraser.tokens.len() {
        eraser.step()?;
    }
    Ok(eraser.out)
}

impl<'a> Eraser<'a> {
    /// The position of the significant token this many after `at`.
    fn ahead(&self, mut count: usize) -> usize {
        let mut at = self.at;
        loop {
            while at < self.tokens.len() && self.tokens[at].kind == Kind::Space {
                at += 1;
            }
            if count == 0 || at >= self.tokens.len() {
                return at;
            }
            count -= 1;
            at += 1;
        }
    }

    fn peek(&self, count: usize) -> &'a str {
        self.tokens.get(self.ahead(count)).map_or("", |it| it.text)
    }

    fn skip(&mut self, count: usize) {
        self.at = self.ahead(count);
    }

    fn emit(&mut self) {
        let token = self.tokens[self.at];
        self.out.push_str(token.text);
        if token.kind != Kind::Space {
            self.last = token.text;
        }
        self.at += 1;
    }

    /// Skips a bracketed group that starts at the next significant token.
    fn skip_group(&mut self) -> Result<(), String> {
        self.skip(0);
        let mut depth = 0;
        loop {
            let token = self.tokens.get(self.at).ok_or("a group isn't closed")?;
            self.at += 1;
            if token.kind != Kind::Mark {
                continue;
            }
            match token.text {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Ok(());
            }
        }
    }

    fn step(&mut self) -> Result<(), String> {
        let token = self.tokens[self.at];
        match token.kind {
            Kind::Word => self.word(token.text),
            Kind::Mark if token.text == "#" => self.attribute(),
            Kind::Mark if token.text == "<" && self.peek(1) == "level" && self.peek(3) == ">" => {
                self.skip(4);
                Ok(())
            }
            Kind::Mark if token.text == "<" && self.peek(1) == "l" && self.peek(2) == ">" => {
                self.skip(3);
                Ok(())
            }
            Kind::Mark if token.text == "," && self.peek(1) == "level" && self.peek(2) == "l" => {
                self.skip(3);
                Ok(())
            }
            _ => {
                self.emit();
                Ok(())
            }
        }
    }

    fn word(&mut self, word: &'a str) -> Result<(), String> {
        let next = self.peek(1);
        if word == "ghost" {
            return self.ghost();
        }
        if word == "prove" && next == "!" {
            self.skip(2);
            self.skip_group()?;
            self.skip_if(";");
            return Ok(());
        }
        if CLAUSES.contains(&word) && self.last != "." {
            let mut count = 1;
            if self.peek(count) == "*" {
                count += 1;
            }
            if self.peek(count) != "{" && self.peek(count + 1) == "{" {
                count += 1;
            }
            if self.peek(count) == "{" {
                self.skip(count);
                return self.skip_group();
            }
        }
        if word == "where" {
            return self.bounds();
        }
        if word == "impl" && self.is_model() {
            while self.peek(0) != "{" {
                self.skip(1);
            }
            return self.skip_group();
        }
        if word == "use" && self.peek(1) == "std" && self.peek(7) == "Model" {
            while self.peek(0) != ";" {
                self.skip(1);
            }
            self.skip(1);
            return Ok(());
        }
        let is_head = next == ":" && self.peek(2) == ":" && !matches!(self.last, ":" | ".");
        if word == "crate" && is_head {
            self.out.push_str("crate::");
            self.out.push_str(self.own);
            self.last = self.own;
            self.at += 1;
            return Ok(());
        }
        if is_head && self.names.contains(&word) {
            self.out.push_str("crate::");
        }
        self.emit();
        Ok(())
    }

    fn skip_if(&mut self, text: &str) {
        if self.peek(0) == text {
            self.skip(1);
        }
    }

    fn ghost(&mut self) -> Result<(), String> {
        while self.peek(0) != "{" {
            self.skip(1);
        }
        self.skip_group()?;
        self.skip_if(";");
        self.skip_if(",");
        Ok(())
    }

    /// Whether this impl gives a type's model, which only clauses see.
    fn is_model(&self) -> bool {
        let mut count = 1;
        while !matches!(self.peek(count), "{" | ";" | "") {
            if self.peek(count) == "Model" && self.peek(count + 1) == "for" {
                return true;
            }
            count += 1;
        }
        false
    }

    /// Keeps the bounds that aren't about levels.
    fn bounds(&mut self) -> Result<(), String> {
        let mut kept = String::new();
        self.skip(1);
        loop {
            let word = self.peek(0);
            if word == "logic" {
                self.skip(2);
                self.skip_if(",");
            } else if self.peek(1) == ">" && self.peek(2) == "=" {
                self.skip(4);
                self.skip_if(",");
            } else if matches!(word, "{" | ";" | "") || CLAUSES.contains(&word) {
                break;
            } else {
                let mut depth = 0i32;
                loop {
                    let token = self.tokens[self.at];
                    match token.text {
                        "<" | "(" | "[" => depth += 1,
                        ">" if !kept.ends_with('-') => depth -= 1,
                        ")" | "]" => depth -= 1,
                        "{" | ";" if depth == 0 => break,
                        _ if depth == 0 && CLAUSES.contains(&token.text) => break,
                        _ => {}
                    }
                    kept.push_str(token.text);
                    self.at += 1;
                    if token.text == "," && depth == 0 {
                        break;
                    }
                }
            }
        }
        if !kept.trim().is_empty() {
            self.out.push_str("where ");
            self.out.push_str(&kept);
        }
        Ok(())
    }

    fn attribute(&mut self) -> Result<(), String> {
        let is_inner = self.peek(1) == "!";
        let name = self.peek(if is_inner { 3 } else { 2 });
        if is_inner || MARKS.contains(&name) {
            self.skip(if is_inner { 2 } else { 1 });
            return self.skip_group();
        }
        if name != "derive" {
            self.emit();
            return Ok(());
        }
        let start = self.at;
        self.skip(1);
        self.skip_group()?;
        let kept: Vec<&str> = self.tokens[start..self.at]
            .iter()
            .filter(|it| it.kind == Kind::Word && !matches!(it.text, "derive" | "Drop"))
            .map(|it| it.text)
            .collect();
        if !kept.is_empty() {
            self.out.push_str(&format!("#[derive({})]", kept.join(", ")));
        }
        Ok(())
    }
}

pub enum Piece<'a> {
    Code(&'a str),
    Module { head: &'a str, name: &'a str },
}

/// Splits code at each `mod name;`.
pub fn modules(code: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut from = 0;
    while let Some(found) = code[from..].find("mod ") {
        let at = from + found;
        from = at + 4;
        let before = code[..at].trim_end_matches([' ']);
        let starts_line = before.is_empty() || before.ends_with(['\n', ')', ';']) || before.ends_with("pub");
        let Some(end) = code[from..].find(';').map(|it| from + it) else { break };
        let name = &code[from..end];
        if !starts_line || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let line = code[..at].rfind('\n').map_or(0, |it| it + 1);
        pieces.push(Piece::Code(&code[start..line]));
        pieces.push(Piece::Module { head: &code[line..at], name });
        start = end + 1;
        from = start;
    }
    pieces.push(Piece::Code(&code[start..]));
    pieces
}
