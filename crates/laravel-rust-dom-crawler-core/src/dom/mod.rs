//! Bounded arena DOM representation and HTML5 / XML parsers.

pub(crate) mod arena;
pub(crate) mod charset;
pub(crate) mod html;
pub(crate) mod names;
pub(crate) mod xml;

pub use arena::{Attr, CrawlerNode, Document, ElementData, NodeData, NodeId, NodeKind, normalize_whitespace};
