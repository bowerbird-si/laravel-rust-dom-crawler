//! CSS selector tokenizer.
//!
//! Provenance: ported from `symfony/css-selector` v8.2.1 (MIT) and Python `cssselect` v0.7.1
//! (BSD-3-Clause).

use crate::error::{Error, Result};

/// Token kind produced by the CSS selector tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    FileEnd,
    Delimiter,
    Whitespace,
    Identifier,
    Hash,
    String,
    Number,
}

/// A single CSS selector token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub value: String,
    pub position: usize,
}

impl Token {
    pub fn is_file_end(&self) -> bool {
        self.kind == TokenKind::FileEnd
    }

    pub fn is_whitespace(&self) -> bool {
        self.kind == TokenKind::Whitespace
    }

    pub fn is_identifier(&self) -> bool {
        self.kind == TokenKind::Identifier
    }

    pub fn is_hash(&self) -> bool {
        self.kind == TokenKind::Hash
    }

    pub fn is_string(&self) -> bool {
        self.kind == TokenKind::String
    }

    pub fn is_number(&self) -> bool {
        self.kind == TokenKind::Number
    }

    pub fn is_delimiter(&self, values: &[&str]) -> bool {
        self.kind == TokenKind::Delimiter && values.iter().any(|v| *v == self.value)
    }

    /// The token as PHP's `Token::__toString()` prints it in an error message. PHP prints the value only
    /// when it is truthy, so an empty value and `"0"` print without it.
    pub fn format_for_error(&self) -> String {
        let kind_name = match self.kind {
            TokenKind::FileEnd => "eof",
            TokenKind::Delimiter => "delimiter",
            TokenKind::Whitespace => "whitespace",
            TokenKind::Identifier => "identifier",
            TokenKind::Hash => "hash",
            TokenKind::String => "string",
            TokenKind::Number => "number",
        };
        if self.kind == TokenKind::FileEnd || self.value.is_empty() || self.value == "0" {
            format!("<{kind_name} at {}>", self.position)
        } else {
            format!("<{kind_name} \"{}\" at {}>", self.value, self.position)
        }
    }
}

/// Tokenizes a CSS selector string into a `Vec<Token>` terminated by `TokenKind::FileEnd`.
pub(crate) fn tokenize(source: &str) -> Result<Vec<Token>> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut tokens = Vec::new();

    while pos < len {
        // 1. WhitespaceHandler: [ \t\r\n\f]+
        if is_css_ws(bytes[pos]) {
            let start = pos;
            while pos < len && is_css_ws(bytes[pos]) {
                pos += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Whitespace,
                value: source[start..pos].to_owned(),
                position: start,
            });
            continue;
        }

        // 2. IdentifierHandler: -?(?:nmStart)(?:nmChar)*
        if let Some((end, unescaped)) = scan_identifier(source, pos) {
            tokens.push(Token {
                kind: TokenKind::Identifier,
                value: unescaped,
                position: pos,
            });
            pos = end;
            continue;
        }

        // 3. HashHandler: #((?:nmChar)+)
        if bytes[pos] == b'#'
            && let Some((end, unescaped)) = scan_hash(source, pos)
        {
            tokens.push(Token {
                kind: TokenKind::Hash,
                value: unescaped,
                position: pos,
            });
            pos = end;
            continue;
        }

        // 4. StringHandler: '...' or "..."
        if bytes[pos] == b'\'' || bytes[pos] == b'"' {
            let (end, unescaped) = scan_string(source, pos)?;
            tokens.push(Token {
                kind: TokenKind::String,
                value: unescaped,
                position: pos + 1,
            });
            pos = end;
            continue;
        }

        // 5. NumberHandler: [+-]?(?:[0-9]*\.[0-9]+|[0-9]+)
        if let Some(end) = scan_number(bytes, pos) {
            tokens.push(Token {
                kind: TokenKind::Number,
                value: source[pos..end].to_owned(),
                position: pos,
            });
            pos = end;
            continue;
        }

        // 6. CommentHandler: /* ... */
        if pos + 1 < len && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
            if let Some(rel) = source[pos + 2..].find("*/") {
                pos = pos + 2 + rel + 2;
            } else {
                pos = len;
            }
            continue;
        }

        // 7. Delimiter: single byte/char
        let ch = source[pos..]
            .chars()
            .next()
            .ok_or_else(|| Error::CssSyntax("Unexpected end of selector.".to_owned()))?;
        let next = pos + ch.len_utf8();
        tokens.push(Token {
            kind: TokenKind::Delimiter,
            value: ch.to_string(),
            position: pos,
        });
        pos = next;
    }

    tokens.push(Token {
        kind: TokenKind::FileEnd,
        value: String::new(),
        position: len,
    });

    Ok(tokens)
}

fn is_css_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C)
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

