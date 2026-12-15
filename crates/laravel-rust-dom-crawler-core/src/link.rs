//! HTML link representation matching `Symfony\Component\DomCrawler\Link` (v8.2.1, MIT).

use std::sync::Arc;

use crate::dom::{Document, NodeId};
use crate::error::{Error, Result};
use crate::uri::{UriResolver, validate_element_base_uri};

/// Represents an HTML link (`<a>`, `<area>`, or `<link>` element) with URI resolution.
///
/// Mirrors `Symfony\Component\DomCrawler\Link`.
#[derive(Debug, Clone)]
pub struct Link {
    doc: Arc<Document>,
    node: NodeId,
    current_uri: Option<String>,
    method: String,
}

impl Link {
    /// Creates a new `Link` from an `<a>`, `<area>`, or `<link>` element node.
    ///
    /// Mirrors `new Link($node, $currentUri, $method)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidNodeType`] if `node` is not an `a`, `area`, or `link` element, or
    /// [`Error::RelativeUriWithoutBase`] if the element's `href` is relative and `current_uri` is
    /// not an absolute `http`/`file` URL.
    pub fn new(
        doc: Arc<Document>,
        node: NodeId,
        current_uri: Option<String>,
        method: Option<&str>,
    ) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| Error::InvalidNodeType {
            expected: "a, area, or link element".to_owned(),
            actual: doc.node_name(node).to_owned(),
        })?;

        if !matches!(el.name.as_str(), "a" | "area" | "link") {
            return Err(Error::InvalidNodeType {
                expected: "a, area, or link tag".to_owned(),
                actual: el.name.clone(),
            });
        }

        let raw_uri = el.get_attr("href").unwrap_or("");
        validate_element_base_uri(raw_uri, current_uri.as_deref(), "Link")?;

        let method = method
            .filter(|m| !m.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "GET".to_owned());

        Ok(Self {
            doc,
            node,
            current_uri,
            method,
        })
    }

    /// Returns the owning document.
    #[must_use]
    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// Returns the underlying element [`NodeId`].
    ///
    /// Mirrors `Link::getNode()`.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Returns the element's tag name (`a`, `area`, or `link`).
    #[must_use]
    pub fn node_name(&self) -> &str {
        self.doc.node_name(self.node)
    }

    /// Returns the uppercase HTTP method associated with this link (`"GET"` by default).
    ///
    /// Mirrors `Link::getMethod()`.
    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Returns the resolved absolute URI for this link's `href` attribute.
    ///
    /// Mirrors `Link::getUri()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RelativeUriWithoutBase`] if URI resolution requires a base URI that is
    /// missing.
    pub fn uri(&self) -> Result<String> {
        let raw = self
            .doc
            .element(self.node)
            .and_then(|e| e.get_attr("href"))
            .unwrap_or("");
        UriResolver::resolve(raw, self.current_uri.as_deref())
    }
}
