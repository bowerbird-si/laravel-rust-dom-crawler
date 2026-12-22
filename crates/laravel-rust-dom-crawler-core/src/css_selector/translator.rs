//! CSS selector AST to XPath 1.0 translator.
//!
//! Provenance: ported from `symfony/css-selector` v8.2.1 (MIT) and Python `cssselect` v0.7.1
//! (BSD-3-Clause).

use crate::css_selector::parser::{Node, SelectorNode, parse_series};
use crate::css_selector::tokenizer::Token;
use crate::error::{Error, Result};

const DISABLING_FIELDSET: &str = "count(ancestor::fieldset[@disabled]) > count(ancestor-or-self::legend[not(preceding-sibling::legend)][parent::fieldset[@disabled]])";

/// Converts a string to an XPath 1.0 string literal (`'...'`, `"..."`, or `concat(...)`).
///
/// Mirrors `Symfony\Component\CssSelector\XPath\Translator::getXpathLiteral()` and
/// `Symfony\Component\DomCrawler\Crawler::xpathLiteral()`.
#[must_use]
pub fn xpath_literal(s: &str) -> String {
    if !s.contains('\'') {
        return format!("'{s}'");
    }
    if !s.contains('"') {
        return format!("\"{s}\"");
    }

    let mut remaining = s;
    let mut parts = Vec::new();
    while let Some(pos) = remaining.find('\'') {
        parts.push(format!("'{}'", &remaining[..pos]));
        parts.push("\"'\"".to_owned());
        remaining = &remaining[pos + 1..];
    }
    parts.push(format!("'{remaining}'"));

    format!("concat({})", parts.join(", "))
}

/// A PHP value that is an integer until an integer operation overflows it into a float.
#[derive(Clone, Copy)]
enum PhpNumber {
    Int(i64),
    Float(f64),
}

impl From<i64> for PhpNumber {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl PhpNumber {
    fn is_zero(self) -> bool {
        match self {
            Self::Int(n) => n == 0,
            Self::Float(f) => f == 0.0,
        }
    }
}

impl std::fmt::Display for PhpNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Float(x) => f.write_str(&crate::css_selector::parser::php_float_string(*x)),
        }
    }
}

/// PHP's `$n - 1` for an integer: below `PHP_INT_MIN` the integer becomes a float.
fn php_decrement_value(n: PhpNumber) -> PhpNumber {
    match n {
        PhpNumber::Int(i64::MIN) => PhpNumber::Float(-9_223_372_036_854_775_808.0),
        PhpNumber::Int(n) => PhpNumber::Int(n - 1),
        PhpNumber::Float(_) => PhpNumber::Float(-9_223_372_036_854_775_808.0),
    }
}

fn php_decrement(n: i64) -> PhpNumber {
    php_decrement_value(n.into())
}

/// `ExpressionErrorException` for a `:contains()` or `:lang()` argument of the wrong token type.
fn unexpected_function_argument(function: &str, arguments: &[Token]) -> Error {
    let joined: Vec<String> = arguments.iter().map(Token::format_for_error).collect();
    Error::CssExpression(format!(
        "Expected a single string or identifier for :{function}(), got {}",
        joined.join(", ")
    ))
}

#[derive(Debug, Clone)]
pub(crate) struct XPathExpr {
    path: String,
    element: String,
    condition: String,
    next_conditions: Vec<String>,
}

impl XPathExpr {
    fn new(path: &str, element: &str, condition: &str) -> Self {
        Self {
            path: path.to_owned(),
            element: element.to_owned(),
            condition: condition.to_owned(),
            next_conditions: Vec::new(),
        }
    }

    fn element(&self) -> &str {
        &self.element
    }

    fn add_condition(&mut self, condition: &str) -> &mut Self {
        self.add_condition_with_op(condition, "and")
    }

    fn add_condition_with_op(&mut self, condition: &str, operator: &str) -> &mut Self {
        if !self.next_conditions.is_empty() || !self.condition.is_empty() {
            self.next_conditions.push(format!(") {operator} ({condition})"));
        } else {
            self.condition = condition.to_owned();
        }
        self
    }

    fn condition(&self) -> String {
        let mut out = String::with_capacity(
            self.next_conditions.len()
                + self.condition.len()
                + self.next_conditions.iter().map(String::len).sum::<usize>(),
        );
        for _ in 0..self.next_conditions.len() {
            out.push('(');
        }
        out.push_str(&self.condition);
        for part in &self.next_conditions {
            out.push_str(part);
        }
        out
    }

