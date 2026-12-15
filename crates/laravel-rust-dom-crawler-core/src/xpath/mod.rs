//! Bounded XPath 1.0 parser and evaluator.

pub(crate) mod ast;
pub(crate) mod eval;
pub(crate) mod parser;

pub(crate) use eval::{XPathValue, evaluate};
pub(crate) use parser::{find_namespace_prefixes, parse_xpath, relativize_xpath};
