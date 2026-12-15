//! Arena-based immutable DOM tree shared by `Crawler`, XPath evaluation, and forms.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result};
use crate::limits::Limits;

static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

/// Opaque handle to a node inside a [`Document`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub(crate) usize);

impl NodeId {
    /// Returns the numeric index of this node within its owning document (document-order).
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// An attribute on an element node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Qualified attribute name (e.g. `href`, `xlink:href`).
    pub name: String,
    /// Local attribute name without prefix.
    pub local_name: String,
    /// Optional namespace prefix.
    pub prefix: Option<String>,
    /// Optional namespace URI.
    pub namespace_uri: Option<String>,
    /// Attribute value.
    pub value: String,
}

/// Element-specific data stored in a [`NodeData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementData {
    /// Qualified tag name (e.g. `div`, `dc:creator`).
    pub name: String,
    /// Local tag name without prefix.
    pub local_name: String,
    /// Optional namespace prefix.
    pub prefix: Option<String>,
    /// Optional namespace URI.
    pub namespace_uri: Option<String>,
    /// Element attributes in document order.
    pub attrs: Vec<Attr>,
    /// Explicit namespace declarations (`None` for `xmlns="..."`, `Some(prefix)` for `xmlns:prefix="..."`).
    pub ns_decls: Vec<(Option<String>, String)>,
}

impl ElementData {
    /// Returns whether this element has an attribute with the given qualified name.
    #[must_use]
    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|a| a.name == name)
    }

    /// Returns the value of the attribute with the given qualified name, if present.
    #[must_use]
    pub fn get_attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }
}

/// Node payload stored in the document arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// Document root node.
    Document,
    /// Element node (`<div>`, `<dc:creator>`, etc.).
    Element(ElementData),
    /// Text node.
    Text(String),
    /// Comment node (`<!-- ... -->`).
    Comment(String),
    /// CDATA section node.
    CData(String),
    /// XML processing instruction node.
    ProcessingInstruction {
        /// Target name.
        target: String,
        /// Instruction data.
        data: String,
    },
}

/// A node stored inside a [`Document`] arena.
#[derive(Debug, Clone)]
pub struct NodeData {
    /// Kind and payload of this node.
    pub kind: NodeKind,
    /// Parent node, if any.
    pub parent: Option<NodeId>,
    /// Child nodes in document order.
    pub children: Vec<NodeId>,
}

/// Arena-allocated HTML or XML document.
///
/// Nodes are stored in a flat `Vec<NodeData>`, so dropping even deeply nested documents is
/// strictly iterative and cannot overflow the call stack.
#[derive(Debug)]
pub struct Document {
    id: u64,
    is_html: bool,
    nodes: Vec<NodeData>,
    root: NodeId,
    doc_element: Option<NodeId>,
    limits: Limits,
}