    fn add_name_test(&mut self) -> &mut Self {
        if self.element != "*" {
            if self.path == "*/" {
                let cond = self.condition();
                self.condition = positions_to_siblings(&cond, &self.element);
                self.next_conditions.clear();
            }
            let test = if self.element.contains(':') {
                format!("self::{}", self.element)
            } else {
                format!("name() = {}", xpath_literal(&self.element))
            };
            self.add_condition(&test);
            self.element = "*".to_owned();
        }
        self
    }

    fn add_star_prefix(&mut self) -> &mut Self {
        if self.path != "*/" {
            self.path.push_str("*/");
        }
        self
    }

    fn join(&mut self, combiner: &str, expr: XPathExpr) -> &mut Self {
        let cond = self.condition();
        self.path.push_str(&self.element);
        if !cond.is_empty() {
            self.path.push('[');
            self.path.push_str(&cond);
            self.path.push(']');
        }
        self.path.push_str(combiner);
        if expr.path != "*/" {
            self.path.push_str(&expr.path);
        }
        self.element = expr.element;
        self.condition = expr.condition;
        self.next_conditions = expr.next_conditions;
        self
    }

    fn render(&self) -> String {
        let cond = self.condition();
        if cond.is_empty() {
            format!("{}{}", self.path, self.element)
        } else {
            format!("{}{}[{cond}]", self.path, self.element)
        }
    }
}

