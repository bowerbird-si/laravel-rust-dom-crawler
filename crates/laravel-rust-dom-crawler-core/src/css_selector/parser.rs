//! CSS3/4 selector AST and recursive-descent parser.
//!
//! Provenance: ported from `symfony/css-selector` v8.2.1 (MIT) and Python `cssselect` v0.7.1
//! (BSD-3-Clause).

use crate::css_selector::tokenizer::{Token, TokenKind, tokenize};
use crate::error::{Error, Result};
use crate::limits::Limits;

/// A top-level parsed selector (tree + optional pseudo-element).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectorNode {
    pub tree: Node,
    pub pseudo_element: Option<String>,
}

/// AST node representing a CSS selector component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Element {
        namespace: Option<String>,
        element: Option<String>,
    },
    Hash {
        selector: Box<Node>,
        id: String,
    },
    Class {
        selector: Box<Node>,
        class_name: String,
    },
    Attribute {
        selector: Box<Node>,
        namespace: Option<String>,
        attribute: String,
        operator: String,
        value: Option<String>,
    },
    Pseudo {
        selector: Box<Node>,
        identifier: String,
    },
    Function {
        selector: Box<Node>,
        name: String,
        arguments: Vec<Token>,
    },
    Negation {
        selector: Box<Node>,
        sub_selector: Box<Node>,
    },
    Matching {
        selector: Box<Node>,
        arguments: Vec<SelectorNode>,
    },
    SpecificityAdjustment {
        selector: Box<Node>,
        arguments: Vec<SelectorNode>,
    },
    Relation {
        selector: Box<Node>,
        arguments: Vec<(String, SelectorNode)>,
    },
    Combined {
        selector: Box<Node>,
        combinator: String,
        sub_selector: Box<Node>,
    },
}

impl Node {
    pub fn is_plain_scope(&self) -> bool {
        matches!(
            self,
            Node::Pseudo { selector, identifier }
            if identifier.eq_ignore_ascii_case("scope")
                && matches!(selector.as_ref(), Node::Element { namespace: None, element: None })
        )
    }
}

struct TokenStream {
    tokens: Vec<Token>,
    cursor: usize,
}

impl TokenStream {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, cursor: 0 }
    }

    fn used_len(&self) -> usize {
        self.cursor
    }

    fn used_at(&self, idx: usize) -> Option<&Token> {
        self.tokens.get(idx)
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.cursor.min(self.tokens.len().saturating_sub(1))]
    }

    fn next_token(&mut self) -> Result<Token> {
        if self.cursor >= self.tokens.len() {
            return Err(Error::CssSyntax("Unexpected end of selector.".to_owned()));
        }
        let tok = self.tokens[self.cursor].clone();
        self.cursor += 1;
        Ok(tok)
    }

    fn skip_whitespace(&mut self) {
        if self.peek().is_whitespace() {
            self.cursor += 1;
        }
    }

    fn next_identifier(&mut self) -> Result<String> {
        let tok = self.next_token()?;
        if !tok.is_identifier() {
            return Err(Error::CssSyntax(format!(
                "Expected identifier, but {} found.",
                tok.format_for_error()
            )));
        }
        Ok(tok.value)
    }

    fn next_identifier_or_star(&mut self) -> Result<Option<String>> {
        let tok = self.next_token()?;
        if tok.is_identifier() {
            return Ok(Some(tok.value));
        }
        if tok.is_delimiter(&["*"]) {
            return Ok(None);
        }
        Err(Error::CssSyntax(format!(
            "Expected identifier or \"*\", but {} found.",
            tok.format_for_error()
        )))
    }
}

/// Parses a CSS selector list using Symfony's shortcut parsers first, then the full parser.
pub(crate) fn parse_selectors(source: &str, limits: &Limits) -> Result<Vec<SelectorNode>> {
    if source.len() > limits.max_selector_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_selector_bytes",
            max: limits.max_selector_bytes,
        });
    }

    // Shortcut 1: EmptyStringParser
    if source.is_empty() {
        return Ok(vec![SelectorNode {
            tree: Node::Element {
                namespace: None,
                element: Some("*".to_owned()),
            },
            pseudo_element: None,
        }]);
    }

    // Shortcut 2: ElementParser, ClassParser, HashParser
    if let Some(selectors) = try_shortcuts(source) {
        return Ok(selectors);
    }

    let tokens = tokenize(source)?;
    let mut stream = TokenStream::new(tokens);
    let mut parser = Parser {
        limits,
        has_nesting_depth: 0,
        nesting_depth: 0,
        parts: 0,
    };
    parser.parse_selector_list(&mut stream, false)
}

