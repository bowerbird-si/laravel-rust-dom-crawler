//! Arena-based immutable DOM tree shared by `Crawler`, XPath evaluation, and forms.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::names::is_xml_name;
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

/// A node in a [`Crawler`](crate::Crawler)'s list: a node of the document, or an attribute of an
/// element.
///
/// XPath queries return attributes as nodes of their own, so a crawler can list them:
/// `evaluate("//a/@href")` gives one attribute node per link. PHP's crawler holds them as `DOMAttr`
/// nodes. A crawler never lists a namespace node: PHP's crawler gives none for the nodes of the
/// `namespace` axis, and neither does this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CrawlerNode {
    /// An element, text, comment or other node of the document.
    Node(NodeId),
    /// The attribute at `index` of the element `owner`.
    Attribute {
        /// The element that owns the attribute.
        owner: NodeId,
        /// The attribute's position among its owner's attributes.
        index: usize,
    },
    /// The namespace node at `index` of the [`Document::namespaces_in_scope`] list of the element
    /// `owner`: one of the XPath `namespace` axis, which only an expression being evaluated sees.
    Namespace {
        /// The element whose namespace it is.
        owner: NodeId,
        /// Its place among the namespaces in scope on the owner.
        index: usize,
    },
}

impl CrawlerNode {
    /// The document node, when this is one and not an attribute.
    #[must_use]
    pub const fn node_id(self) -> Option<NodeId> {
        match self {
            Self::Node(id) => Some(id),
            Self::Attribute { .. } | Self::Namespace { .. } => None,
        }
    }

    /// The element this is, when it is an element node.
    #[must_use]
    pub fn element(self, doc: &Document) -> Option<&ElementData> {
        match self {
            Self::Node(id) => doc.element(id),
            Self::Attribute { .. } | Self::Namespace { .. } => None,
        }
    }

    /// The attribute this is, when it is an attribute node.
    #[must_use]
    pub fn attribute(self, doc: &Document) -> Option<&Attr> {
        match self {
            Self::Node(_) | Self::Namespace { .. } => None,
            Self::Attribute { owner, index } => doc.element(owner).and_then(|el| el.attrs.get(index)),
        }
    }

    /// The namespace node this is, when it is one: its prefix (`None` for the default namespace)
    /// and its URI.
    #[must_use]
    pub fn namespace(self, doc: &Document) -> Option<(Option<&str>, &str)> {
        match self {
            Self::Node(_) | Self::Attribute { .. } => None,
            Self::Namespace { owner, index } => doc.namespaces_in_scope(owner).get(index).copied(),
        }
    }

    /// The DOM `nodeName`: `#text`, `#comment`, the tag name, or the attribute's qualified name.
    #[must_use]
    pub fn node_name(self, doc: &Document) -> &str {
        match self {
            Self::Node(id) => doc.node_name(id),
            Self::Attribute { owner, index } => doc
                .element(owner)
                .and_then(|el| el.attrs.get(index))
                .map_or("", |attr| attr.name.as_str()),
            Self::Namespace { .. } => self.namespace(doc).map_or("", |(prefix, _)| prefix.unwrap_or("")),
        }
    }

    /// The `nodeValue`: the text content of a node, or the value of an attribute.
    #[must_use]
    pub fn value(self, doc: &Document) -> String {
        match self {
            Self::Node(id) => doc.text_content(id),
            Self::Attribute { owner, index } => doc
                .element(owner)
                .and_then(|el| el.attrs.get(index))
                .map_or_else(String::new, |attr| attr.value.clone()),
            Self::Namespace { .. } => self
                .namespace(doc)
                .map_or_else(String::new, |(_, uri)| uri.to_owned()),
        }
    }
}

