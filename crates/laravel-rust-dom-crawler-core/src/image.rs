//! HTML image representation matching `Symfony\Component\DomCrawler\Image` (v8.2.1, MIT).

use std::sync::Arc;

use crate::dom::{Document, NodeId};
use crate::error::{Error, Result};
use crate::uri::{UriResolver, validate_element_base_uri};

/// Represents an HTML image (`<img>` element) with URI resolution.
///
/// Mirrors `Symfony\Component\DomCrawler\Image`.
#[derive(Debug, Clone)]
pub struct Image {
    doc: Arc<Document>,
    node: NodeId,
    current_uri: Option<String>,
}

impl Image {
    /// Creates a new `Image` from an `<img>` element node.
    ///
    /// Mirrors `new Image($node, $currentUri)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidNodeType`] if `node` is not an `img` element, or
    /// [`Error::RelativeUriWithoutBase`] if `src` is relative and `current_uri` is not an absolute
    /// `http`/`file` URL.
    pub fn new(doc: Arc<Document>, node: NodeId, current_uri: Option<String>) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| Error::InvalidNodeType {
            expected: "img element".to_owned(),
            actual: doc.node_name(node).to_owned(),
        })?;

        if el.name != "img" {
            return Err(Error::InvalidNodeType {
                expected: "img tag".to_owned(),
                actual: el.name.clone(),
            });
        }

        let raw_uri = el.get_attr("src").unwrap_or("");
        validate_element_base_uri(raw_uri, current_uri.as_deref(), "Image")?;

        Ok(Self {
            doc,
            node,
            current_uri,
        })
    }

    /// Returns the owning document.
    #[must_use]
    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// Returns the underlying `<img>` element [`NodeId`].
    ///
    /// Mirrors `Image::getNode()`.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Returns the element's tag name (`"img"`).
    #[must_use]
    pub fn node_name(&self) -> &str {
        self.doc.node_name(self.node)
    }

    /// Returns `"GET"`, matching `Image::getMethod()`.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        "GET"
    }

    /// Returns the resolved absolute URI for this image's `src` attribute.
    ///
    /// Mirrors `Image::getUri()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RelativeUriWithoutBase`] if URI resolution requires a base URI that is
    /// missing.
    pub fn uri(&self) -> Result<String> {
        let raw = self
            .doc
            .element(self.node)
            .and_then(|e| e.get_attr("src"))
            .unwrap_or("");
        UriResolver::resolve(raw, self.current_uri.as_deref())
    }
}