/// Replaces `position()` and `last()` outside nested predicates with sibling counts.
///
/// Mirrors `XPathExpr::positionsToSiblings()`.
fn positions_to_siblings(condition: &str, element: &str) -> String {
    let first = format!("not(preceding-sibling::{element}[1])");
    let last = format!("not(following-sibling::{element}[1])");
    let last_minus_pos = format!("count(following-sibling::{element})");
    let pos_expr = format!("(count(preceding-sibling::{element}) + 1)");
    let last_expr =
        format!("(count(preceding-sibling::{element}) + count(following-sibling::{element}) + 1)");
    let only = format!("{first} and {last}");

    let bytes = condition.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    // PHP's depth goes negative on an unmatched `]`, and nothing is replaced below zero.
    let mut depth = 0isize;
    let mut out = String::with_capacity(condition.len() * 2);

    while i < len {
        let b = bytes[i];
        // Quoted strings: copy verbatim
        if b == b'\'' || b == b'"' {
            let quote = b;
            let start = i;
            i += 1;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            out.push_str(&condition[start..i]);
            continue;
        }
        if b == b'[' {
            depth += 1;
            out.push('[');
            i += 1;
            continue;
        }
        if b == b']' {
            depth -= 1;
            out.push(']');
            i += 1;
            continue;
        }

        if depth == 0 {
            let rest = &condition[i..];

            if let Some(after) = rest.strip_prefix("position() = last() - 0")
                && !starts_with_digit_or_minus(after)
            {
                out.push_str(&last);
                i += "position() = last() - 0".len();
                continue;
            }
            if let Some(after) = rest.strip_prefix("position() = last()")
                && !starts_with_digit_or_minus(after)
            {
                out.push_str(&last);
                i += "position() = last()".len();
                continue;
            }
            if let Some(after) = rest.strip_prefix("position() = 1")
                && !starts_with_digit_or_minus(after)
            {
                out.push_str(&first);
                i += "position() = 1".len();
                continue;
            }
            if let Some(after) = rest.strip_prefix("last() = 1")
                && !after.starts_with(|c: char| c.is_ascii_digit())
            {
                out.push_str(&only);
                i += "last() = 1".len();
                continue;
            }
            if rest.starts_with("last() - position()") {
                out.push_str(&last_minus_pos);
                i += "last() - position()".len();
                continue;
            }
            if rest.starts_with("position()") {
                out.push_str(&pos_expr);
                i += "position()".len();
                continue;
            }
            if rest.starts_with("last()") {
                out.push_str(&last_expr);
                i += "last()".len();
                continue;
            }
        }

        let ch = condition[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn starts_with_digit_or_minus(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit() || c == '-') || s.starts_with(" -")
}

pub(crate) struct Translator {
    html: bool,
}

impl Translator {
    pub fn new(html: bool) -> Self {
        Self { html }
    }

    pub fn selectors_to_xpath(&self, selectors: &[SelectorNode], prefix: &str) -> Result<String> {
        let mut parts = Vec::with_capacity(selectors.len());
        for sel in selectors {
            if sel.pseudo_element.is_some() {
                return Err(Error::CssExpression(
                    "Pseudo-elements are not supported.".to_owned(),
                ));
            }
            let expr = self.node_to_xpath(&sel.tree)?;
            parts.push(format!("{prefix}{}", expr.render()));
        }
        Ok(parts.join(" | "))
    }

    fn node_to_xpath(&self, node: &Node) -> Result<XPathExpr> {
        match node {
            Node::Element { namespace, element } => {
                Ok(self.translate_element(namespace.as_deref(), element.as_deref()))
            }
            Node::Hash { selector, id } => {
                let mut xp = self.node_to_xpath(selector)?;
                self.add_attr_matching(&mut xp, "=", "@id", Some(id))?;
                Ok(xp)
            }
            Node::Class { selector, class_name } => {
                let mut xp = self.node_to_xpath(selector)?;
                self.add_attr_matching(&mut xp, "~=", "@class", Some(class_name))?;
                Ok(xp)
            }
            Node::Attribute {
                selector,
                namespace,
                attribute,
                operator,
                value,
            } => {
                let mut name = attribute.clone();
                let mut safe = is_safe_name(&name);
                if self.html {
                    name = name.to_ascii_lowercase();
                }
                if let Some(ns) = namespace {
                    name = format!("{ns}:{name}");
                    safe = safe && is_safe_name(ns);
                }
                let attr_expr = if safe {
                    format!("@{name}")
                } else {
                    format!("attribute::*[name() = {}]", xpath_literal(&name))
                };
                let mut xp = self.node_to_xpath(selector)?;
                self.add_attr_matching(&mut xp, operator, &attr_expr, value.as_deref())?;
                Ok(xp)
            }
            Node::Pseudo { selector, identifier } => {
                let mut xp = self.node_to_xpath(selector)?;
                self.add_pseudo_class(&mut xp, identifier)?;
                Ok(xp)
            }
            Node::Function {
                selector,
                name,
                arguments,
            } => {
                let mut xp = self.node_to_xpath(selector)?;
                self.add_function(&mut xp, name, arguments)?;
                Ok(xp)
            }
            Node::Negation {
                selector,
                sub_selector,
            } => self.translate_negation(selector, sub_selector),
            Node::Matching { selector, arguments } | Node::SpecificityAdjustment { selector, arguments } => {
                self.translate_matching(selector, arguments)
            }
            Node::Relation { selector, arguments } => self.translate_relation(selector, arguments),
            Node::Combined {
                selector,
                combinator,
                sub_selector,
            } => {
                let left = self.node_to_xpath(selector)?;
                let right = self.node_to_xpath(sub_selector)?;
                self.combine(combinator, left, right)
            }
        }
    }

    fn translate_element(&self, namespace: Option<&str>, element: Option<&str>) -> XPathExpr {
        let (mut el, mut safe) = match element {
            // PHP tests the name with `if ($element)`, so an empty name and `"0"` mean "any element".
            Some(e) if !e.is_empty() && e != "0" => {
                let lowered = if self.html {
                    e.to_ascii_lowercase()
                } else {
                    e.to_owned()
                };
                let is_safe = is_safe_name(&lowered);
                (lowered, is_safe)
            }
            _ => ("*".to_owned(), true),
        };

        if let Some(ns) = namespace {
            el = format!("{ns}:{el}");
            safe = safe && is_safe_name(ns);
        }

        if !safe && el != "*" {
            XPathExpr::new("", "*", &format!("name() = {}", xpath_literal(&el)))
        } else {
            XPathExpr::new("", &el, "")
        }
    }

    fn combine(&self, combinator: &str, mut left: XPathExpr, right: XPathExpr) -> Result<XPathExpr> {
        match combinator {
            " " => {
                left.join("/descendant-or-self::*/", right);
                Ok(left)
            }
            ">" => {
                left.join("/", right);
                Ok(left)
            }
            "+" => {
                let combined = self.rewrite_sibling_positions(right);
                if has_position_or_last(&combined.condition()) {
                    left.join("/following-sibling::", combined);
                    left.add_name_test();
                    left.add_condition("position() = 1");
                } else {
                    left.join("/following-sibling::*[1]/self::", combined);
                }
                Ok(left)
            }
            "~" => {
                let combined = self.rewrite_sibling_positions(right);
                left.join("/following-sibling::", combined);
                Ok(left)
            }
            other => Err(Error::CssExpression(format!(
                "Combiner \"{other}\" not supported."
            ))),
        }
    }

    fn rewrite_sibling_positions(&self, expr: XPathExpr) -> XPathExpr {
        if !expr.render().starts_with("*/") {
            return expr;
        }
        let cond = positions_to_siblings(&expr.condition(), expr.element());
        XPathExpr::new("", expr.element(), &cond)
    }

    fn add_attr_matching(
        &self,
        xpath: &mut XPathExpr,
        operator: &str,
        attribute: &str,
        value: Option<&str>,
    ) -> Result<()> {
        let val = value.unwrap_or("");
        match operator {
            "exists" => {
                xpath.add_condition(attribute);
            }
            "=" => {
                xpath.add_condition(&format!("{attribute} = {}", xpath_literal(val)));
            }
            "~=" => {
                let has_ws = val
                    .bytes()
                    .any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C));
                if !val.is_empty() && !has_ws {
                    xpath.add_condition(&format!(
                        "{attribute} and contains(concat(' ', normalize-space({attribute}), ' '), {})",
                        xpath_literal(&format!(" {val} "))
                    ));
                } else {
                    xpath.add_condition("0");
                }
            }
            "|=" => {
                xpath.add_condition(&format!(
                    "{attribute} and ({attribute} = {} or starts-with({attribute}, {}))",
                    xpath_literal(val),
                    xpath_literal(&format!("{val}-"))
                ));
            }
            "^=" => {
                if !val.is_empty() {
                    xpath.add_condition(&format!(
                        "{attribute} and starts-with({attribute}, {})",
                        xpath_literal(val)
                    ));
                } else {
                    xpath.add_condition("0");
                }
            }
            "$=" => {
                if !val.is_empty() {
                    let lit = xpath_literal(val);
                    xpath.add_condition(&format!(
                        "{attribute} and substring({attribute}, string-length({attribute}) - string-length({lit}) + 1) = {lit}"
                    ));
                } else {
                    xpath.add_condition("0");
                }
            }
            "*=" => {
                if !val.is_empty() {
                    xpath.add_condition(&format!(
                        "{attribute} and contains({attribute}, {})",
                        xpath_literal(val)
                    ));
                } else {
                    xpath.add_condition("0");
                }
            }
            "!=" => {
                let lit = xpath_literal(val);
                if !val.is_empty() {
                    xpath.add_condition(&format!("not({attribute}) or {attribute} != {lit}"));
                } else {
                    xpath.add_condition(&format!("{attribute} != {lit}"));
                }
            }
            other => {
                return Err(Error::CssExpression(format!(
                    "Attribute matcher operator \"{other}\" not supported."
                )));
            }
        }
        Ok(())
    }

    fn add_pseudo_class(&self, xpath: &mut XPathExpr, identifier: &str) -> Result<()> {
        let lower = identifier.to_ascii_lowercase();
        match lower.as_str() {
            "root" => {
                xpath.add_condition("not(parent::*)");
            }
            "scope" => {
                xpath.add_condition("1");
            }
            "first-child" => {
                xpath
                    .add_star_prefix()
                    .add_name_test()
                    .add_condition("position() = 1");
            }
            "last-child" => {
                xpath
                    .add_star_prefix()
                    .add_name_test()
                    .add_condition("position() = last()");
            }
            "first-of-type" => {
                if xpath.element() == "*" {
                    return Err(Error::CssExpression(
                        "\"*:first-of-type\" is not implemented.".to_owned(),
                    ));
                }
                xpath.add_star_prefix().add_condition("position() = 1");
            }
            "last-of-type" => {
                if xpath.element() == "*" {
                    return Err(Error::CssExpression(
                        "\"*:last-of-type\" is not implemented.".to_owned(),
                    ));
                }
                xpath.add_star_prefix().add_condition("position() = last()");
            }
            "only-child" => {
                xpath
                    .add_star_prefix()
                    .add_name_test()
                    .add_condition("last() = 1");
            }
            "only-of-type" => {
                let el = xpath.element().to_owned();
                xpath.add_condition(&format!(
                    "count(preceding-sibling::{el})=0 and count(following-sibling::{el})=0"
                ));
            }
            "empty" => {
                xpath.add_condition("not(*) and not(string-length())");
            }
            // HTML extension pseudo-classes
            "checked" if self.html => {
                xpath.add_condition(
                    "(@selected and name(.) = 'option') or (@checked and (name(.) = 'input' or name(.) = 'command')and (@type = 'checkbox' or @type = 'radio'))",
                );
            }
            "link" if self.html => {
                xpath.add_condition("@href and (name(.) = 'a' or name(.) = 'link' or name(.) = 'area')");
            }
            "disabled" if self.html => {
                xpath.add_condition(&format!(
                    "(@disabled and((name(.) = 'input' and @type != 'hidden') or name(.) = 'button' or name(.) = 'select' or name(.) = 'textarea' or name(.) = 'command' or name(.) = 'fieldset' or name(.) = 'optgroup' or name(.) = 'option')) or ((name(.) = 'input' and @type != 'hidden') or name(.) = 'button' or name(.) = 'select' or name(.) = 'textarea' or name(.) = 'fieldset') and {DISABLING_FIELDSET}"
                ));
            }
            "enabled" if self.html => {
                xpath.add_condition(&format!(
                    "(@href and (name(.) = 'a' or name(.) = 'link' or name(.) = 'area')) or ((name(.) = 'command' or name(.) = 'optgroup') and not(@disabled)) or (((name(.) = 'input' and @type != 'hidden') or name(.) = 'button' or name(.) = 'select' or name(.) = 'textarea' or name(.) = 'keygen' or name(.) = 'fieldset') and not(@disabled or {DISABLING_FIELDSET})) or (name(.) = 'option' and not(@disabled or ancestor::optgroup[@disabled]))"
                ));
            }
            "selected" if self.html => {
                xpath.add_condition("(@selected and name(.) = 'option')");
            }
            "invalid" | "hover" | "visited" if self.html => {
                xpath.add_condition("0");
            }
            // `PseudoNode` keeps its identifier lowercased, and the error quotes that.
            _ => {
                return Err(Error::CssExpression(format!(
                    "Pseudo-class \"{lower}\" not supported."
                )));
            }
        }
        Ok(())
    }

    fn add_function(&self, xpath: &mut XPathExpr, name: &str, arguments: &[Token]) -> Result<()> {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "nth-child" => self.translate_nth_child(xpath, arguments, false, true),
            "nth-last-child" => self.translate_nth_child(xpath, arguments, true, true),
            "nth-of-type" => {
                if xpath.element() == "*" {
                    return Err(Error::CssExpression(
                        "\"*:nth-of-type()\" is not implemented.".to_owned(),
                    ));
                }
                self.translate_nth_child(xpath, arguments, false, false)
            }
            "nth-last-of-type" => {
                if xpath.element() == "*" {
                    return Err(Error::CssExpression(
                        "\"*:nth-last-of-type()\" is not implemented.".to_owned(),
                    ));
                }
                self.translate_nth_child(xpath, arguments, true, false)
            }
            "contains" => {
                for tok in arguments {
                    if !(tok.is_string() || tok.is_identifier()) {
                        return Err(unexpected_function_argument("contains", arguments));
                    }
                }
                let val = arguments.first().map(|t| t.value.as_str()).unwrap_or("");
                xpath.add_condition(&format!("contains(string(.), {})", xpath_literal(val)));
                Ok(())
            }
            "lang" => {
                for tok in arguments {
                    if !(tok.is_string() || tok.is_identifier()) {
                        return Err(unexpected_function_argument("lang", arguments));
                    }
                }
                let val = arguments.first().map(|t| t.value.as_str()).unwrap_or("");
                if self.html {
                    let needle = format!("{}-", val.to_ascii_lowercase());
                    xpath.add_condition(&format!(
                        "ancestor-or-self::*[@lang][1][starts-with(concat(translate(@lang, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'), '-'), {})]",
                        xpath_literal(&needle)
                    ));
                } else {
                    xpath.add_condition(&format!("lang({})", xpath_literal(val)));
                }
                Ok(())
            }
            // `FunctionNode` keeps its name lowercased, and the error quotes that.
            _ => Err(Error::CssExpression(format!(
                "Function \"{lower}\" not supported."
            ))),
        }
    }

    fn translate_nth_child(
        &self,
        xpath: &mut XPathExpr,
        arguments: &[Token],
        last: bool,
        add_name_test: bool,
    ) -> Result<()> {
        let (a, b) = parse_series(arguments).map_err(|_| {
            let joined: Vec<String> = arguments.iter().map(Token::format_for_error).collect();
            Error::CssExpression(format!("Invalid series: \"{}\".", joined.join("\", \"")))
        })?;

        xpath.add_star_prefix();
        if add_name_test {
            xpath.add_name_test();
        }

        if a == 0 {
            let cond = if last {
                format!("position() = last() - {}", php_decrement(b))
            } else {
                format!("position() = {b}")
            };
            xpath.add_condition(&cond);
            return Ok(());
        }

        let sign = if a < 0 {
            if b < 1 {
                xpath.add_condition("false()");
                return Ok(());
            }
            "<="
        } else {
            ">="
        };

        let mut expr = "position()".to_owned();
        let mut b = PhpNumber::Int(b);
        if last {
            expr = format!("last() - {expr}");
            b = php_decrement_value(b);
        }
        if !b.is_zero() {
            expr = format!("{expr} - {b}");
        }

        let mut conditions = vec![format!("{expr} {sign} 0")];
        if a != 1 && a != -1 {
            conditions.push(format!("({expr}) mod {a} = 0"));
        }
        xpath.add_condition(&conditions.join(" and "));
        Ok(())
    }

    fn translate_negation(&self, selector: &Node, sub_selector: &Node) -> Result<XPathExpr> {
        let mut xpath = self.node_to_xpath(selector)?;
        let element = if has_untyped_of_type(sub_selector) {
            get_element_node(selector)
        } else {
            None
        };

        let (of_type, effective_sub) = match element {
            Some(el) if matches!(el, Node::Element { element: Some(_), .. }) => {
                (true, with_element(sub_selector, el))
            }
            _ => (false, sub_selector.clone()),
        };

        let mut sub_xpath = self.node_to_xpath(&effective_sub)?;
        if sub_xpath.render().starts_with("*/") {
            let cond = positions_to_siblings(&sub_xpath.condition(), sub_xpath.element());
            sub_xpath = XPathExpr::new("", sub_xpath.element(), &cond);
        }
        if of_type {
            let cond = sub_xpath.condition();
            sub_xpath = XPathExpr::new("", "*", &cond);
        }
        sub_xpath.add_name_test();

        let sub_cond = sub_xpath.condition();
        if !sub_cond.is_empty() {
            xpath.add_condition(&format!("not({sub_cond})"));
        } else {
            xpath.add_condition("0");
        }
        Ok(xpath)
    }

    fn translate_matching(&self, selector: &Node, arguments: &[SelectorNode]) -> Result<XPathExpr> {
        let mut xpath = self.node_to_xpath(selector)?;
        let element = get_element_node(selector);

        let mut conditions = Vec::new();
        for arg in arguments {
            let cond = self.selector_condition(&arg.tree, element)?;
            if cond.is_empty() {
                return Ok(xpath);
            }
            conditions.push(cond);
        }

        if conditions.is_empty() {
            xpath.add_condition("0");
        } else if conditions.len() == 1 {
            xpath.add_condition(&conditions[0]);
        } else {
            xpath.add_condition(&format!("({})", conditions.join(") or (")));
        }

        Ok(xpath)
    }

    fn selector_condition(&self, node: &Node, element: Option<&Node>) -> Result<String> {
        if let Node::Combined { .. } = node {
            return self.combined_selector_condition(node, element);
        }

        let of_type =
            matches!(element, Some(Node::Element { element: Some(_), .. })) && has_untyped_of_type(node);

        let effective = if of_type {
            if let Some(el) = element {
                with_element(node, el)
            } else {
                node.clone()
            }
        } else {
            node.clone()
        };

        let mut xp = self.node_to_xpath(&effective)?;
        if xp.render().starts_with("*/") {
            let cond = positions_to_siblings(&xp.condition(), xp.element());
            xp = XPathExpr::new("", xp.element(), &cond);
        }
        if of_type {
            let cond = xp.condition();
            xp = XPathExpr::new("", "*", &cond);
        }
        xp.add_name_test();
        Ok(xp.condition())
    }

    fn combined_selector_condition(&self, mut node: &Node, element: Option<&Node>) -> Result<String> {
        let mut steps: Vec<(&str, &Node)> = Vec::new();
        while let Node::Combined {
            selector,
            combinator,
            sub_selector,
        } = node
        {
            steps.push((combinator.as_str(), sub_selector.as_ref()));
            node = selector.as_ref();
        }

        let condition = self.selector_condition(node, None)?;
        let mut conditions = vec![String::new(); steps.len()];
        for i in (0..steps.len()).rev() {
            conditions[i] = self.selector_condition(steps[i].1, if i == 0 { element } else { None })?;
        }

        let mut opening = Vec::with_capacity(steps.len());
        let mut closing = Vec::with_capacity(steps.len());

        for (i, (comb, _)) in steps.iter().enumerate() {
            let predicate = i + 1 < steps.len() || !condition.is_empty();
            let (mut open, mut close) = match *comb {
                ">" => {
                    if predicate {
                        ("parent::*[".to_owned(), "]".to_owned())
                    } else {
                        ("parent::*".to_owned(), String::new())
                    }
                }
                " " => {
                    if predicate {
                        ("ancestor::*[".to_owned(), "]".to_owned())
                    } else {
                        ("ancestor::*".to_owned(), String::new())
                    }
                }
                "+" => {
                    if predicate {
                        ("preceding-sibling::*[1]/self::*[".to_owned(), "]".to_owned())
                    } else {
                        ("preceding-sibling::*[1]".to_owned(), String::new())
                    }
                }
                "~" => {
                    if predicate {
                        ("preceding-sibling::*[".to_owned(), "][1]".to_owned())
                    } else {
                        ("preceding-sibling::*[1]".to_owned(), String::new())
                    }
                }
                other => {
                    return Err(Error::CssExpression(format!(
                        "Combiner \"{other}\" not supported."
                    )));
                }
            };

            if !conditions[i].is_empty() {
                open = format!("({}) and ({open}", conditions[i]);
                close.push(')');
            }

            opening.push(open);
            closing.push(close);
        }

        closing.reverse();
        Ok(format!("{}{condition}{}", opening.concat(), closing.concat()))
    }

    fn translate_relation(&self, selector: &Node, arguments: &[(String, SelectorNode)]) -> Result<XPathExpr> {
        if arguments.len() == 1 {
            let (combinator, sub) = &arguments[0];
            return self.add_relative_combination(combinator, selector, &sub.tree);
        }

        let mut conditions = Vec::with_capacity(arguments.len());
        let star = Node::Element {
            namespace: None,
            element: None,
        };
        for (combinator, sub) in arguments {
            let rel = self.add_relative_combination(combinator, &star, &sub.tree)?;
            let rendered = rel.render();
            // Strip leading `*[` and trailing `]`
            let inner = rendered
                .strip_prefix("*[")
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(&rendered);
            conditions.push(inner.to_owned());
        }

        let mut xpath = self.node_to_xpath(selector)?;
        xpath.add_condition(&format!("({})", conditions.join(") or (")));
        Ok(xpath)
    }

    fn add_relative_combination(&self, combinator: &str, selector: &Node, sub: &Node) -> Result<XPathExpr> {
        let mut xpath = self.node_to_xpath(selector)?;
        let rel = self.relative_to_xpath(combinator, sub)?;
        xpath.add_condition(&format!("{}[1]", rel.render()));
        Ok(xpath)
    }

    fn relative_to_xpath(&self, combiner: &str, node: &Node) -> Result<XPathExpr> {
        if let Node::Combined {
            selector,
            combinator,
            sub_selector,
        } = node
        {
            let left = self.relative_to_xpath(combiner, selector)?;
            let right = self.node_to_xpath(sub_selector)?;
            return self.combine(combinator, left, right);
        }

        if combiner == " " && node.is_plain_scope() {
            return Ok(XPathExpr::new("", "self::*", ""));
        }

        let mut empty = XPathExpr::new("", "", "");
        let right = self.node_to_xpath(node)?;
        match combiner {
            " " => {
                empty.join("descendant-or-self::*/", right);
                Ok(empty)
            }
            ">" => {
                empty.join("./", right);
                Ok(empty)
            }
            "+" => {
                let combined = self.rewrite_sibling_positions(right);
                if has_position_or_last(&combined.condition()) {
                    empty.join("following-sibling::", combined);
                    empty.add_name_test();
                    empty.add_condition("position() = 1");
                } else {
                    empty.join("following-sibling::*[1]/self::", combined);
                }
                Ok(empty)
            }
            "~" => {
                let combined = self.rewrite_sibling_positions(right);
                empty.join("following-sibling::", combined);
                Ok(empty)
            }
            other => Err(Error::CssExpression(format!(
                "Combiner \"{other}\" not supported."
            ))),
        }
    }
}

