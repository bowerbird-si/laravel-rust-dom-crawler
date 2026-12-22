//! Bounded XPath 1.0 lexer, parser, and `Crawler::relativize()` helper.

use crate::dom::names;
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::xpath::ast::{Axis, BinaryOp, Expr, NodeTest, Step};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    DotDot,
    At,
    Comma,
    DoubleColon,
    Slash,
    DoubleSlash,
    Pipe,
    Plus,
    Minus,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Star,
    And,
    Or,
    Div,
    Mod,
    Number(f64),
    Literal(String),
    Name { prefix: Option<String>, local: String },
    PrefixWildcard(String),
    Eof,
}

fn lex(input: &str) -> Result<Vec<Tok>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens: Vec<Tok> = Vec::new();

    while i < len {
        // XML's blanks only: libxml2 stops with "Invalid expression" on any other control
        // character outside a literal.
        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
            continue;
        }

        // Previous token determines whether `*`, `and`, `or`, `div`, `mod` are operators. A `*` that
        // follows a value is the multiplication operator, so a name after it, `div` included, is
        // a node test.
        let is_value = |n: usize| {
            matches!(
                tokens.get(n),
                Some(
                    Tok::RParen
                        | Tok::RBracket
                        | Tok::Dot
                        | Tok::DotDot
                        | Tok::Number(_)
                        | Tok::Literal(_)
                        | Tok::Name { .. }
                        | Tok::PrefixWildcard(_)
                        | Tok::Star
                )
            )
        };
        let prev_is_value = match tokens.len().checked_sub(1) {
            Some(n) => is_value(n) && !(matches!(tokens[n], Tok::Star) && n >= 1 && is_value(n - 1)),
            None => false,
        };

        match b {
            b'(' => {
                tokens.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Tok::RParen);
                i += 1;
            }
            b'[' => {
                tokens.push(Tok::LBracket);
                i += 1;
            }
            b']' => {
                tokens.push(Tok::RBracket);
                i += 1;
            }
            b'@' => {
                tokens.push(Tok::At);
                i += 1;
            }
            b',' => {
                tokens.push(Tok::Comma);
                i += 1;
            }
            b'|' => {
                tokens.push(Tok::Pipe);
                i += 1;
            }
            b'+' => {
                tokens.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Tok::Minus);
                i += 1;
            }
            b'=' => {
                tokens.push(Tok::Eq);
                i += 1;
            }
            b'!' if i + 1 < len && bytes[i + 1] == b'=' => {
                tokens.push(Tok::Ne);
                i += 2;
            }
            b'<' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    tokens.push(Tok::Le);
                    i += 2;
                } else {
                    tokens.push(Tok::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    tokens.push(Tok::Ge);
                    i += 2;
                } else {
                    tokens.push(Tok::Gt);
                    i += 1;
                }
            }
            b'/' => {
                if i + 1 < len && bytes[i + 1] == b'/' {
                    tokens.push(Tok::DoubleSlash);
                    i += 2;
                } else {
                    tokens.push(Tok::Slash);
                    i += 1;
                }
            }
            b':' if i + 1 < len && bytes[i + 1] == b':' => {
                tokens.push(Tok::DoubleColon);
                i += 2;
            }
            b'*' => {
                tokens.push(Tok::Star);
                i += 1;
            }
            b'.' => {
                if i + 1 < len && bytes[i + 1] == b'.' {
                    tokens.push(Tok::DotDot);
                    i += 2;
                } else if i + 1 < len && bytes[i + 1].is_ascii_digit() {
                    let (end, n) = lex_number(input, i);
                    tokens.push(Tok::Number(n));
                    i = end;
                } else {
                    tokens.push(Tok::Dot);
                    i += 1;
                }
            }
            b'\'' | b'"' => {
                let quote = b;
                i += 1;
                let start = i;
                while i < len && bytes[i] != quote {
                    // A control character that XML 1.0 does not allow as a character ends the
                    // literal where it stands: libxml2 stops with "Unfinished literal".
                    if bytes[i] < 0x20 && !matches!(bytes[i], b'\t' | b'\n' | b'\r') {
                        return Err(Error::XPathSyntax("Unclosed XPath string literal.".to_owned()));
                    }
                    i += 1;
                }
                if i >= len {
                    return Err(Error::XPathSyntax("Unclosed XPath string literal.".to_owned()));
                }
                tokens.push(Tok::Literal(input[start..i].to_owned()));
                i += 1;
            }
            b'0'..=b'9' => {
                let (end, n) = lex_number(input, i);
                tokens.push(Tok::Number(n));
                i = end;
            }
            _ if is_name_start(input, i) => {
                let start = i;
                i = scan_ncname(input, i);
                let first = &input[start..i];

                // Check for operator keywords when preceded by a value token. libxml2 reads one by
                // its first two or three characters wherever an operator can stand, so `or(` and
                // `divx` after a value are `or` and `div`.
                if prev_is_value
                    && let Some(operator) = ["and", "or", "div", "mod"]
                        .into_iter()
                        .find(|operator| first.starts_with(operator))
                {
                    tokens.push(match operator {
                        "and" => Tok::And,
                        "or" => Tok::Or,
                        "div" => Tok::Div,
                        _ => Tok::Mod,
                    });
                    i = start + operator.len();
                    continue;
                }

                // Check for `prefix:*` or `prefix:local` (not `::`)
                if i < len && bytes[i] == b':' && (i + 1 >= len || bytes[i + 1] != b':') {
                    i += 1;
                    if i < len && bytes[i] == b'*' {
                        i += 1;
                        tokens.push(Tok::PrefixWildcard(first.to_owned()));
                    } else if i < len && is_name_start(input, i) {
                        let local_start = i;
                        i = scan_ncname(input, i);
                        tokens.push(Tok::Name {
                            prefix: Some(first.to_owned()),
                            local: input[local_start..i].to_owned(),
                        });
                    } else {
                        return Err(Error::XPathSyntax(format!(
                            "Invalid QName after '{first}:' in XPath expression."
                        )));
                    }
                } else {
                    tokens.push(Tok::Name {
                        prefix: None,
                        local: first.to_owned(),
                    });
                }
            }
            _ => {
                return Err(Error::XPathSyntax(format!(
                    "Unexpected character '{}' at offset {i} in XPath expression.",
                    input[i..].chars().next().unwrap_or('?')
                )));
            }
        }
    }

    tokens.push(Tok::Eof);
    Ok(tokens)
}