fn try_shortcuts(source: &str) -> Option<Vec<SelectorNode>> {
    let trimmed = crate::uri::trim_php_whitespace(source);
    if trimmed.is_empty() {
        return None;
    }

    // Optional ASCII alpha namespace prefix: `([a-zA-Z]+)|`
    let (ns, rest) = if let Some(pipe_idx) = trimmed.find('|') {
        let prefix = &trimmed[..pipe_idx];
        if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
            (Some(prefix.to_owned()), &trimmed[pipe_idx + 1..])
        } else {
            return None;
        }
    } else {
        (None, trimmed)
    };

    // ElementParser: `^([\w-]+|\*)$`
    if rest == "*" || (!rest.is_empty() && is_word_or_hyphen(rest)) {
        return Some(vec![SelectorNode {
            tree: Node::Element {
                namespace: ns,
                element: Some(rest.to_owned()),
            },
            pseudo_element: None,
        }]);
    }

    // ClassParser: `^([\w-]+|\*)?\.([\w-]+)$`
    if let Some(dot_idx) = rest.find('.') {
        let el_part = &rest[..dot_idx];
        let cls_part = &rest[dot_idx + 1..];
        if !cls_part.is_empty()
            && is_word_or_hyphen(cls_part)
            && (el_part.is_empty() || el_part == "*" || is_word_or_hyphen(el_part))
        {
            return Some(vec![SelectorNode {
                tree: Node::Class {
                    selector: Box::new(Node::Element {
                        namespace: ns,
                        element: if el_part.is_empty() {
                            None
                        } else {
                            Some(el_part.to_owned())
                        },
                    }),
                    class_name: cls_part.to_owned(),
                },
                pseudo_element: None,
            }]);
        }
    }

    // HashParser: `^([\w-]+|\*)?#([\w-]+)$`
    if let Some(hash_idx) = rest.find('#') {
        let el_part = &rest[..hash_idx];
        let id_part = &rest[hash_idx + 1..];
        if !id_part.is_empty()
            && is_word_or_hyphen(id_part)
            && (el_part.is_empty() || el_part == "*" || is_word_or_hyphen(el_part))
        {
            return Some(vec![SelectorNode {
                tree: Node::Hash {
                    selector: Box::new(Node::Element {
                        namespace: ns,
                        element: if el_part.is_empty() {
                            None
                        } else {
                            Some(el_part.to_owned())
                        },
                    }),
                    id: id_part.to_owned(),
                },
                pseudo_element: None,
            }]);
        }
    }

    None
}

fn is_word_or_hyphen(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

struct Parser<'a> {
    limits: &'a Limits,
    has_nesting_depth: usize,
    nesting_depth: usize,
    parts: usize,
}

