//! Bounded arena DOM representation and HTML5 / XML parsers.

pub(crate) mod arena;
pub(crate) mod html;
pub(crate) mod xml;

pub use arena::{Attr, Document, ElementData, NodeData, NodeId, NodeKind, normalize_whitespace};