/// Reads a number literal from `start` as libxml2's `xmlXPathCompNumber()` does: digits, an
/// optional fraction, and an optional exponent whose digits may be missing (`1e` is `1`).
fn lex_number(input: &str, start: usize) -> (usize, f64) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start;
    while i < len && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < len && bytes[i] == b'.' {
        i += 1;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < len && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < len && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    (i, crate::xpath::eval::parse_xpath_number(&input[start..i]))
}

fn is_name_start(s: &str, pos: usize) -> bool {
    s[pos..].chars().next().is_some_and(names::is_ncname_start)
}

fn scan_ncname(s: &str, mut pos: usize) -> usize {
    for ch in s[pos..].chars() {
        if names::is_ncname_char(ch) {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

/// Parses an XPath 1.0 expression into an AST while enforcing `limits`.
pub(crate) fn parse_xpath(input: &str, limits: &Limits) -> Result<Expr> {
    if input.len() > limits.max_xpath_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_xpath_bytes",
            max: limits.max_xpath_bytes,
        });
    }

    let tokens = lex(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        max_depth: limits.max_xpath_depth,
    };
    let expr = parser.parse_expr()?;
    if *parser.peek() != Tok::Eof {
        return Err(Error::XPathSyntax(format!(
            "Unexpected trailing token {:?} in XPath expression.",
            parser.peek()
        )));
    }
    Ok(expr)
}

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
    depth: usize,
    max_depth: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        self.tokens.get(self.pos).unwrap_or(&Tok::Eof)
    }

    fn peek_at(&self, offset: usize) -> &Tok {
        self.tokens.get(self.pos + offset).unwrap_or(&Tok::Eof)
    }

    fn next(&mut self) -> Tok {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Error::LimitExceeded {
                limit: "max_xpath_depth",
                max: self.max_depth,
            });
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.enter()?;
        let res = self.parse_or();
        self.leave();
        res
    }

    /// An operator chain nests one level per operator (`a or b or c` is `(a or b) or c`), so each
    /// one counts towards the depth; the evaluator and `Drop` walk that nesting.
    fn parse_or(&mut self) -> Result<Expr> {
        let mut left = self.parse_and()?;
        let mut levels = 0usize;
        while *self.peek() == Tok::Or {
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinaryOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut left = self.parse_equality()?;
        let mut levels = 0usize;
        while *self.peek() == Tok::And {
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_equality()?;
            left = Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut left = self.parse_relational()?;
        let mut levels = 0usize;
        loop {
            let op = match self.peek() {
                Tok::Eq => BinaryOp::Eq,
                Tok::Ne => BinaryOp::Ne,
                _ => break,
            };
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr> {
        let mut left = self.parse_additive()?;
        let mut levels = 0usize;
        loop {
            let op = match self.peek() {
                Tok::Lt => BinaryOp::Lt,
                Tok::Le => BinaryOp::Le,
                Tok::Gt => BinaryOp::Gt,
                Tok::Ge => BinaryOp::Ge,
                _ => break,
            };
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr> {
        let mut left = self.parse_multiplicative()?;
        let mut levels = 0usize;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinaryOp::Add,
                Tok::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr> {
        let mut left = self.parse_unary()?;
        let mut levels = 0usize;
        loop {
            let op = match self.peek() {
                Tok::Star => BinaryOp::Mul,
                Tok::Div => BinaryOp::Div,
                Tok::Mod => BinaryOp::Mod,
                _ => break,
            };
            self.next();
            self.enter()?;
            levels += 1;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        self.depth = self.depth.saturating_sub(levels);
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if *self.peek() == Tok::Minus {
            self.next();
            self.enter()?;
            let inner = self.parse_unary();
            self.leave();
            return Ok(Expr::Neg(Box::new(inner?)));
        }
        self.parse_union()
    }

    fn parse_union(&mut self) -> Result<Expr> {
        let first = self.parse_path_expr()?;
        if *self.peek() != Tok::Pipe {
            return Ok(first);
        }
        let mut branches = vec![first];
        while *self.peek() == Tok::Pipe {
            self.next();
            branches.push(self.parse_path_expr()?);
        }
        Ok(Expr::Union(branches))
    }

    fn parse_path_expr(&mut self) -> Result<Expr> {
        // Distinguish primary/filter expressions from location paths
        let is_primary = match self.peek() {
            Tok::LParen | Tok::Literal(_) | Tok::Number(_) => true,
            Tok::Name { prefix: None, local }
                if *self.peek_at(1) == Tok::LParen
                    && !matches!(
                        local.as_str(),
                        "node" | "text" | "comment" | "processing-instruction"
                    ) =>
            {
                true
            }
            _ => false,
        };

        if is_primary {
            let primary = self.parse_primary()?;
            let predicates = self.parse_predicates()?;
            let mut tail_steps = Vec::new();
            if *self.peek() == Tok::Slash || *self.peek() == Tok::DoubleSlash {
                if *self.peek() == Tok::DoubleSlash {
                    self.next();
                    tail_steps.push(Step {
                        axis: Axis::DescendantOrSelf,
                        node_test: NodeTest::Node,
                        predicates: Vec::new(),
                    });
                } else {
                    self.next();
                }
                self.parse_relative_steps(&mut tail_steps)?;
            }
            if predicates.is_empty() && tail_steps.is_empty() {
                return Ok(primary);
            }
            return Ok(Expr::Filter {
                primary: Box::new(primary),
                predicates,
                tail_steps,
            });
        }

        self.parse_location_path()
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match self.next() {
            Tok::LParen => {
                let inner = self.parse_expr()?;
                if self.next() != Tok::RParen {
                    return Err(Error::XPathSyntax("Expected ')' in XPath expression.".to_owned()));
                }
                Ok(inner)
            }
            Tok::Literal(s) => Ok(Expr::Literal(s)),
            Tok::Number(n) => Ok(Expr::Number(n)),
            Tok::Name { prefix: None, local } => {
                if self.next() != Tok::LParen {
                    return Err(Error::XPathSyntax(format!(
                        "Expected '(' after function {local}."
                    )));
                }
                let mut args = Vec::new();
                if *self.peek() != Tok::RParen {
                    loop {
                        args.push(self.parse_expr()?);
                        if *self.peek() == Tok::Comma {
                            self.next();
                        } else {
                            break;
                        }
                    }
                }
                if self.next() != Tok::RParen {
                    return Err(Error::XPathSyntax(format!(
                        "Expected ')' after arguments to {local}()."
                    )));
                }
                Ok(Expr::FunctionCall { name: local, args })
            }
            other => Err(Error::XPathSyntax(format!(
                "Unexpected token {other:?} in XPath primary expression."
            ))),
        }
    }

    fn parse_location_path(&mut self) -> Result<Expr> {
        let mut steps = Vec::new();
        let absolute = match self.peek() {
            Tok::Slash => {
                self.next();
                if self.can_start_step() {
                    self.parse_relative_steps(&mut steps)?;
                }
                true
            }
            Tok::DoubleSlash => {
                self.next();
                steps.push(Step {
                    axis: Axis::DescendantOrSelf,
                    node_test: NodeTest::Node,
                    predicates: Vec::new(),
                });
                self.parse_relative_steps(&mut steps)?;
                true
            }
            _ => {
                self.parse_relative_steps(&mut steps)?;
                false
            }
        };
        Ok(Expr::Path { absolute, steps })
    }

    fn can_start_step(&self) -> bool {
        matches!(
            self.peek(),
            Tok::Dot | Tok::DotDot | Tok::At | Tok::Star | Tok::Name { .. } | Tok::PrefixWildcard(_)
        )
    }

    fn parse_relative_steps(&mut self, steps: &mut Vec<Step>) -> Result<()> {
        steps.push(self.parse_step()?);
        loop {
            match self.peek() {
                Tok::Slash => {
                    self.next();
                    steps.push(self.parse_step()?);
                }
                Tok::DoubleSlash => {
                    self.next();
                    steps.push(Step {
                        axis: Axis::DescendantOrSelf,
                        node_test: NodeTest::Node,
                        predicates: Vec::new(),
                    });
                    steps.push(self.parse_step()?);
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn parse_step(&mut self) -> Result<Step> {
        if *self.peek() == Tok::Dot {
            self.next();
            let predicates = self.parse_predicates()?;
            return Ok(Step {
                axis: Axis::Current,
                node_test: NodeTest::Node,
                predicates,
            });
        }
        if *self.peek() == Tok::DotDot {
            self.next();
            let predicates = self.parse_predicates()?;
            return Ok(Step {
                axis: Axis::Parent,
                node_test: NodeTest::Node,
                predicates,
            });
        }

        let axis = if *self.peek() == Tok::At {
            self.next();
            Axis::Attribute
        } else if let Tok::Name { prefix: None, local } = self.peek().clone()
            && *self.peek_at(1) == Tok::DoubleColon
        {
            self.next();
            self.next();
            Axis::parse(&local).ok_or_else(|| Error::XPathSyntax(format!("Unknown XPath axis '{local}'.")))?
        } else {
            Axis::Child
        };

        let node_test = self.parse_node_test()?;
        let predicates = self.parse_predicates()?;
        Ok(Step {
            axis,
            node_test,
            predicates,
        })
    }

    fn parse_node_test(&mut self) -> Result<NodeTest> {
        match self.next() {
            Tok::Star => Ok(NodeTest::Any),
            Tok::PrefixWildcard(prefix) => Ok(NodeTest::PrefixWildcard(prefix)),
            Tok::Name { prefix, local } => {
                if prefix.is_none() && *self.peek() == Tok::LParen {
                    self.next(); // consume '('
                    match local.as_str() {
                        "node" => {
                            if self.next() != Tok::RParen {
                                return Err(Error::XPathSyntax("Expected ')' in node().".to_owned()));
                            }
                            Ok(NodeTest::Node)
                        }
                        "text" => {
                            if self.next() != Tok::RParen {
                                return Err(Error::XPathSyntax("Expected ')' in text().".to_owned()));
                            }
                            Ok(NodeTest::Text)
                        }
                        "comment" => {
                            if self.next() != Tok::RParen {
                                return Err(Error::XPathSyntax("Expected ')' in comment().".to_owned()));
                            }
                            Ok(NodeTest::Comment)
                        }
                        "processing-instruction" => {
                            let target = if let Tok::Literal(s) = self.peek().clone() {
                                self.next();
                                Some(s)
                            } else {
                                None
                            };
                            if self.next() != Tok::RParen {
                                return Err(Error::XPathSyntax(
                                    "Expected ')' in processing-instruction().".to_owned(),
                                ));
                            }
                            Ok(NodeTest::ProcessingInstruction(target))
                        }
                        other => Err(Error::XPathSyntax(format!(
                            "Unknown XPath node type test '{other}()'."
                        ))),
                    }
                } else {
                    Ok(NodeTest::Name { prefix, local })
                }
            }
            other => Err(Error::XPathSyntax(format!(
                "Expected XPath node test, got {other:?}."
            ))),
        }
    }

    fn parse_predicates(&mut self) -> Result<Vec<Expr>> {
        let mut predicates = Vec::new();
        while *self.peek() == Tok::LBracket {
            self.next();
            predicates.push(self.parse_expr()?);
            if self.next() != Tok::RBracket {
                return Err(Error::XPathSyntax(
                    "Expected ']' after XPath predicate.".to_owned(),
                ));
            }
        }
        Ok(predicates)
    }
}

/// Makes an XPath expression relative to the current crawler context ("fake parent"), matching
/// `Symfony\Component\DomCrawler\Crawler::relativize()`.
pub(crate) fn relativize_xpath(xpath: &str) -> String {
    const NON_MATCHING: &str = "a[name() = \"b\"]";
    const FORBIDDEN_AXES: &[&str] = &[
        "ancestor::",
        "ancestor-or-self::",
        "attribute::",
        "following::",
        "following-sibling::",
        "namespace::",
        "parent::",
        "preceding::",
        "preceding-sibling::",
    ];

    let bytes = xpath.as_bytes();
    let len = bytes.len();
    let mut expressions: Vec<String> = Vec::new();
    let mut opened_brackets = 0isize;
    let mut start_position = skip_php_ws(bytes, 0);
    let mut i = start_position;

    while i <= len {
        // Scan until quote, bracket, or pipe
        while i < len && !matches!(bytes[i], b'"' | b'\'' | b'[' | b']' | b'|') {
            i += 1;
        }

        if i < len {
            match bytes[i] {
                b'"' | b'\'' => {
                    let quote = bytes[i];
                    if let Some(rel) = xpath[i + 1..].find(char::from(quote)) {
                        i = i + 1 + rel + 1;
                        continue;
                    }
                    return xpath.to_owned(); // Invalid XPath
                }
                b'[' => {
                    opened_brackets += 1;
                    i += 1;
                    continue;
                }
                b']' => {
                    opened_brackets -= 1;
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }

        if opened_brackets != 0 {
            if i == len {
                break;
            }
            i += 1;
            continue;
        }

        let parenthesis = if start_position < len && bytes[start_position] == b'(' {
            let mut j = start_position + 1;
            while j < len && matches!(bytes[j], b'(' | b' ' | b'\t' | b'\n' | b'\r' | 0 | 0x0B) {
                j += 1;
            }
            let p = &xpath[start_position..j];
            start_position = j;
            p
        } else {
            ""
        };

        let mut expr = xpath[start_position..i]
            .trim_end_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
            .to_owned();

        if let Some(rest) = expr.strip_prefix("self::*/") {
            expr = format!("./{rest}");
        }

        let rewritten = if expr.is_empty() {
            NON_MATCHING.to_owned()
        } else if let Some(rest) = expr.strip_prefix("//") {
            format!("descendant-or-self::{rest}")
        } else if let Some(rest) = expr.strip_prefix(".//") {
            format!("descendant-or-self::{rest}")
        } else if let Some(rest) = expr.strip_prefix("./") {
            format!("self::{rest}")
        } else if let Some(rest) = expr.strip_prefix("child::") {
            format!("self::{rest}")
        } else if expr.starts_with('/') || expr.starts_with('.') || expr.starts_with("self::") {
            NON_MATCHING.to_owned()
        } else if let Some(rest) = expr.strip_prefix("descendant::") {
            format!("descendant-or-self::{rest}")
        } else if FORBIDDEN_AXES.iter().any(|ax| expr.starts_with(ax)) {
            NON_MATCHING.to_owned()
        } else if !expr.starts_with("descendant-or-self::") {
            format!("self::{expr}")
        } else {
            expr
        };

        expressions.push(format!("{parenthesis}{rewritten}"));

        if i == len {
            return expressions.join(" | ");
        }

        // Skip pipe + following whitespace
        i = skip_php_ws(bytes, i + 1);
        start_position = i;
    }

    xpath.to_owned()
}

fn skip_php_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0 | 0x0B) {
        i += 1;
    }
    i
}

/// Extracts distinct namespace prefixes used in an XPath expression, matching
/// `Crawler::findNamespacePrefixes()`.
pub(crate) fn find_namespace_prefixes(xpath: &str) -> Vec<String> {
    let bytes = xpath.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut prefixes: Vec<String> = Vec::new();

    while i < len {
        // Skip quoted strings
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }

        if is_name_start(xpath, i) {
            let start = i;
            i = scan_ncname(xpath, i);
            if i < len && bytes[i] == b':' {
                let next = bytes.get(i + 1).copied();
                if !matches!(next, None | Some(b':' | b'"' | b'/')) {
                    let prefix = &xpath[start..i];
                    if !prefixes.iter().any(|p| p == prefix) {
                        prefixes.push(prefix.to_owned());
                    }
                }
            }
            continue;
        }

        let ch = xpath[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
    }

    prefixes
}