/// Scans a CSS escape sequence starting at `pos` (where `bytes[pos] == b'\\'`).
/// If `allow_newline` is true, also consumes `\\(\r\n|\n|\r|\f)` and appends nothing.
/// Returns `Some(new_pos)` if matched, appending the unescaped text to `out`.
fn scan_escape(source: &str, pos: usize, allow_newline: bool, out: &mut String) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    if pos >= len || bytes[pos] != b'\\' || pos + 1 >= len {
        return None;
    }

    let next = bytes[pos + 1];

    // Newline escape in strings: \\(?:\n|\r\n|\r|\f)
    if matches!(next, b'\n' | b'\r' | 0x0C) {
        if allow_newline {
            if next == b'\r' && pos + 2 < len && bytes[pos + 2] == b'\n' {
                return Some(pos + 3);
            }
            return Some(pos + 2);
        }
        return None;
    }

    // Unicode escape: \\([0-9a-fA-F]{1,6})(?:\r\n|[ \n\r\t\f])?
    if is_hex(next) {
        let mut end = pos + 1;
        let max_end = (pos + 1 + 6).min(len);
        while end < max_end && is_hex(bytes[end]) {
            end += 1;
        }
        let hex_str = &source[pos + 1..end];
        let code = u32::from_str_radix(hex_str, 16).unwrap_or(0);
        let ch = if code == 0 || code > 0x10_FFFF || (0xD800..=0xDFFF).contains(&code) {
            '\u{FFFD}'
        } else {
            char::from_u32(code).unwrap_or('\u{FFFD}')
        };
        out.push(ch);

        // Optional trailing whitespace
        if end < len {
            if bytes[end] == b'\r' && end + 1 < len && bytes[end + 1] == b'\n' {
                end += 2;
            } else if is_css_ws(bytes[end]) {
                end += 1;
            }
        }
        return Some(end);
    }

    // Simple escape: \\[^\n\r\f0-9a-fA-F]
    let ch = source[pos + 1..].chars().next()?;
    out.push(ch);
    Some(pos + 1 + ch.len_utf8())
}

fn scan_nm_start(source: &str, pos: usize, out: &mut String) -> Option<usize> {
    let bytes = source.as_bytes();
    if pos >= bytes.len() {
        return None;
    }
    let b = bytes[pos];
    if b == b'_' || b.is_ascii_alphabetic() {
        out.push(char::from(b));
        return Some(pos + 1);
    }
    if b >= 0x80 {
        let ch = source[pos..].chars().next()?;
        out.push(ch);
        return Some(pos + ch.len_utf8());
    }
    if b == b'\\' {
        return scan_escape(source, pos, false, out);
    }
    None
}

fn scan_nm_char(source: &str, pos: usize, out: &mut String) -> Option<usize> {
    let bytes = source.as_bytes();
    if pos >= bytes.len() {
        return None;
    }
    let b = bytes[pos];
    if b == b'_' || b == b'-' || b.is_ascii_alphanumeric() {
        out.push(char::from(b));
        return Some(pos + 1);
    }
    if b >= 0x80 {
        let ch = source[pos..].chars().next()?;
        out.push(ch);
        return Some(pos + ch.len_utf8());
    }
    if b == b'\\' {
        return scan_escape(source, pos, false, out);
    }
    None
}

fn scan_identifier(source: &str, start: usize) -> Option<(usize, String)> {
    let bytes = source.as_bytes();
    let mut pos = start;
    let mut out = String::new();
    if pos < bytes.len() && bytes[pos] == b'-' {
        out.push('-');
        pos += 1;
    }
    pos = scan_nm_start(source, pos, &mut out)?;
    while let Some(next) = scan_nm_char(source, pos, &mut out) {
        pos = next;
    }
    Some((pos, out))
}

fn scan_hash(source: &str, start: usize) -> Option<(usize, String)> {
    let mut pos = start + 1;
    let mut out = String::new();
    pos = scan_nm_char(source, pos, &mut out)?;
    while let Some(next) = scan_nm_char(source, pos, &mut out) {
        pos = next;
    }
    Some((pos, out))
}

fn scan_string(source: &str, start: usize) -> Result<(usize, String)> {
    let bytes = source.as_bytes();
    let quote = bytes[start];
    let len = bytes.len();
    let mut pos = start + 1;
    let mut out = String::new();

    while pos < len {
        let b = bytes[pos];
        if b == quote {
            return Ok((pos + 1, out));
        }
        if matches!(b, b'\n' | b'\r' | 0x0C) {
            return Err(Error::CssSyntax(format!("Unclosed/invalid string at {start}.")));
        }
        if b == b'\\' {
            if let Some(next) = scan_escape(source, pos, true, &mut out) {
                pos = next;
                continue;
            }
            return Err(Error::CssSyntax(format!("Unclosed/invalid string at {start}.")));
        }
        let ch = source[pos..]
            .chars()
            .next()
            .ok_or_else(|| Error::CssSyntax(format!("Unclosed/invalid string at {start}.")))?;
        out.push(ch);
        pos += ch.len_utf8();
    }

    Err(Error::CssSyntax(format!("Unclosed/invalid string at {start}.")))
}

fn scan_number(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    let mut pos = start;
    if pos < len && (bytes[pos] == b'+' || bytes[pos] == b'-') {
        pos += 1;
    }
    let digits_before = count_digits(bytes, pos);
    pos += digits_before;
    if pos < len && bytes[pos] == b'.' {
        let digits_after = count_digits(bytes, pos + 1);
        if digits_after > 0 {
            return Some(pos + 1 + digits_after);
        }
    }
    if digits_before > 0 {
        return Some(pos);
    }
    None
}

fn count_digits(bytes: &[u8], mut pos: usize) -> usize {
    let start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    pos - start
}
