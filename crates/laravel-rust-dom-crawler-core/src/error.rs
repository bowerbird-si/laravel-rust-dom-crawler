//! Error types for `laravel-rust-dom-crawler-core`.

use thiserror::Error;

/// Result alias for `laravel-rust-dom-crawler-core` operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by CSS selector compilation, DOM parsing, XPath evaluation,
/// URI resolution, and form handling.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    /// Operation requires at least one matched node, but the crawler is empty.
    #[error("The current node list is empty.")]
    EmptyNodeList,

    /// Operation requires an initialized document (e.g. `Crawler::evaluate` on an empty crawler).
    #[error("Cannot evaluate the expression on an uninitialized crawler.")]
    UninitializedCrawler,

    /// Attempted to attach a DOM node belonging to a different document.
    #[error("Attaching DOM nodes from multiple documents in the same crawler is forbidden.")]
    CrossDocumentNode,

    /// CSS selector syntax error (mirrors `Symfony\Component\CssSelector\Exception\SyntaxErrorException`).
    #[error("{0}")]
    CssSyntax(String),

    /// CSS selector expression error (mirrors `Symfony\Component\CssSelector\Exception\ExpressionErrorException`).
    #[error("{0}")]
    CssExpression(String),

    /// XPath 1.0 syntax or evaluation error.
    #[error("{0}")]
    XPathSyntax(String),

    /// XPath expression referenced an undeclared namespace prefix.
    #[error("Could not find a namespace for the prefix: \"{0}\".")]
    UnknownNamespacePrefix(String),

    /// A relative URI was resolved without an absolute base URI.
    #[error("{0}")]
    RelativeUriWithoutBase(String),

    /// An element did not have the tag or node type required by an operation.
    #[error("Expected {expected}, got \"{actual}\".")]
    InvalidNodeType {
        /// Expected tag or node kind.
        expected: String,
        /// Actual tag or node kind encountered.
        actual: String,
    },

    /// A form button has no `<form>` ancestor or references a missing `form` attribute ID.
    #[error("{0}")]
    MissingFormAncestor(String),

    /// Requested form field does not exist in the form registry.
    #[error("Unreachable field \"{0}\".")]
    FieldNotFound(String),

    /// Invalid operation or value on a form or form field.
    #[error("{0}")]
    InvalidFieldOperation(String),

    /// XML parsing failed (including rejected DTD declarations).
    #[error("XML parse error: {0}")]
    XmlParse(String),

    /// A configured safety limit (size, node count, nesting depth, or query steps) was exceeded.
    #[error("Safety limit exceeded: {limit} (max {max}).")]
    LimitExceeded {
        /// Name of the limit that was exceeded.
        limit: &'static str,
        /// Configured upper bound.
        max: usize,
    },

    /// Filesystem I/O error (for example during `FileFormField::upload`).
    #[error("I/O error: {0}")]
    Io(String),
}