impl Document {
    /// Creates a new empty document with a root `Document` node.
    pub(crate) fn new(is_html: bool, limits: Limits) -> Self {
        let root_node = NodeData {
            kind: NodeKind::Document,
            parent: None,
            children: Vec::new(),
        };
        Self {
            id: NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed),
            is_html,
            nodes: vec![root_node],
            root: NodeId(0),
            doc_element: None,
            limits,
        }
    }

    /// Unique identifier for this document instance (used to reject cross-document node attachment).
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Returns whether this document was parsed as HTML (`true`) or XML (`false`).
    #[must_use]
    pub const fn is_html(&self) -> bool {
        self.is_html
    }

    /// Returns the document root node ID.
    #[must_use]
    pub const fn root(&self) -> NodeId {
        self.root
    }

    /// Returns the root element node ID (`<html>` for HTML, document element for XML), if any.
    #[must_use]
    pub const fn document_element(&self) -> Option<NodeId> {
        self.doc_element
    }

    /// Returns the safety limits associated with this document.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Returns the total number of nodes in the arena.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns whether the document has no document element.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.doc_element.is_none()
    }

    /// Returns node data for `id`, if valid.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&NodeData> {
        self.nodes.get(id.0)
    }

    /// Returns element data for `id`, if `id` is an element node.
    #[must_use]
    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match &self.nodes.get(id.0)?.kind {
            NodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    /// Allocates a new detached node in the arena.
    pub(crate) fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(NodeData {
            kind,
            parent: None,
            children: Vec::new(),
        });
        id
    }

    /// Mutably accesses a node during construction.
    pub(crate) fn node_mut(&mut self, id: NodeId) -> Option<&mut NodeData> {
        self.nodes.get_mut(id.0)
    }

    /// Appends `child` to `parent`, detaching it from any previous parent first.
    pub(crate) fn append_child(&mut self, parent: NodeId, child: NodeId) {
        self.detach(child);
        if let Some(c) = self.nodes.get_mut(child.0) {
            c.parent = Some(parent);
        }
        if let Some(p) = self.nodes.get_mut(parent.0) {
            p.children.push(child);
        }
    }

    /// Inserts `new_child` immediately before `sibling`.
    pub(crate) fn insert_before(&mut self, sibling: NodeId, new_child: NodeId) {
        let Some(parent) = self.nodes.get(sibling.0).and_then(|n| n.parent) else {
            return;
        };
        self.detach(new_child);
        if let Some(c) = self.nodes.get_mut(new_child.0) {
            c.parent = Some(parent);
        }
        if let Some(p) = self.nodes.get_mut(parent.0) {
            if let Some(pos) = p.children.iter().position(|&id| id == sibling) {
                p.children.insert(pos, new_child);
            } else {
                p.children.push(new_child);
            }
        }
    }

    /// Detaches `node` from its current parent, if any.
    pub(crate) fn detach(&mut self, node: NodeId) {
        let Some(old_parent) = self.nodes.get_mut(node.0).and_then(|n| n.parent.take()) else {
            return;
        };
        if let Some(p) = self.nodes.get_mut(old_parent.0)
            && let Some(pos) = p.children.iter().position(|&id| id == node)
        {
            p.children.remove(pos);
        }
    }

    /// Moves all children of `from` to `to`.
    pub(crate) fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        let children = match self.nodes.get_mut(from.0) {
            Some(n) => std::mem::take(&mut n.children),
            None => return,
        };
        for child in &children {
            if let Some(c) = self.nodes.get_mut(child.0) {
                c.parent = Some(to);
            }
        }
        if let Some(target) = self.nodes.get_mut(to.0) {
            target.children.extend(children);
        }
    }

    /// Sets `doc_element` to the first Element child of `root` and verifies nesting depth.
    pub(crate) fn finalize(&mut self) -> Result<()> {
        self.doc_element = self.nodes[self.root.0]
            .children
            .iter()
            .copied()
            .find(|&id| matches!(self.nodes[id.0].kind, NodeKind::Element(_)));
        self.check_depth(self.limits.max_nesting_depth)
    }

    /// Iteratively verifies that no node exceeds `max_depth`.
    pub(crate) fn check_depth(&self, max_depth: usize) -> Result<()> {
        let mut stack: Vec<(NodeId, usize)> = vec![(self.root, 0)];
        while let Some((id, depth)) = stack.pop() {
            if depth > max_depth {
                return Err(Error::LimitExceeded {
                    limit: "max_nesting_depth",
                    max: max_depth,
                });
            }
            if let Some(node) = self.nodes.get(id.0) {
                for &child in node.children.iter().rev() {
                    stack.push((child, depth + 1));
                }
            }
        }
        Ok(())
    }

    /// Computes a DFS pre-order rank table for document-order sorting (needed because HTML5
    /// foster-parenting can reorder nodes relative to allocation order).
    pub(crate) fn document_order_ranks(&self) -> Vec<usize> {
        let mut ranks = vec![usize::MAX; self.nodes.len()];
        let mut stack = vec![self.root];
        let mut rank = 0usize;
        while let Some(id) = stack.pop() {
            ranks[id.0] = rank;
            rank += 1;
            if let Some(node) = self.nodes.get(id.0) {
                for &child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        ranks
    }

    /// Returns the parent node of `id`.
    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(id.0).and_then(|n| n.parent)
    }

    /// Returns the topmost ancestor of `id` (the document root unless detached).
    #[must_use]
    pub fn root_of(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self.parent(id) {
            id = parent;
        }
        id
    }

    /// Returns the DOM `nodeName` of `id`.
    #[must_use]
    pub fn node_name(&self, id: NodeId) -> &str {
        match self.nodes.get(id.0).map(|n| &n.kind) {
            Some(NodeKind::Document) => "#document",
            Some(NodeKind::Element(el)) => &el.name,
            Some(NodeKind::Text(_)) => "#text",
            Some(NodeKind::Comment(_)) => "#comment",
            Some(NodeKind::CData(_)) => "#cdata-section",
            Some(NodeKind::ProcessingInstruction { target, .. }) => target,
            None => "",
        }
    }

    /// Returns the full text content (`nodeValue` / `textContent`) of `id` iteratively.
    #[must_use]
    pub fn text_content(&self, id: NodeId) -> String {
        let Some(node) = self.nodes.get(id.0) else {
            return String::new();
        };
        match &node.kind {
            NodeKind::Text(t) | NodeKind::CData(t) | NodeKind::Comment(t) => return t.clone(),
            NodeKind::ProcessingInstruction { data, .. } => return data.clone(),
            NodeKind::Document | NodeKind::Element(_) => {}
        }

        let mut out = String::new();
        let mut stack = Vec::new();
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
        while let Some(curr) = stack.pop() {
            if let Some(n) = self.nodes.get(curr.0) {
                match &n.kind {
                    NodeKind::Text(t) | NodeKind::CData(t) => out.push_str(t),
                    NodeKind::Element(_) | NodeKind::Document => {
                        for &child in n.children.iter().rev() {
                            stack.push(child);
                        }
                    }
                    NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => {}
                }
            }
        }
        out
    }

    /// Returns the inner HTML of `id` (serialized children), matching `Crawler::html()`.
    #[must_use]
    pub fn inner_html(&self, id: NodeId) -> String {
        let Some(node) = self.nodes.get(id.0) else {
            return String::new();
        };
        let mut out = String::new();
        for &child in &node.children {
            self.serialize_node(child, &mut out);
        }
        out
    }

    /// Returns the outer HTML of `id`, matching `Crawler::outerHtml()` (`DOMDocument::saveHTML`).
    #[must_use]
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_node(id, &mut out);
        out
    }

    fn serialize_node(&self, start: NodeId, out: &mut String) {
        enum Action<'a> {
            Enter(NodeId),
            Close(&'a str),
        }

        let mut stack = vec![Action::Enter(start)];
        while let Some(action) = stack.pop() {
            match action {
                Action::Close(tag) => {
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
                Action::Enter(id) => {
                    let Some(node) = self.nodes.get(id.0) else {
                        continue;
                    };
                    match &node.kind {
                        NodeKind::Document => {
                            for &child in node.children.iter().rev() {
                                stack.push(Action::Enter(child));
                            }
                        }
                        NodeKind::Text(t) => {
                            let parent_is_raw = node.parent.and_then(|p| self.element(p)).is_some_and(|el| {
                                self.is_html
                                    && matches!(
                                        el.name.as_str(),
                                        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes"
                                    )
                            });
                            if parent_is_raw {
                                out.push_str(t);
                            } else {
                                escape_html_text(t, out);
                            }
                        }
                        NodeKind::CData(t) => {
                            out.push_str("<![CDATA[");
                            out.push_str(t);
                            out.push_str("]]>");
                        }
                        NodeKind::Comment(c) => {
                            out.push_str("<!--");
                            out.push_str(c);
                            out.push_str("-->");
                        }
                        NodeKind::ProcessingInstruction { target, data } => {
                            out.push_str("<?");
                            out.push_str(target);
                            if !data.is_empty() {
                                out.push(' ');
                                out.push_str(data);
                            }
                            out.push_str("?>");
                        }
                        NodeKind::Element(el) => {
                            out.push('<');
                            out.push_str(&el.name);
                            for attr in &el.attrs {
                                out.push(' ');
                                out.push_str(&attr.name);
                                out.push_str("=\"");
                                escape_html_attr(&attr.value, out);
                                out.push('"');
                            }
                            out.push('>');
                            if self.is_html && is_html_void_element(&el.name) {
                                continue;
                            }
                            stack.push(Action::Close(&el.name));
                            for &child in node.children.iter().rev() {
                                stack.push(Action::Enter(child));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Finds the first element in document order with matching `id` attribute.
    #[must_use]
    pub fn get_element_by_id(&self, target_id: &str) -> Option<NodeId> {
        if target_id.is_empty() {
            return None;
        }
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(id.0) {
                if let NodeKind::Element(el) = &node.kind
                    && el.get_attr("id") == Some(target_id)
                {
                    return Some(id);
                }
                for &child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        None
    }

    /// Looks up the namespace URI in scope for `prefix` on `node` or its ancestors.
    #[must_use]
    pub fn lookup_namespace_uri(&self, mut id: NodeId, prefix: &str) -> Option<String> {
        loop {
            let node = self.nodes.get(id.0)?;
            if let NodeKind::Element(el) = &node.kind {
                for (decl_prefix, uri) in &el.ns_decls {
                    if decl_prefix.as_deref() == Some(prefix) && !uri.is_empty() {
                        return Some(uri.clone());
                    }
                }
                if el.prefix.as_deref() == Some(prefix)
                    && let Some(uri) = &el.namespace_uri
                {
                    return Some(uri.clone());
                }
            }
            id = node.parent?;
        }
    }

    /// Discovers a namespace URI anywhere in the document matching `Crawler::discoverNamespace()`.
    #[must_use]
    pub fn discover_namespace(&self, prefix: &str, default_prefix: &str) -> Option<String> {
        let want_default = prefix == default_prefix;
        let doc_el = self.doc_element?;
        let mut found: Option<String> = None;

        // Walk in document order so the last element declaring it wins (matching Symfony's reverse search).
        let mut stack = vec![doc_el];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(id.0) {
                if let NodeKind::Element(el) = &node.kind {
                    for (decl_prefix, uri) in &el.ns_decls {
                        let matches = if want_default {
                            decl_prefix.is_none()
                        } else {
                            decl_prefix.as_deref() == Some(prefix)
                        };
                        if matches {
                            found = if uri.is_empty() { None } else { Some(uri.clone()) };
                        }
                    }
                }
                for &child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        found
    }
}

/// Normalizes HTML5 ASCII whitespace (` `, `\n`, `\r`, `\t`, `\x0C`), leaving non-ASCII whitespace
/// untouched, matching `Crawler::normalizeWhitespace()`.
#[must_use]
pub fn normalize_whitespace(input: &str) -> String {
    let trimmed = input.trim_matches(|c: char| matches!(c, ' ' | '\n' | '\r' | '\t' | '\x0C'));
    let mut out = String::with_capacity(trimmed.len());
    let mut in_ws = false;
    for ch in trimmed.chars() {
        if matches!(ch, ' ' | '\n' | '\r' | '\t' | '\x0C') {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

fn escape_html_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_html_attr(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn is_html_void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "isindex"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}
