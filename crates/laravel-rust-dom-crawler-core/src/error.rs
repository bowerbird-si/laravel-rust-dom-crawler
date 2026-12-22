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

    /// A `LogicException` as PHP's `Crawler`, `Link`, `Image` and form classes throw it: a node
    /// of a tag the class or method does not take, or an operation the field does not support.
    /// The payload is PHP's message.
    #[error("{0}")]
    Logic(String),

    /// The first selected node is not an element, where PHP's `Crawler::link()`, `image()`,
    /// `attr()` and `form()` throw `InvalidArgumentException` and the `Link`, `Image` and form
    /// field constructors reject their `DOMElement` argument. The payload is the node's PHP type,
    /// for example `DOMAttr` or `DOMText`.
    #[error("The selected node should be instance of DOMElement, got \"{0}\".")]
    NotAnElement(String),

    /// A node of the selection is not an element, where PHP's `Crawler::links()` and `images()`
    /// throw `InvalidArgumentException`. The payload is the node's PHP type.
    #[error("The current node list should contain only DOMElement instances, \"{0}\" found.")]
    NotElementList(String),

    /// A form button has no `<form>` ancestor or references a missing `form` attribute ID.
    #[error("{0}")]
    MissingFormAncestor(String),

    /// Requested form field does not exist in the form registry.
    #[error("Unreachable field \"{0}\".")]
    FieldNotFound(String),

    /// A fatal `Error` as PHP's `Form::remove()` ends with it: the last segment of the name lies
    /// under a field, which PHP then uses as an array. The payload is PHP's message.
    #[error("{0}")]
    FieldAsArray(String),

    /// An `InvalidArgumentException` as PHP's form classes throw it: a value a field cannot take,
    /// an unreachable or compound field, or an invalid upload error code.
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

/// [`Error::NotAnElement`] for a document node that is not an element, with the type PHP reports.
pub(crate) fn not_an_element(doc: &crate::dom::Document, node: crate::dom::NodeId) -> Error {
    Error::NotAnElement(doc.php_node_type(node).to_owned())
}