/// Whether `Translator::isSafeName()` accepts `name`: `~^[a-zA-Z_][a-zA-Z0-9_.-]*$~`. In PCRE `$`
/// also matches before a final newline, so `div\n` passes.
fn is_safe_name(name: &str) -> bool {
    let name = name.strip_suffix('\n').unwrap_or(name);
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn has_position_or_last(cond: &str) -> bool {
    let bytes = cond.as_bytes();
    for needle in ["position()", "last()"] {
        let mut search_from = 0usize;
        while let Some(rel) = cond[search_from..].find(needle) {
            let idx = search_from + rel;
            let prev_is_word = idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
            if !prev_is_word {
                return true;
            }
            search_from = idx + needle.len();
        }
    }
    false
}

fn has_untyped_of_type(mut node: &Node) -> bool {
    let mut of_type = false;
    loop {
        match node {
            Node::Function { selector, name, .. } => {
                if name.to_ascii_lowercase().ends_with("-of-type") {
                    of_type = true;
                }
                node = selector;
            }
            Node::Pseudo { selector, identifier } => {
                if identifier.to_ascii_lowercase().ends_with("-of-type") {
                    of_type = true;
                }
                node = selector;
            }
            Node::Negation {
                selector,
                sub_selector,
            } => {
                of_type = of_type || has_untyped_of_type(sub_selector);
                node = selector;
            }
            Node::Matching { selector, arguments } | Node::SpecificityAdjustment { selector, arguments } => {
                for arg in arguments {
                    let mut cur = &arg.tree;
                    while let Node::Combined { sub_selector, .. } = cur {
                        cur = sub_selector;
                    }
                    of_type = of_type || has_untyped_of_type(cur);
                }
                node = selector;
            }
            Node::Class { selector, .. }
            | Node::Hash { selector, .. }
            | Node::Attribute { selector, .. }
            | Node::Relation { selector, .. } => {
                node = selector;
            }
            Node::Element { namespace, element } => {
                return of_type && namespace.is_none() && element.is_none();
            }
            Node::Combined { .. } => return false,
        }
    }
}

fn get_element_node(mut node: &Node) -> Option<&Node> {
    loop {
        match node {
            Node::Element { .. } => return Some(node),
            Node::Negation { selector, .. }
            | Node::Function { selector, .. }
            | Node::Pseudo { selector, .. }
            | Node::Class { selector, .. }
            | Node::Hash { selector, .. }
            | Node::Attribute { selector, .. }
            | Node::Matching { selector, .. }
            | Node::SpecificityAdjustment { selector, .. }
            | Node::Relation { selector, .. } => {
                node = selector;
            }
            Node::Combined { .. } => return None,
        }
    }
}

fn with_element(node: &Node, element: &Node) -> Node {
    match node {
        Node::Function {
            selector,
            name,
            arguments,
        } => Node::Function {
            selector: Box::new(with_element(selector, element)),
            name: name.clone(),
            arguments: arguments.clone(),
        },
        Node::Pseudo { selector, identifier } => Node::Pseudo {
            selector: Box::new(with_element(selector, element)),
            identifier: identifier.clone(),
        },
        Node::Class { selector, class_name } => Node::Class {
            selector: Box::new(with_element(selector, element)),
            class_name: class_name.clone(),
        },
        Node::Hash { selector, id } => Node::Hash {
            selector: Box::new(with_element(selector, element)),
            id: id.clone(),
        },
        Node::Attribute {
            selector,
            namespace,
            attribute,
            operator,
            value,
        } => Node::Attribute {
            selector: Box::new(with_element(selector, element)),
            namespace: namespace.clone(),
            attribute: attribute.clone(),
            operator: operator.clone(),
            value: value.clone(),
        },
        Node::Negation {
            selector,
            sub_selector,
        } => Node::Negation {
            selector: Box::new(with_element(selector, element)),
            sub_selector: sub_selector.clone(),
        },
        Node::Matching { selector, arguments } => Node::Matching {
            selector: Box::new(with_element(selector, element)),
            arguments: arguments.clone(),
        },
        Node::SpecificityAdjustment { selector, arguments } => Node::SpecificityAdjustment {
            selector: Box::new(with_element(selector, element)),
            arguments: arguments.clone(),
        },
        Node::Relation { selector, arguments } => Node::Relation {
            selector: Box::new(with_element(selector, element)),
            arguments: arguments.clone(),
        },
        _ => element.clone(),
    }
}