impl Parser<'_> {
    fn count_part(&mut self) -> Result<()> {
        self.parts += 1;
        if self.parts > self.limits.max_selector_parts {
            return Err(Error::CssSyntax(format!(
                "CSS selectors cannot have more than {} simple selectors and combinators.",
                self.limits.max_selector_parts
            )));
        }
        Ok(())
    }

    fn parse_selector_list(
        &mut self,
        stream: &mut TokenStream,
        is_argument: bool,
    ) -> Result<Vec<SelectorNode>> {
        stream.skip_whitespace();
        let mut selectors = Vec::new();

        loop {
            if is_argument && stream.peek().is_delimiter(&[")"]) {
                break;
            }

            if !is_argument {
                self.parts = 0;
            }

            selectors.push(self.parse_selector_node(stream, is_argument, false)?);

            if stream.peek().is_delimiter(&[","]) {
                let _ = stream.next_token()?;
                stream.skip_whitespace();
            } else {
                break;
            }
        }

        Ok(selectors)
    }

    fn parse_selector_node(
        &mut self,
        stream: &mut TokenStream,
        is_argument: bool,
        inside_relative: bool,
    ) -> Result<SelectorNode> {
        let (mut result, mut pseudo_element) =
            self.parse_simple_selector(stream, false, is_argument, inside_relative)?;

        loop {
            stream.skip_whitespace();
            let peek = stream.peek();

            if peek.is_file_end() || peek.is_delimiter(&[","]) || (is_argument && peek.is_delimiter(&[")"])) {
                break;
            }

            if let Some(pe) = &pseudo_element {
                return Err(Error::CssSyntax(format!(
                    "Pseudo-element \"{pe}\" not at the end of a selector."
                )));
            }

            let combinator = if peek.is_delimiter(&["+", ">", "~"]) {
                let c = stream.next_token()?.value;
                stream.skip_whitespace();
                c
            } else {
                " ".to_owned()
            };

            self.count_part()?;
            let (next_selector, next_pe) =
                self.parse_simple_selector(stream, false, is_argument, inside_relative)?;
            pseudo_element = next_pe;
            result = Node::Combined {
                selector: Box::new(result),
                combinator,
                sub_selector: Box::new(next_selector),
            };
        }

        Ok(SelectorNode {
            tree: result,
            pseudo_element,
        })
    }

    fn parse_relative_selector(&mut self, stream: &mut TokenStream) -> Result<Vec<(String, SelectorNode)>> {
        if self.has_nesting_depth >= self.limits.max_selector_nesting {
            return Err(Error::CssSyntax("Got nested :has().".to_owned()));
        }

        self.has_nesting_depth += 1;
        let res = (|| {
            let mut arguments = Vec::new();
            loop {
                stream.skip_whitespace();
                let combinator = if stream.peek().is_delimiter(&["+", ">", "~"]) {
                    let c = stream.next_token()?.value;
                    stream.skip_whitespace();
                    c
                } else {
                    " ".to_owned()
                };

                if stream.peek().is_string() || stream.peek().is_number() {
                    let tok = stream.next_token()?;
                    return Err(Error::CssSyntax(format!(
                        "Expected an argument, but {} found.",
                        tok.format_for_error()
                    )));
                }

                let selector = self.parse_selector_node(stream, true, true)?;
                if let Some(pe) = &selector.pseudo_element {
                    return Err(Error::CssSyntax(format!(
                        "Pseudo-element \"{pe}\" inside :has()."
                    )));
                }

                arguments.push((combinator, selector));

                if stream.peek().is_delimiter(&[","]) {
                    let _ = stream.next_token()?;
                    continue;
                }
                break;
            }

            let next = stream.next_token()?;
            if !next.is_delimiter(&[")"]) {
                return Err(Error::CssSyntax(format!(
                    "Expected \")\", but {} found.",
                    next.format_for_error()
                )));
            }

            Ok(arguments)
        })();
        self.has_nesting_depth -= 1;
        res
    }

    fn parse_simple_selector(
        &mut self,
        stream: &mut TokenStream,
        inside_negation: bool,
        is_argument: bool,
        inside_relative: bool,
    ) -> Result<(Node, Option<String>)> {
        stream.skip_whitespace();

        let selector_start = stream.used_len();
        let mut result = self.parse_element_node(stream)?;
        let mut pseudo_element: Option<String> = None;

        loop {
            let peek = stream.peek();
            if peek.is_whitespace()
                || peek.is_file_end()
                || peek.is_delimiter(&[",", "+", ">", "~"])
                || (is_argument && peek.is_delimiter(&[")"]))
            {
                break;
            }

            if let Some(pe) = &pseudo_element {
                return Err(Error::CssSyntax(format!(
                    "Pseudo-element \"{pe}\" not at the end of a selector."
                )));
            }

            self.count_part()?;

            if peek.is_hash() {
                let id = stream.next_token()?.value;
                result = Node::Hash {
                    selector: Box::new(result),
                    id,
                };
            } else if peek.is_delimiter(&["."]) {
                let _ = stream.next_token()?;
                let class_name = stream.next_identifier()?;
                result = Node::Class {
                    selector: Box::new(result),
                    class_name,
                };
            } else if peek.is_delimiter(&["["]) {
                let _ = stream.next_token()?;
                result = self.parse_attribute_node(result, stream)?;
            } else if peek.is_delimiter(&[":"]) {
                let _ = stream.next_token()?;

                if stream.peek().is_delimiter(&[":"]) {
                    let _ = stream.next_token()?;
                    pseudo_element = Some(stream.next_identifier()?);
                    continue;
                }

                let identifier = stream.next_identifier()?;
                let lower_id = identifier.to_ascii_lowercase();
                if matches!(
                    lower_id.as_str(),
                    "first-line" | "first-letter" | "before" | "after"
                ) {
                    pseudo_element = Some(identifier);
                    continue;
                }

                if !stream.peek().is_delimiter(&["("]) {
                    let node = Node::Pseudo {
                        selector: Box::new(result),
                        identifier,
                    };
                    if node.is_plain_scope() {
                        let used = stream.used_len();
                        let prev_seps: &[&str] = if inside_relative {
                            &[",", "(", ">", "+", "~"]
                        } else {
                            &[","]
                        };
                        let ok = used == 2
                            || (used == 3 && stream.used_at(0).is_some_and(Token::is_whitespace))
                            || (used >= 3
                                && stream
                                    .used_at(used - 3)
                                    .is_some_and(|t| t.is_delimiter(prev_seps)))
                            || (used >= 4
                                && stream.used_at(used - 3).is_some_and(Token::is_whitespace)
                                && stream
                                    .used_at(used - 4)
                                    .is_some_and(|t| t.is_delimiter(prev_seps)));
                        if !ok {
                            return Err(Error::CssSyntax(
                                "Got :scope not at the start of a selector.".to_owned(),
                            ));
                        }
                    }
                    result = node;
                    continue;
                }

                let _ = stream.next_token()?; // consume '('
                stream.skip_whitespace();

                if lower_id == "not" {
                    if inside_negation {
                        return Err(Error::CssSyntax("Got nested :not().".to_owned()));
                    }
                    let (argument, arg_pe) = self.parse_simple_selector(stream, true, true, false)?;
                    let next = stream.next_token()?;
                    if let Some(pe) = arg_pe {
                        return Err(Error::CssSyntax(format!(
                            "Pseudo-element \"{pe}\" inside :not()."
                        )));
                    }
                    if !next.is_delimiter(&[")"]) {
                        return Err(Error::CssSyntax(format!(
                            "Expected \")\", but {} found.",
                            next.format_for_error()
                        )));
                    }
                    result = Node::Negation {
                        selector: Box::new(result),
                        sub_selector: Box::new(argument),
                    };
                } else if lower_id == "is" {
                    let selectors = self.parse_nested_selector_list(stream, &identifier)?;
                    let next = stream.next_token()?;
                    if !next.is_delimiter(&[")"]) {
                        return Err(Error::CssSyntax(format!(
                            "Expected \")\", but {} found.",
                            next.format_for_error()
                        )));
                    }
                    result = Node::Matching {
                        selector: Box::new(result),
                        arguments: selectors,
                    };
                } else if lower_id == "where" {
                    let selectors = self.parse_nested_selector_list(stream, &identifier)?;
                    let next = stream.next_token()?;
                    if !next.is_delimiter(&[")"]) {
                        return Err(Error::CssSyntax(format!(
                            "Expected \")\", but {} found.",
                            next.format_for_error()
                        )));
                    }
                    result = Node::SpecificityAdjustment {
                        selector: Box::new(result),
                        arguments: selectors,
                    };
                } else if lower_id == "has" {
                    let rel_args = self.parse_relative_selector(stream)?;
                    result = Node::Relation {
                        selector: Box::new(result),
                        arguments: rel_args,
                    };
                } else {
                    let mut arguments = Vec::new();
                    let closing;
                    loop {
                        stream.skip_whitespace();
                        let next = stream.next_token()?;
                        if next.is_identifier()
                            || next.is_string()
                            || next.is_number()
                            || next.is_delimiter(&["+", "-"])
                        {
                            arguments.push(next);
                        } else if next.is_delimiter(&[")"]) {
                            closing = next;
                            break;
                        } else {
                            return Err(Error::CssSyntax(format!(
                                "Expected an argument, but {} found.",
                                next.format_for_error()
                            )));
                        }
                    }

                    if arguments.is_empty() {
                        return Err(Error::CssSyntax(format!(
                            "Expected at least one argument, but {} found.",
                            closing.format_for_error()
                        )));
                    }

                    result = Node::Function {
                        selector: Box::new(result),
                        name: identifier,
                        arguments,
                    };
                }
            } else {
                return Err(Error::CssSyntax(format!(
                    "Expected selector, but {} found.",
                    peek.format_for_error()
                )));
            }
        }

        if stream.used_len() == selector_start {
            return Err(Error::CssSyntax(format!(
                "Expected selector, but {} found.",
                stream.peek().format_for_error()
            )));
        }

        Ok((result, pseudo_element))
    }

    fn parse_nested_selector_list(
        &mut self,
        stream: &mut TokenStream,
        identifier: &str,
    ) -> Result<Vec<SelectorNode>> {
        if self.nesting_depth >= self.limits.max_selector_nesting {
            return Err(Error::CssSyntax(format!(
                "Got too deeply nested :{identifier}()."
            )));
        }
        self.nesting_depth += 1;
        let res = self.parse_selector_list(stream, true);
        self.nesting_depth -= 1;
        let selectors = res?;
        Ok(selectors
            .into_iter()
            .filter(|s| s.pseudo_element.is_none())
            .collect())
    }

    fn parse_element_node(&mut self, stream: &mut TokenStream) -> Result<Node> {
        let peek = stream.peek();
        let (namespace, element) = if peek.is_identifier() || peek.is_delimiter(&["*"]) {
            self.count_part()?;
            let first = if peek.is_identifier() {
                Some(stream.next_token()?.value)
            } else {
                let _ = stream.next_token()?;
                None
            };

            if stream.peek().is_delimiter(&["|"]) {
                let _ = stream.next_token()?;
                let el = stream.next_identifier_or_star()?;
                (first, el)
            } else {
                (None, first)
            }
        } else {
            (None, None)
        };

        Ok(Node::Element { namespace, element })
    }

    fn parse_attribute_node(&mut self, selector: Node, stream: &mut TokenStream) -> Result<Node> {
        stream.skip_whitespace();
        let mut attribute = stream.next_identifier_or_star()?;

        if attribute.is_none() && !stream.peek().is_delimiter(&["|"]) {
            return Err(Error::CssSyntax(format!(
                "Expected \"|\", but {} found.",
                stream.peek().format_for_error()
            )));
        }

        let (namespace, mut operator) = if stream.peek().is_delimiter(&["|"]) {
            let _ = stream.next_token()?;
            if stream.peek().is_delimiter(&["="]) {
                let _ = stream.next_token()?;
                (None, Some("|=".to_owned()))
            } else {
                let ns = attribute;
                attribute = Some(stream.next_identifier()?);
                (ns, None)
            }
        } else {
            (None, None)
        };

        let attr_name = attribute.unwrap_or_default();

        if operator.is_none() {
            stream.skip_whitespace();
            let next = stream.next_token()?;
            if next.is_delimiter(&["]"]) {
                return Ok(Node::Attribute {
                    selector: Box::new(selector),
                    namespace,
                    attribute: attr_name,
                    operator: "exists".to_owned(),
                    value: None,
                });
            } else if next.is_delimiter(&["="]) {
                operator = Some("=".to_owned());
            } else if next.is_delimiter(&["^", "$", "*", "~", "|", "!"]) && stream.peek().is_delimiter(&["="])
            {
                let _ = stream.next_token()?;
                operator = Some(format!("{}=", next.value));
            } else {
                return Err(Error::CssSyntax(format!(
                    "Expected operator, but {} found.",
                    next.format_for_error()
                )));
            }
        }

        stream.skip_whitespace();
        let mut value_tok = stream.next_token()?;
        if value_tok.is_number() {
            value_tok.kind = TokenKind::String;
        }
        if !(value_tok.is_identifier() || value_tok.is_string()) {
            return Err(Error::CssSyntax(format!(
                "Expected string or identifier, but {} found.",
                value_tok.format_for_error()
            )));
        }

        stream.skip_whitespace();
        let next = stream.next_token()?;
        if !next.is_delimiter(&["]"]) {
            return Err(Error::CssSyntax(format!(
                "Expected \"]\", but {} found.",
                next.format_for_error()
            )));
        }

        Ok(Node::Attribute {
            selector: Box::new(selector),
            namespace,
            attribute: attr_name,
            operator: operator.unwrap_or_else(|| "=".to_owned()),
            value: Some(value_tok.value),
        })
    }
}