/// The namespace of the `xml` prefix, which an XML document and `DOMDocument::setAttribute()` bind
/// without a declaration.
pub(crate) const XML_NAMESPACE_URI: &str = "http://www.w3.org/XML/1998/namespace";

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
    /// Returns whether this element has an attribute with the given qualified name, as PHP's
    /// `DOMElement::hasAttribute()` sees it.
    #[must_use]
    pub fn has_attr(&self, name: &str) -> bool {
        self.get_attr(name).is_some()
    }

    /// Returns the value of the attribute with the given qualified name, if present.
    ///
    /// This is what PHP's `DOMElement::getAttribute()` returns, which answers for namespace
    /// declarations too: `xmlns` gives the URI of a default namespace declared on this element,
    /// and `xmlns:prefix` the URI declared under that prefix. The XPath attribute axis does not
    /// see declarations; in an HTML document `xmlns:prefix` is an ordinary attribute there.
    #[must_use]
    pub fn get_attr(&self, name: &str) -> Option<&str> {
        let declared = match name {
            "xmlns" => Some(None),
            _ => name.strip_prefix("xmlns:").map(Some),
        };
        if let Some(prefix) = declared {
            return self
                .ns_decls
                .iter()
                .find(|(declared, _)| declared.as_deref() == prefix)
                .map(|(_, uri)| uri.as_str());
        }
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
    /// Whether `outer_html()` writes characters beyond ASCII as `&#xHH;`: libxml2 does so for an
    /// XML document whose declaration names no encoding.
    numeric_char_refs: bool,
    /// For each element that declares more than [`MANY_NAMESPACES`] namespaces, what it declares
    /// for each of its prefixes: a lookup then does not read them all. What an element declares
    /// after it was allocated is read from the element again.
    declared_namespaces: HashMap<NodeId, DeclaredNamespaces>,
    /// The first `legend` element of each element that has one, as the tree is linked and
    /// unlinked: where the `disabled` of a fieldset ends.
    first_legends: HashMap<NodeId, NodeId>,
    /// The first element in document order for each `xml:id` value, from `finalize`: XPath's
    /// `id()` then does not read the document for every id it is given. The document does not
    /// change after it was read.
    xml_ids: HashMap<String, NodeId>,
}

/// How many namespaces an element declares before the document keeps them as a map for it too.
pub(crate) const MANY_NAMESPACES: usize = 8;

/// What an element that declares many namespaces declares, for lookups by a prefix without
/// reading them all: the first declaration of a prefix wins, as in the element.
#[derive(Debug, Clone)]
struct DeclaredNamespaces {
    prefixed: HashMap<String, String>,
    default: Option<String>,
}

impl DeclaredNamespaces {
    fn of(declarations: &[(Option<String>, String)]) -> Self {
        let mut declared = Self {
            prefixed: HashMap::with_capacity(declarations.len()),
            default: None,
        };
        for (prefix, uri) in declarations {
            match prefix {
                Some(prefix) => {
                    declared
                        .prefixed
                        .entry(prefix.clone())
                        .or_insert_with(|| uri.clone());
                }
                None => {
                    declared.default.get_or_insert_with(|| uri.clone());
                }
            }
        }
        declared
    }

    fn get(&self, prefix: Option<&str>) -> Option<&str> {
        match prefix {
            Some(prefix) => self.prefixed.get(prefix).map(String::as_str),
            None => self.default.as_deref(),
        }
    }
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
            numeric_char_refs: false,
            declared_namespaces: HashMap::new(),
            first_legends: HashMap::new(),
            xml_ids: HashMap::new(),
        }
    }

    /// Makes `outer_html()` write characters beyond ASCII as `&#xHH;`; see the field.
    pub(crate) fn set_numeric_char_refs(&mut self, yes: bool) {
        self.numeric_char_refs = yes;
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
        if let NodeKind::Element(el) = &kind
            && el.ns_decls.len() > MANY_NAMESPACES
        {
            self.declared_namespaces
                .insert(id, DeclaredNamespaces::of(&el.ns_decls));
        }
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
        self.note_legend(parent, child, None);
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
        let mut before = None;
        if let Some(p) = self.nodes.get_mut(parent.0) {
            if let Some(pos) = p.children.iter().position(|&id| id == sibling) {
                p.children.insert(pos, new_child);
                before = Some(sibling);
            } else {
                p.children.push(new_child);
            }
        }
        self.note_legend(parent, new_child, before);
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
        self.forget_legend(old_parent, node);
    }

    /// Keeps `child`, a `legend` that was linked to `parent`, as the parent's first where it had
    /// none or where `child` was placed right before the one it had (`before`).
    fn note_legend(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        if self.is_legend(child)
            && self
                .first_legends
                .get(&parent)
                .is_none_or(|first| Some(*first) == before)
        {
            self.first_legends.insert(parent, child);
        }
    }

    /// Drops `child`, a `legend` that left `parent`, from the first ones where it was one, and
    /// keeps the parent's next legend.
    fn forget_legend(&mut self, parent: NodeId, child: NodeId) {
        if self.first_legends.get(&parent) != Some(&child) {
            return;
        }
        self.first_legends.remove(&parent);
        let next = self.nodes[parent.0]
            .children
            .iter()
            .copied()
            .find(|&id| self.is_legend(id));
        if let Some(next) = next {
            self.first_legends.insert(parent, next);
        }
    }

    /// Whether `id` is a `legend` element.
    fn is_legend(&self, id: NodeId) -> bool {
        matches!(
            self.nodes.get(id.0).map(|node| &node.kind),
            Some(NodeKind::Element(el)) if el.name == "legend"
        )
    }

    /// The first `legend` element of `parent`, which is where the `disabled` of a fieldset ends.
    pub(crate) fn first_legend(&self, parent: NodeId) -> Option<NodeId> {
        self.first_legends.get(&parent).copied()
    }

    /// Drops what PHP's `DOMDocument` refuses to hold when Symfony copies an HTML5 tree into it
    /// with `createElement()` and `setAttribute()`: an element whose tag name is not an XML name
    /// (with its whole subtree), and an attribute whose name is not.
    pub(crate) fn drop_invalid_names(&mut self) {
        let invalid: Vec<NodeId> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(&node.kind, NodeKind::Element(el) if !is_xml_name(&el.name)))
            .map(|(index, _)| NodeId(index))
            .collect();
        for id in invalid {
            self.detach(id);
        }
        for node in &mut self.nodes {
            if let NodeKind::Element(el) = &mut node.kind {
                el.attrs.retain(|attr| is_xml_name(&attr.name));
            }
        }
    }

    /// Keeps a default `xmlns` declaration only where it changes the default namespace in scope.
    ///
    /// This is what PHP's `DOMElement::setAttribute()` does when Symfony copies an HTML5 tree
    /// into a `DOMDocument`: on an element whose ancestors already declare that URI as the
    /// default namespace, `xmlns="…"` leaves nothing behind, neither a declaration nor an
    /// attribute. A declaration with a prefix is an attribute there and stays.
    pub(crate) fn drop_redeclared_default_namespaces(&mut self) {
        let mut stack: Vec<(NodeId, Option<String>)> = Vec::new();
        stack.extend(
            self.nodes[self.root.0]
                .children
                .iter()
                .rev()
                .map(|&child| (child, None)),
        );
        // The elements a declaration was taken from.
        let mut unindexed: Vec<NodeId> = Vec::new();
        while let Some((id, inherited)) = stack.pop() {
            let Some(node) = self.nodes.get_mut(id.0) else {
                continue;
            };
            let NodeKind::Element(el) = &mut node.kind else {
                continue;
            };
            if let Some(uri) = &inherited {
                let declared = el.ns_decls.len();
                el.ns_decls
                    .retain(|(prefix, declared)| prefix.is_some() || declared != uri);
                if el.ns_decls.len() != declared {
                    // What the element declares changed: it is read from the element again.
                    unindexed.push(id);
                }
            }
            let default = el
                .ns_decls
                .iter()
                .rev()
                .find(|(prefix, _)| prefix.is_none())
                .map(|(_, uri)| uri.clone())
                .or(inherited);
            stack.extend(node.children.iter().rev().map(|&child| (child, default.clone())));
        }
        for id in unindexed {
            self.declared_namespaces.remove(&id);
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
        // What `to` kept as its first legend stays the first; the moved children give it one
        // only where it had none. Only the moved children are read.
        let moved_legend = children.iter().copied().find(|&id| self.is_legend(id));
        if let Some(target) = self.nodes.get_mut(to.0) {
            target.children.extend(children.iter().copied());
        }
        self.first_legends.remove(&from);
        if !self.first_legends.contains_key(&to)
            && let Some(first) = moved_legend
        {
            self.first_legends.insert(to, first);
        }
    }

    /// Sets `doc_element` to the first Element child of `root` and verifies nesting depth.
    pub(crate) fn finalize(&mut self) -> Result<()> {
        self.doc_element = self.nodes[self.root.0]
            .children
            .iter()
            .copied()
            .find(|&id| matches!(self.nodes[id.0].kind, NodeKind::Element(_)));
        self.check_depth(self.limits.max_nesting_depth)?;
        self.index_xml_ids();
        Ok(())
    }

    /// Fills `xml_ids` with the first element in document order for each `xml:id` value. An
    /// empty value matches nothing.
    fn index_xml_ids(&mut self) {
        self.xml_ids.clear();
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(id.0) {
                if let NodeKind::Element(el) = &node.kind
                    && let Some(value) = el.get_attr("xml:id").filter(|value| !value.is_empty())
                {
                    self.xml_ids.entry(value.to_owned()).or_insert(id);
                }
                for &child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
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

    /// Returns the namespaces in scope on the element `id`, as libxml2's `xmlGetNsList()` lists
    /// them for the XPath `namespace` axis: the prefix (`None` for the default namespace) and its
    /// URI. The `xml` prefix comes first; then what the ancestors declare, from the outermost in,
    /// and the element itself last, each one's declarations from the last to the first. A
    /// declaration that takes the place of an earlier one for its prefix moves to the end: with
    /// `xmlns="urn:a" xmlns:b="urn:b"` on a root, the root reads `[xml, b, ""]`, and a child of it
    /// that declares `xmlns:c="urn:c"` reads `[xml, b, "", c]`.
    #[must_use]
    pub fn namespaces_in_scope(&self, id: NodeId) -> Vec<(Option<&str>, &str)> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(at) = current {
            chain.push(at);
            current = self.parent(at);
        }
        // What the last declaration of each prefix says, kept by that prefix's first declaration,
        // and where among the declarations it stands: the list is in that order, as moving a
        // declaration to the end leaves it. Each declaration is read once.
        let mut places: HashMap<Option<&str>, usize> = HashMap::new();
        let mut found: Vec<(Option<&str>, &str)> = Vec::new();
        let mut last: Vec<usize> = Vec::new();
        let mut count = 0usize;
        for &element in chain.iter().rev() {
            let Some(declarations) = self.element(element).map(|el| &el.ns_decls) else {
                continue;
            };
            for (prefix, uri) in declarations.iter().rev() {
                let prefix = prefix.as_deref();
                if prefix == Some("xml") {
                    continue;
                }
                match places.get(&prefix) {
                    Some(&at) => {
                        found[at] = (prefix, uri.as_str());
                        last[at] = count;
                    }
                    None => {
                        places.insert(prefix, found.len());
                        found.push((prefix, uri.as_str()));
                        last.push(count);
                    }
                }
                count += 1;
            }
        }
        let mut list = Vec::with_capacity(count + 1);
        list.push((Some("xml"), XML_NAMESPACE_URI));
        // The place in `found` of what was declared the `place`-th, none where no prefix was.
        let mut by_last = vec![usize::MAX; count];
        for (at, &place) in last.iter().enumerate() {
            by_last[place] = at;
        }
        for at in by_last {
            if at != usize::MAX {
                list.push(found[at]);
            }
        }
        list
    }

    /// Returns the topmost ancestor of `id` (the document root unless detached).
    #[must_use]
    pub fn root_of(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self.parent(id) {
            id = parent;
        }
        id
    }

    /// The class PHP's `get_debug_type()` reports for a node of `id`: `DOMElement`, `DOMText`, ...
    #[must_use]
    pub fn php_node_type(&self, id: NodeId) -> &'static str {
        match self.nodes.get(id.0).map(|n| &n.kind) {
            Some(NodeKind::Document) => "DOMDocument",
            Some(NodeKind::Element(_)) => "DOMElement",
            Some(NodeKind::Text(_)) => "DOMText",
            Some(NodeKind::CData(_)) => "DOMCdataSection",
            Some(NodeKind::Comment(_)) => "DOMComment",
            Some(NodeKind::ProcessingInstruction { .. }) => "DOMProcessingInstruction",
            None => "null",
        }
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

    /// The HTML of an attribute node, as `Crawler::html()` shows it: its value, escaped as text.
    pub(crate) fn attribute_html(&self, owner: NodeId, index: usize) -> String {
        let mut out = String::new();
        if let Some(attr) = self.element(owner).and_then(|el| el.attrs.get(index)) {
            escape_text(&attr.value, self.numeric_char_refs, &mut out);
        }
        out
    }

    /// The outer HTML of an attribute node, as `Crawler::outerHtml()` shows it: a space, the
    /// qualified name and the quoted value.
    pub(crate) fn attribute_outer_html(&self, owner: NodeId, index: usize) -> String {
        match self.element(owner).and_then(|el| el.attrs.get(index)) {
            Some(attr) => {
                let mut out = format!(" {}", attr.name);
                if !is_boolean_attribute(&attr.name) {
                    let is_url = self
                        .element(owner)
                        .is_some_and(|el| is_url_attribute(&attr.name, &el.name));
                    write_attribute_value(&attr.value, is_url, self.numeric_char_refs, &mut out);
                }
                out
            }
            None => String::new(),
        }
    }

    /// The HTML of a namespace node, as `Crawler::html()` shows it: its URI, escaped as text.
    pub(crate) fn namespace_html(&self, owner: NodeId, index: usize) -> String {
        let mut out = String::new();
        if let Some((_, uri)) = self.namespaces_in_scope(owner).get(index) {
            escape_text(uri, self.numeric_char_refs, &mut out);
        }
        out
    }

    /// The outer HTML of a namespace node, as `Crawler::outerHtml()` shows it: its declaration.
    pub(crate) fn namespace_outer_html(&self, owner: NodeId, index: usize) -> String {
        match self.namespaces_in_scope(owner).get(index) {
            Some((prefix, uri)) => {
                let mut out = String::from(" xmlns");
                if let Some(prefix) = prefix {
                    out.push(':');
                    out.push_str(prefix);
                }
                write_attribute_value(uri, false, self.numeric_char_refs, &mut out);
                out
            }
            None => String::new(),
        }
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

    /// Writes `id` as libxml2's `htmlNodeDumpFormatOutput()` writes it for `DOMDocument::saveHTML()`.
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
                            // The text of a script or style element is written as it is.
                            let parent_is_raw = node.parent.and_then(|p| self.element(p)).is_some_and(|el| {
                                el.name.eq_ignore_ascii_case("script")
                                    || el.name.eq_ignore_ascii_case("style")
                            });
                            if parent_is_raw {
                                out.push_str(t);
                            } else {
                                escape_text(t, self.numeric_char_refs, out);
                            }
                        }
                        NodeKind::CData(t) => out.push_str(t),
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
                            out.push('>');
                        }
                        NodeKind::Element(el) => {
                            out.push('<');
                            out.push_str(&el.name);
                            for (prefix, uri) in &el.ns_decls {
                                out.push_str(" xmlns");
                                if let Some(prefix) = prefix {
                                    out.push(':');
                                    out.push_str(prefix);
                                }
                                write_quoted(uri, self.is_html, out);
                            }
                            for attr in &el.attrs {
                                out.push(' ');
                                out.push_str(&attr.name);
                                if is_boolean_attribute(&attr.name) {
                                    continue;
                                }
                                let is_url = is_url_attribute(&attr.name, &el.name);
                                write_attribute_value(&attr.value, is_url, self.numeric_char_refs, out);
                            }
                            out.push('>');
                            // A void element has no end tag, and an empty `li` loses its own.
                            let has_end_tag = !is_void_element(&el.name)
                                && !(node.children.is_empty() && el.name.eq_ignore_ascii_case("li"));
                            if has_end_tag {
                                stack.push(Action::Close(&el.name));
                            }
                            for &child in node.children.iter().rev() {
                                stack.push(Action::Enter(child));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Finds the first element in document order with `name` attribute equal to `value`.
    ///
    /// An empty value matches nothing.
    #[must_use]
    fn get_element_by_attribute(&self, name: &str, value: &str) -> Option<NodeId> {
        if value.is_empty() {
            return None;
        }
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(id.0) {
                if let NodeKind::Element(el) = &node.kind
                    && el.get_attr(name) == Some(value)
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

    /// Finds the first element in document order whose `id` attribute is `target_id`, as PHP's
    /// `DOMDocument::getElementById()` does when no attribute is declared as an ID.
    #[must_use]
    pub fn get_element_by_id(&self, target_id: &str) -> Option<NodeId> {
        self.get_element_by_attribute("id", target_id)
    }

    /// Finds the first element in document order whose `xml:id` attribute is `target_id`: the only
    /// attribute libxml2 treats as an ID in documents without a DTD, so the only one XPath's
    /// `id()` can find.
    #[must_use]
    pub fn get_element_by_xml_id(&self, target_id: &str) -> Option<NodeId> {
        self.xml_ids.get(target_id).copied()
    }

    /// Looks up the namespace URI in scope for `prefix` on `node` or its ancestors.
    #[must_use]
    pub fn lookup_namespace_uri(&self, mut id: NodeId, prefix: &str) -> Option<String> {
        loop {
            let node = self.nodes.get(id.0)?;
            if let NodeKind::Element(el) = &node.kind {
                if let Some(uri) = self.own_namespace(id, Some(prefix)).filter(|uri| !uri.is_empty()) {
                    return Some(uri.to_owned());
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

    /// What the element `id` declares for `prefix`: its first declaration of it. An element that
    /// declares many is read from the map the document keeps for it.
    pub(crate) fn own_namespace(&self, id: NodeId, prefix: Option<&str>) -> Option<&str> {
        if let Some(declared) = self.declared_namespaces.get(&id) {
            return declared.get(prefix);
        }
        let el = self.element(id)?;
        el.ns_decls
            .iter()
            .find(|(declared, _)| declared.as_deref() == prefix)
            .map(|(_, uri)| uri.as_str())
    }

    /// What the namespaces in scope on `id` bind `prefix` to: the nearest declaration of it,
    /// the element's own first. An empty URI is one too, as `xmlns=""` ends a default namespace.
    pub(crate) fn namespace_in_scope_on(&self, id: NodeId, prefix: Option<&str>) -> Option<&str> {
        let mut at = Some(id);
        while let Some(id) = at {
            if let Some(uri) = self.own_namespace(id, prefix) {
                return Some(uri);
            }
            at = self.nodes[id.0].parent;
        }
        None
    }

    /// Forgets the map of what the element `id` declares: what it declares changed, and is read
    /// from the element again.
    pub(crate) fn forget_declared_namespaces(&mut self, id: NodeId) {
        self.declared_namespaces.remove(&id);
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

/// The element names libxml2's HTML 4.0 table declares without an end tag.
const VOID_ELEMENTS: [&str; 13] = [
    "area", "base", "basefont", "br", "col", "frame", "hr", "img", "input", "isindex", "link", "meta",
    "param",
];

/// The attribute names `htmlIsBooleanAttr()` knows: libxml2 writes them without a value.
const BOOLEAN_ATTRIBUTES: [&str; 13] = [
    "checked", "compact", "declare", "defer", "disabled", "ismap", "multiple", "nohref", "noresize",
    "noshade", "nowrap", "readonly", "selected",
];

fn is_void_element(name: &str) -> bool {
    VOID_ELEMENTS.iter().any(|void| name.eq_ignore_ascii_case(void))
}

fn is_boolean_attribute(name: &str) -> bool {
    BOOLEAN_ATTRIBUTES
        .iter()
        .any(|boolean| name.eq_ignore_ascii_case(boolean))
}

/// Whether libxml2 percent-escapes the value of this attribute of `element` as a URI: that of
/// `href`, `src` and `action`, and the `name` of an `a` element.
fn is_url_attribute(name: &str, element: &str) -> bool {
    ["href", "src", "action"]
        .iter()
        .any(|url| name.eq_ignore_ascii_case(url))
        || (element.eq_ignore_ascii_case("a") && name.eq_ignore_ascii_case("name"))
}

/// `=` and `value` in quotes, as PHP writes the URI of a namespace declaration: `saveHTML()`
/// writes the URI as it is, `saveXML()` escapes `&`, as `&#38;`. As for an attribute value, one
/// with double quotes but no single quote goes in single quotes.
fn write_quoted(value: &str, is_html: bool, out: &mut String) {
    let quote = if value.contains('"') && !value.contains('\'') {
        '\''
    } else {
        '"'
    };
    out.push('=');
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '&' if !is_html => out.push_str("&#38;"),
            '"' if quote == '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out.push(quote);
}

/// `=` and `value` in quotes, as libxml2's `htmlAttrDumpOutput()` writes an attribute value.
///
/// `<`, `>` and `&` become entities, a carriage return `&#13;`, and a C0 control character other
/// than tab, line feed and carriage return nothing. A value with double quotes but
/// no single quote goes in single quotes, so its double quotes stay as they are; any other value
/// goes in double quotes, with `&quot;`. A URI attribute loses its leading blanks and is
/// percent-escaped like a URI, characters beyond ASCII included unless `numeric_char_refs` makes
/// them `&#xHH;`; as that takes care of its double quotes, it always goes in double quotes.
fn write_attribute_value(mut value: &str, is_url: bool, numeric_char_refs: bool, out: &mut String) {
    let quote = if !is_url && value.contains('"') && !value.contains('\'') {
        '\''
    } else {
        '"'
    };
    out.push('=');
    out.push(quote);
    if is_url {
        value = value.trim_start_matches([' ', '\t', '\n', '\r']);
    }
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            _ if is_dropped_control(ch) => {}
            _ if !ch.is_ascii() && numeric_char_refs => push_char_ref(ch, out),
            _ if is_url && is_uri_escaped(ch) => percent_encode(ch, out),
            '"' if quote == '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out.push(quote);
}

/// Whether libxml2's `xmlEncodeEntitiesInternal()` leaves `ch` out of what it writes: a C0
/// control character other than the tab, the line feed and the carriage return. The content of
/// `script` and `style` elements is written as it is, and keeps them.
fn is_dropped_control(ch: char) -> bool {
    matches!(ch, '\x01'..='\x08' | '\x0B' | '\x0C' | '\x0E'..='\x1F')
}

/// Whether `xmlURIEscapeStr()` percent-escapes `ch` in a URI attribute: blanks and other controls,
/// the characters that have no place in a URI, and everything beyond ASCII.
fn is_uri_escaped(ch: char) -> bool {
    ch.is_control()
        || !ch.is_ascii()
        || matches!(
            ch,
            ' ' | '"' | '$' | '[' | '\\' | ']' | '^' | '`' | '{' | '|' | '}'
        )
}

/// The hexadecimal digits libxml2 writes: uppercase.
const HEX_DIGITS: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'A', 'B', 'C', 'D', 'E', 'F',
];

fn percent_encode(ch: char, out: &mut String) {
    let mut buffer = [0u8; 4];
    for byte in ch.encode_utf8(&mut buffer).bytes() {
        out.push('%');
        out.push(HEX_DIGITS[usize::from(byte >> 4)]);
        out.push(HEX_DIGITS[usize::from(byte & 0xF)]);
    }
}

/// `&#xHH;` for a character, without leading zeros.
fn push_char_ref(ch: char, out: &mut String) {
    let mut digits = [HEX_DIGITS[0]; 6];
    let mut value = u32::from(ch);
    let mut count = 0;
    while value > 0 {
        digits[count] = HEX_DIGITS[(value & 0xF) as usize];
        count += 1;
        value >>= 4;
    }
    out.push_str("&#x");
    for &digit in digits[..count].iter().rev() {
        out.push(digit);
    }
    out.push(';');
}

/// Text as libxml2's `xmlEncodeEntitiesInternal()` escapes it: `<`, `>` and `&` as entities, a
/// carriage return as `&#13;`, a C0 control character other than tab, line feed and carriage
/// return left out, and characters beyond ASCII as `&#xHH;` when `numeric_char_refs`.
fn escape_text(text: &str, numeric_char_refs: bool, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            _ if is_dropped_control(ch) => {}
            _ if !ch.is_ascii() && numeric_char_refs => push_char_ref(ch, out),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Document, NodeId, NodeKind, XML_NAMESPACE_URI};
    use crate::dom::html::parse_html_str;
    use crate::dom::xml::parse_xml;
    use crate::limits::Limits;

    fn element_named(doc: &Document, local_name: &str) -> NodeId {
        doc.nodes
            .iter()
            .enumerate()
            .find(|(_, node)| matches!(&node.kind, NodeKind::Element(element) if element.local_name == local_name))
            .map(|(index, _)| NodeId(index))
            .expect("the element is in the document")
    }

    fn namespaces(doc: &Document, local_name: &str) -> Vec<(Option<String>, String)> {
        doc.namespaces_in_scope(element_named(doc, local_name))
            .into_iter()
            .map(|(prefix, uri)| (prefix.map(str::to_owned), uri.to_owned()))
            .collect()
    }

    /// The order of libxml2's `xmlGetNsList()`, which PHP's `namespace` axis shows: `xml` first,
    /// each ancestor's declarations from the last to the first, and a redeclared prefix last.
    #[test]
    fn namespaces_in_scope_as_libxml2_lists_them() {
        let doc = parse_xml(
            "<r xmlns=\"urn:d\" xmlns:q=\"urn:q\"><a xmlns:z=\"urn:z\" xmlns:q=\"urn:q2\" xmlns=\"urn:d2\"/><b xmlns=\"\"><c xmlns:h=\"urn:h\"/></b></r>",
            &Limits::new(),
        )
        .expect("the XML parses");
        let xml = (Some("xml".to_owned()), XML_NAMESPACE_URI.to_owned());
        let q = |uri: &str| (Some("q".to_owned()), uri.to_owned());
        let default = |uri: &str| (None, uri.to_owned());
        assert_eq!(namespaces(&doc, "r"), [xml.clone(), q("urn:q"), default("urn:d")]);
        // Each of the element's declarations takes the earlier one's prefix and moves to the end.
        assert_eq!(
            namespaces(&doc, "a"),
            [
                xml.clone(),
                default("urn:d2"),
                q("urn:q2"),
                (Some("z".to_owned()), "urn:z".to_owned()),
            ]
        );
        // The empty default namespace of `b` takes the outer one's place, after `q`.
        assert_eq!(
            namespaces(&doc, "c"),
            [
                xml,
                q("urn:q"),
                default(""),
                (Some("h".to_owned()), "urn:h".to_owned())
            ]
        );
    }

    /// In an HTML document only a default `xmlns` attribute declares a namespace, as PHP's
    /// `DOMElement::setAttribute()` takes it: a declaration with a prefix stays an attribute.
    #[test]
    fn namespaces_in_scope_of_html_elements() {
        let doc = parse_html_str(
            "<div xmlns=\"urn:d\" xmlns:b=\"urn:b\"><p xmlns=\"urn:p\"></p><q></q></div>",
            &Limits::new(),
        )
        .expect("the HTML parses");
        let xml = (Some("xml".to_owned()), XML_NAMESPACE_URI.to_owned());
        let default = |uri: &str| (None, uri.to_owned());
        assert_eq!(namespaces(&doc, "div"), [xml.clone(), default("urn:d")]);
        assert_eq!(namespaces(&doc, "p"), [xml.clone(), default("urn:p")]);
        // `q` has the default namespace of its parent in scope.
        assert_eq!(namespaces(&doc, "q"), [xml, default("urn:d")]);
    }

    /// A default `xmlns` whose URI is already the default namespace in scope leaves nothing on
    /// the element: PHP's `setAttribute()` declares a namespace only once per scope.
    #[test]
    fn default_xmlns_declared_in_scope_again_is_dropped() {
        let doc = parse_html_str(
            "<div xmlns=\"urn:d\"><p xmlns=\"urn:d\"></p><q xmlns=\"urn:q\"><b xmlns=\"urn:d\"></b><i xmlns=\"urn:q\"></i></q></div><r xmlns=\"urn:d\"></r>",
            &Limits::new(),
        )
        .expect("the HTML parses");
        let xml = (Some("xml".to_owned()), XML_NAMESPACE_URI.to_owned());
        let default = |uri: &str| (None, uri.to_owned());
        assert_eq!(namespaces(&doc, "p"), [xml.clone(), default("urn:d")]);
        assert_eq!(namespaces(&doc, "b"), [xml.clone(), default("urn:d")]);
        assert_eq!(namespaces(&doc, "i"), [xml.clone(), default("urn:q")]);
        assert_eq!(namespaces(&doc, "r"), [xml, default("urn:d")]);
        assert_eq!(
            doc.outer_html(doc.root),
            "<html><head></head><body><div xmlns=\"urn:d\"><p></p><q xmlns=\"urn:q\"><b xmlns=\"urn:d\"></b><i></i></q></div><r xmlns=\"urn:d\"></r></body></html>"
        );
        assert_eq!(
            doc.element(element_named(&doc, "p"))
                .and_then(|el| el.get_attr("xmlns")),
            None
        );
        assert_eq!(
            doc.element(element_named(&doc, "b"))
                .and_then(|el| el.get_attr("xmlns")),
            Some("urn:d")
        );
    }

    /// `htmlAttrDumpOutput()` puts an attribute value with double quotes and no single quote in
    /// single quotes; as a URI attribute has its double quotes percent-escaped first, it always
    /// goes in double quotes.
    #[test]
    fn attribute_values_in_double_quotes_unless_they_hold_one() {
        let doc = parse_html_str(
            "<body><a href='a\"b'></a><p title='a\"b'></p><p title=\"a'b\"></p><p title=\"a&quot;b'c\"></p><a href=\"a'b\"></a></body>",
            &Limits::new(),
        )
        .expect("the HTML parses");
        let body = doc.node(element_named(&doc, "body")).expect("the body");
        let serialized: Vec<String> = body.children.iter().map(|&id| doc.outer_html(id)).collect();
        assert_eq!(
            serialized,
            [
                "<a href=\"a%22b\"></a>",
                "<p title='a\"b'></p>",
                "<p title=\"a'b\"></p>",
                "<p title=\"a&quot;b'c\"></p>",
                "<a href=\"a'b\"></a>",
            ]
        );
    }
}