/// Parses `:nth-child()` / `:nth-of-type()` `An+B` series arguments, matching `Parser::parseSeries`.
pub(crate) fn parse_series(tokens: &[Token]) -> Result<(i64, i64)> {
    for tok in tokens {
        if tok.is_string() {
            return Err(Error::CssSyntax(
                "String tokens are not allowed as function arguments here.".to_owned(),
            ));
        }
    }

    let mut joined = String::new();
    for tok in tokens {
        joined.push_str(&tok.value);
    }
    let joined = crate::uri::trim_php_whitespace(&joined).to_ascii_lowercase();

    let parse_int = |s: &str| -> Result<i64> {
        parse_php_numeric_int(s).ok_or_else(|| Error::CssSyntax("Invalid series argument.".to_owned()))
    };

    if joined == "odd" {
        return Ok((2, 1));
    }
    if joined == "even" {
        return Ok((2, 0));
    }
    if joined == "n" {
        return Ok((1, 0));
    }
    if !joined.contains('n') {
        return Ok((0, parse_int(&joined)?));
    }

    let mut split = joined.splitn(2, 'n');
    let first = split.next().unwrap_or("");
    let second = split.next().unwrap_or("");

    let a = if first.is_empty() {
        1
    } else if first == "-" || first == "+" {
        parse_int(&format!("{first}1"))?
    } else {
        parse_int(first)?
    };

    let b = if second.is_empty() { 0 } else { parse_int(second)? };

    Ok((a, b))
}

fn parse_php_numeric_int(s: &str) -> Option<i64> {
    let trimmed = crate::uri::trim_php_whitespace(s);
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<i64>().ok()
}
