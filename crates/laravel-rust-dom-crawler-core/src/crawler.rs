//! DOM crawler matching `Symfony\Component\DomCrawler\Crawler` (v8.2.1, MIT).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::css_selector::{CssSelectorConverter, xpath_literal as css_xpath_literal};
use crate::dom::html::{detect_charset, parse_html_bytes, parse_html_str};
use crate::dom::xml::parse_xml;
use crate::dom::{Document, NodeId, NodeKind, normalize_whitespace};
use crate::error::{Error, Result};
use crate::form::{Form, InputValue};
use crate::image::Image;
use crate::limits::Limits;
use crate::link::Link;
use crate::uri::UriResolver;
use crate::xpath::{XPathValue, evaluate, find_namespace_prefixes, parse_xpath, relativize_xpath};

/// Scalar value returned by [`Crawler::evaluate`] when an XPath expression does not yield nodes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ScalarValue {
    /// String result.
    String(String),
    /// Floating-point numeric result (XPath 1.0 number).
    Number(f64),
    /// Boolean result.
    Boolean(bool),
}

/// Output of [`Crawler::evaluate`]: either a sub-crawler of matched nodes or scalar values (one
/// per context node in the crawler).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum EvalResult {
    /// Matched DOM nodes wrapped in a new [`Crawler`].
    Nodes(Box<Crawler>),
    /// Evaluated scalar values, one per context node in the current selection.
    Scalars(Vec<ScalarValue>),
}

/// Crawls and queries a list of DOM nodes in an HTML or XML document.
///
/// Mirrors `Symfony\Component\DomCrawler\Crawler`.
#[derive(Debug, Clone)]
pub struct Crawler {
    document: Option<Arc<Document>>,
    nodes: Vec<NodeId>,
    node_ids: HashSet<NodeId>,
    uri: Option<String>,
    base_href: Option<String>,
    is_html: bool,
    default_namespace_prefix: String,
    namespaces: HashMap<String, String>,
    limits: Limits,
}

impl Default for Crawler {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl Crawler {
    /// Creates an empty `Crawler` with optional current URI and base href.
    ///
    /// Mirrors `new Crawler(null, $uri, $baseHref)`.
    #[must_use]
    pub fn new(uri: Option<&str>, base_href: Option<&str>) -> Self {
        let uri_owned = uri.map(ToOwned::to_owned);
        let base = base_href
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| uri_owned.clone());
        Self {
            document: None,
            nodes: Vec::new(),
            node_ids: HashSet::new(),
            uri: uri_owned,
            base_href: base,
            is_html: true,
            default_namespace_prefix: "default".to_owned(),
            namespaces: HashMap::new(),
            limits: Limits::default(),
        }
    }

    /// Configures custom safety [`Limits`] on this crawler.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Creates a `Crawler` from HTML content with optional URI and base href.
    ///
    /// Mirrors `new Crawler($html, $uri, $baseHref)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if the document exceeds configured limits.
    pub fn from_html(html: &str, uri: Option<&str>, base_href: Option<&str>) -> Result<Self> {
        let mut crawler = Self::new(uri, base_href);
        crawler.add_html_content(html, "UTF-8")?;
        Ok(crawler)
    }

    /// Creates a `Crawler` from XML content with optional URI and base href.
    ///
    /// Security: DTD declarations and external entities are always forbidden.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`] on malformed XML, DTDs, or limit
    /// violations.
    pub fn from_xml(xml: &str, uri: Option<&str>, base_href: Option<&str>) -> Result<Self> {
        let mut crawler = Self::new(uri, base_href);
        crawler.add_xml_content(xml)?;
        Ok(crawler)
    }

    /// Creates a `Crawler` from raw HTML or XML content, auto-detecting the type when `content_type`
    /// is `None`.
    ///
    /// Mirrors `Crawler::addContent($content, $type)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`] on invalid XML or limit violations.
    pub fn from_content(
        content: &str,
        content_type: Option<&str>,
        uri: Option<&str>,
        base_href: Option<&str>,
    ) -> Result<Self> {
        let mut crawler = Self::new(uri, base_href);
        crawler.add_content(content, content_type)?;
        Ok(crawler)
    }

    /// Creates a `Crawler` from raw HTML/XML bytes with charset sniffing (`<meta charset>` /
    /// UTF-8 / ISO-8859-1 fallback).
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`] on invalid XML or limit violations.
    pub fn from_bytes(
        bytes: &[u8],
        content_type: Option<&str>,
        uri: Option<&str>,
        base_href: Option<&str>,
    ) -> Result<Self> {
        let mut crawler = Self::new(uri, base_href);
        crawler.add_content_bytes(bytes, content_type)?;
        Ok(crawler)
    }

    /// Returns the current page URI, if set.
    ///
    /// Mirrors `Crawler::getUri()`.
    #[must_use]
    pub fn uri(&self) -> Option<&str> {
        self.uri.as_deref()
    }

    /// Returns the effective base href (including any `<base href>` discovered in HTML).
    ///
    /// Mirrors `Crawler::getBaseHref()`.
    #[must_use]
    pub fn base_href(&self) -> Option<&str> {
        self.base_href.as_deref()
    }

    /// Returns the owning [`Document`], if initialized.
    #[must_use]
    pub fn document(&self) -> Option<&Arc<Document>> {
        self.document.as_ref()
    }

    /// Returns whether this crawler treats the document as HTML (`true`) or XML (`false`).
    #[must_use]
    pub const fn is_html(&self) -> bool {
        self.is_html
    }

    /// Removes all nodes and resets the document reference.
    ///
    /// Mirrors `Crawler::clear()`.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.node_ids.clear();
        self.document = None;
    }

    /// Returns the number of nodes in the current selection.
    ///
    /// Mirrors `Crawler::count()`.
    #[must_use]
    pub fn count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns whether the current node selection is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Returns the [`NodeId`] at `position`, or `None` if out of bounds.
    ///
    /// Mirrors `Crawler::getNode($position)`.
    #[must_use]
    pub fn node(&self, position: usize) -> Option<NodeId> {
        self.nodes.get(position).copied()
    }

    /// Returns all selected [`NodeId`] handles in order.
    #[must_use]
    pub fn nodes(&self) -> &[NodeId] {
        &self.nodes
    }

    /// Returns an iterator over the selected [`NodeId`] handles.
    ///
    /// Mirrors `Crawler::getIterator()`.
    pub fn iter(&self) -> std::slice::Iter<'_, NodeId> {
        self.nodes.iter()
    }

    /// Adds HTML or XML content, auto-detecting XML vs HTML when `content_type` is `None` and
    /// ignoring non-HTML/XML content types (e.g. `text/plain`).
    ///
    /// Mirrors `Crawler::addContent($content, $type)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`].
    pub fn add_content(&mut self, content: &str, content_type: Option<&str>) -> Result<()> {
        self.add_content_bytes(content.as_bytes(), content_type)
    }

    /// Adds raw HTML or XML bytes with automatic `<meta charset>` and UTF-8 / ISO-8859-1 sniffing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`].
    pub fn add_content_bytes(&mut self, bytes: &[u8], content_type: Option<&str>) -> Result<()> {
        let effective_type = match content_type {
            Some(t) if !t.is_empty() => t,
            _ => {
                if bytes.starts_with(b"<?xml") {
                    "application/xml"
                } else {
                    "text/html"
                }
            }
        };

        let lower_type = effective_type.to_ascii_lowercase();
        let is_xml = lower_type.contains("xml");
        let is_html = lower_type.contains("html");
        if !is_xml && !is_html {
            return Ok(());
        }

        let charset = detect_charset(bytes);
        if is_xml && !lower_type.contains("html") {
            let xml_str = String::from_utf8_lossy(bytes);
            self.add_xml_content(&xml_str)
        } else {
            self.add_html_bytes(bytes, &charset)
        }
    }

    /// Adds HTML content to the crawler and resolves any `<base href>` tag.
    ///
    /// Mirrors `Crawler::addHtmlContent($content, $charset)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if limits are exceeded.
    pub fn add_html_content(&mut self, content: &str, charset: &str) -> Result<()> {
        let doc = if charset.eq_ignore_ascii_case("utf-8") || charset.eq_ignore_ascii_case("utf8") {
            parse_html_str(content, &self.limits)?
        } else {
            parse_html_bytes(content.as_bytes(), charset, &self.limits)?
        };
        self.attach_html_document(doc)
    }

    /// Adds raw HTML bytes decoded with `charset` and resolves any `<base href>` tag.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if limits are exceeded.
    pub fn add_html_bytes(&mut self, bytes: &[u8], charset: &str) -> Result<()> {
        let doc = parse_html_bytes(bytes, charset, &self.limits)?;
        self.attach_html_document(doc)
    }

    fn attach_html_document(&mut self, doc: Arc<Document>) -> Result<()> {
        self.add_document(doc)?;
        self.is_html = true;

        // Resolve first `<base href="...">` against existing `base_href`, matching Symfony.
        if let Ok(base_crawler) = self.filter_relative_xpath("descendant-or-self::base")
            && let Some(first_base) = base_crawler.nodes.first().copied()
            && let Some(doc_ref) = &self.document
            && let Some(href) = doc_ref.element(first_base).and_then(|e| e.get_attr("href"))
            && !href.is_empty()
        {
            if let Some(current_base) = &self.base_href {
                if let Ok(resolved) = UriResolver::resolve(href, Some(current_base)) {
                    self.base_href = Some(resolved);
                }
            } else {
                self.base_href = Some(href.to_owned());
            }
        }
        Ok(())
    }

    /// Adds XML content to the crawler with DTD and external entities disabled.
    ///
    /// Mirrors `Crawler::addXmlContent($content, $charset, $options)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XmlParse`] or [`Error::LimitExceeded`].
    pub fn add_xml_content(&mut self, content: &str) -> Result<()> {
        let doc = parse_xml(content, &self.limits)?;
        self.add_document(doc)?;
        self.is_html = false;
        Ok(())
    }

    /// Attaches a [`Document`]'s root element to this crawler.
    ///
    /// Mirrors `Crawler::addDocument($dom)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CrossDocumentNode`] if this crawler already holds nodes from a different
    /// document.
    pub fn add_document(&mut self, doc: Arc<Document>) -> Result<()> {
        if let Some(doc_el) = doc.document_element() {
            self.add_node(doc, doc_el)?;
        } else if self.document.is_none() {
            self.document = Some(doc);
        }
        Ok(())
    }

    /// Attaches a single node from `doc`, deduplicating already-present nodes and rejecting nodes
    /// from another document.
    ///
    /// Mirrors `Crawler::addNode($node)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CrossDocumentNode`] if `doc` differs from the crawler's existing document.
    pub fn add_node(&mut self, doc: Arc<Document>, node: NodeId) -> Result<()> {
        let target = if matches!(doc.node(node).map(|n| &n.kind), Some(NodeKind::Document)) {
            match doc.document_element() {
                Some(el) => el,
                None => return Ok(()),
            }
        } else {
            node
        };

        if let Some(existing) = &self.document {
            if existing.id() != doc.id() {
                return Err(Error::CrossDocumentNode);
            }
        } else {
            self.document = Some(doc);
        }

        if self.node_ids.insert(target) {
            self.nodes.push(target);
        }
        Ok(())
    }

    /// Attaches multiple nodes from `doc`.
    ///
    /// Mirrors `Crawler::addNodes($nodes)` / `Crawler::addNodeList($nodes)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CrossDocumentNode`] if `doc` differs from the crawler's existing document.
    pub fn add_nodes(&mut self, doc: Arc<Document>, nodes: impl IntoIterator<Item = NodeId>) -> Result<()> {
        for n in nodes {
            self.add_node(Arc::clone(&doc), n)?;
        }
        Ok(())
    }

    /// Sets the default namespace prefix used for default-namespaced XML elements in XPath/CSS
    /// queries (default: `"default"`).
    ///
    /// Mirrors `Crawler::setDefaultNamespacePrefix($prefix)`.
    pub fn set_default_namespace_prefix(&mut self, prefix: impl Into<String>) {
        self.default_namespace_prefix = prefix.into();
    }

    /// Registers a namespace prefix for XPath queries.
    ///
    /// Mirrors `Crawler::registerNamespace($prefix, $namespace)`.
    pub fn register_namespace(&mut self, prefix: impl Into<String>, namespace: impl Into<String>) {
        self.namespaces.insert(prefix.into(), namespace.into());
    }

    /// Escapes a string as an XPath 1.0 literal (`'...'`, `"..."`, or `concat(...)`).
    ///
    /// Mirrors `Crawler::xpathLiteral($s)`.
    #[must_use]
    pub fn xpath_literal(s: &str) -> String {
        css_xpath_literal(s)
    }

    /// Returns a sub-crawler containing the node at `position`, or an empty crawler if out of
    /// bounds.
    ///
    /// Mirrors `Crawler::eq($position)`.
    #[must_use]
    pub fn eq(&self, position: usize) -> Self {
        match self.nodes.get(position).copied() {
            Some(n) => self.sub_crawler(vec![n]),
            None => self.sub_crawler(Vec::new()),
        }
    }

    /// Returns a sub-crawler containing the first node, or an empty crawler if empty.
    ///
    /// Mirrors `Crawler::first()`.
    #[must_use]
    pub fn first(&self) -> Self {
        self.eq(0)
    }

    /// Returns a sub-crawler containing the last node, or an empty crawler if empty.
    ///
    /// Mirrors `Crawler::last()`.
    #[must_use]
    pub fn last(&self) -> Self {
        if self.nodes.is_empty() {
            self.sub_crawler(Vec::new())
        } else {
            self.eq(self.nodes.len() - 1)
        }
    }

    /// Slices the node list using PHP `array_slice` offset/length semantics (including negative
    /// offsets and negative lengths).
    ///
    /// Mirrors `Crawler::slice($offset = 0, $length = null)`.
    #[must_use]
    pub fn slice(&self, offset: isize, length: Option<isize>) -> Self {
        let len = self.nodes.len() as isize;
        let start = if offset < 0 {
            (len + offset).max(0) as usize
        } else {
            offset.min(len) as usize
        };
        let end = match length {
            None => self.nodes.len(),
            Some(l) if l < 0 => ((len + l).max(start as isize)) as usize,
            Some(l) => (start as isize + l).min(len) as usize,
        };
        if start >= end {
            self.sub_crawler(Vec::new())
        } else {
            self.sub_crawler(self.nodes[start..end].to_vec())
        }
    }

    /// Maps each node (wrapped in a single-node [`Crawler`]) and its index through `f`.
    ///
    /// Mirrors `Crawler::each($closure)`.
    #[must_use]
    pub fn each<R>(&self, mut f: impl FnMut(Self, usize) -> R) -> Vec<R> {
        let mut out = Vec::with_capacity(self.nodes.len());
        for (i, &node) in self.nodes.iter().enumerate() {
            out.push(f(self.sub_crawler(vec![node]), i));
        }
        out
    }

    /// Filters the node list using a predicate receiving each node wrapped in a [`Crawler`] and
    /// its index.
    ///
    /// Mirrors `Crawler::reduce($closure)`.
    #[must_use]
    pub fn reduce(&self, mut f: impl FnMut(Self, usize) -> bool) -> Self {
        let mut kept = Vec::new();
        for (i, &node) in self.nodes.iter().enumerate() {
            if f(self.sub_crawler(vec![node]), i) {
                kept.push(node);
            }
        }
        self.sub_crawler(kept)
    }

    /// Returns direct element children of the first node, or — when `selector` is `Some` — direct
    /// element children of every selected node matching the CSS selector.
    ///
    /// Mirrors `Crawler::children(?string $selector = null)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if empty, or a CSS/XPath error if `selector` is invalid.
    pub fn children(&self, selector: Option<&str>) -> Result<Self> {
        if self.nodes.is_empty() {
            return Err(Error::EmptyNodeList);
        }
        let Some(doc) = &self.document else {
            return Err(Error::EmptyNodeList);
        };

        if let Some(sel) = selector {
            let parents: HashSet<NodeId> = self.nodes.iter().copied().collect();
            let mut roots: Vec<NodeId> = Vec::new();
            for &n in &self.nodes {
                let r = doc.root_of(n);
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
            let mut matched = Vec::new();
            let mut seen = HashSet::new();
            for r in roots {
                for candidate in self.matching_nodes(sel, r)? {
                    if let Some(p) = doc.parent(candidate)
                        && parents.contains(&p)
                        && seen.insert(candidate)
                    {
                        matched.push(candidate);
                    }
                }
            }
            return Ok(self.sub_crawler(matched));
        }

        let first = self.nodes[0];
        let children = doc
            .node(first)
            .map(|n| {
                n.children
                    .iter()
                    .copied()
                    .filter(|&c| matches!(doc.node(c).map(|cn| &cn.kind), Some(NodeKind::Element(_))))
                    .collect()
            })
            .unwrap_or_default();
        Ok(self.sub_crawler(children))
    }

    /// Returns all element siblings of the first selected node (excluding itself).
    ///
    /// Mirrors `Crawler::siblings()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn siblings(&self) -> Result<Self> {
        let (doc, first) = self.require_first()?;
        let sibs = doc
            .parent(first)
            .and_then(|p| doc.node(p))
            .map(|pnode| {
                pnode
                    .children
                    .iter()
                    .copied()
                    .filter(|&c| {
                        c != first && matches!(doc.node(c).map(|n| &n.kind), Some(NodeKind::Element(_)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(self.sub_crawler(sibs))
    }

    /// Returns all following element siblings of the first selected node.
    ///
    /// Mirrors `Crawler::nextAll()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn next_all(&self) -> Result<Self> {
        let (doc, first) = self.require_first()?;
        let sibs = doc
            .parent(first)
            .and_then(|p| doc.node(p))
            .and_then(|pnode| {
                let pos = pnode.children.iter().position(|&c| c == first)?;
                Some(
                    pnode.children[pos + 1..]
                        .iter()
                        .copied()
                        .filter(|&c| matches!(doc.node(c).map(|n| &n.kind), Some(NodeKind::Element(_))))
                        .collect(),
                )
            })
            .unwrap_or_default();
        Ok(self.sub_crawler(sibs))
    }

    /// Returns all preceding element siblings of the first selected node in reverse order
    /// (closest preceding sibling first), matching `Crawler::previousAll()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn previous_all(&self) -> Result<Self> {
        let (doc, first) = self.require_first()?;
        let sibs = doc
            .parent(first)
            .and_then(|p| doc.node(p))
            .and_then(|pnode| {
                let pos = pnode.children.iter().position(|&c| c == first)?;
                Some(
                    pnode.children[..pos]
                        .iter()
                        .rev()
                        .copied()
                        .filter(|&c| matches!(doc.node(c).map(|n| &n.kind), Some(NodeKind::Element(_))))
                        .collect(),
                )
            })
            .unwrap_or_default();
        Ok(self.sub_crawler(sibs))
    }

    /// Returns all element ancestors of the first selected node (parent first up to root).
    ///
    /// Mirrors `Crawler::ancestors()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn ancestors(&self) -> Result<Self> {
        let (doc, mut cur) = self.require_first()?;
        let mut out = Vec::new();
        while let Some(p) = doc.parent(cur) {
            if matches!(doc.node(p).map(|n| &n.kind), Some(NodeKind::Element(_))) {
                out.push(p);
            }
            cur = p;
        }
        Ok(self.sub_crawler(out))
    }

    /// Returns whether the first node in the selection matches the CSS `selector`.
    ///
    /// Mirrors `Crawler::matches($selector)`.
    ///
    /// # Errors
    ///
    /// Returns a CSS/XPath error if `selector` is invalid.
    pub fn matches(&self, selector: &str) -> Result<bool> {
        let Some(first) = self.nodes.first().copied() else {
            return Ok(false);
        };
        let Some(doc) = &self.document else {
            return Ok(false);
        };
        let root = doc.root_of(first);
        let candidates = self.matching_nodes(selector, root)?;
        Ok(candidates.contains(&first))
    }

    /// Returns the closest ancestor (or self) of the first node matching CSS `selector`, or `None`
    /// if no ancestor matches.
    ///
    /// Mirrors `Crawler::closest($selector)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if empty, or a CSS/XPath error if `selector` is invalid.
    pub fn closest(&self, selector: &str) -> Result<Option<Self>> {
        let (doc, first) = self.require_first()?;
        let root = doc.root_of(first);
        let candidates: HashSet<NodeId> = self.matching_nodes(selector, root)?.into_iter().collect();

        let mut cur = Some(first);
        while let Some(id) = cur {
            if matches!(doc.node(id).map(|n| &n.kind), Some(NodeKind::Element(_))) {
                if candidates.contains(&id) {
                    return Ok(Some(self.sub_crawler(vec![id])));
                }
            } else {
                break;
            }
            cur = doc.parent(id);
        }
        Ok(None)
    }

    /// Filters the current selection using a CSS selector.
    ///
    /// Mirrors `Crawler::filter($selector)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CssSyntax`], [`Error::CssExpression`], [`Error::XPathSyntax`],
    /// [`Error::UnknownNamespacePrefix`], or [`Error::LimitExceeded`].
    pub fn filter(&self, selector: &str) -> Result<Self> {
        let converter = CssSelectorConverter::new(self.is_html).with_limits(self.limits);
        let xpath = converter.to_xpath(selector)?;
        self.filter_relative_xpath(&xpath)
    }

    /// Filters the current selection using an XPath expression relativized to the fake parent of
    /// the current selection.
    ///
    /// Mirrors `Crawler::filterXPath($xpath)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::XPathSyntax`], [`Error::UnknownNamespacePrefix`], or
    /// [`Error::LimitExceeded`].
    pub fn filter_xpath(&self, xpath: &str) -> Result<Self> {
        let rel = relativize_xpath(xpath);
        if rel.is_empty() {
            return Ok(self.sub_crawler(Vec::new()));
        }
        self.filter_relative_xpath(&rel)
    }

    /// Evaluates an XPath expression against each node in the current selection, returning either
    /// [`EvalResult::Nodes`] or [`EvalResult::Scalars`].
    ///
    /// Mirrors `Crawler::evaluate($xpath)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UninitializedCrawler`] if no document is loaded, or an XPath/namespace
    /// error.
    pub fn evaluate(&self, xpath: &str) -> Result<EvalResult> {
        let Some(doc) = &self.document else {
            return Err(Error::UninitializedCrawler);
        };
        let expr = parse_xpath(xpath, &self.limits)?;
        let prefixes = find_namespace_prefixes(xpath);

        let mut node_results: Option<Vec<NodeId>> = None;
        let mut seen = HashSet::new();
        let mut scalars: Vec<ScalarValue> = Vec::new();

        for &node in &self.nodes {
            let ns = self.namespaces_for_node(doc, node, &prefixes);
            match evaluate(doc, node, &expr, &ns)? {
                XPathValue::NodeSet(refs) => {
                    let list = node_results.get_or_insert_with(Vec::new);
                    for r in refs {
                        if let Some(id) = r.node_id()
                            && seen.insert(id)
                        {
                            list.push(id);
                        }
                    }
                }
                XPathValue::String(s) => scalars.push(ScalarValue::String(s)),
                XPathValue::Number(n) => scalars.push(ScalarValue::Number(n)),
                XPathValue::Boolean(b) => scalars.push(ScalarValue::Boolean(b)),
            }
        }

        if let Some(nodes) = node_results {
            Ok(EvalResult::Nodes(Box::new(self.sub_crawler(nodes))))
        } else {
            Ok(EvalResult::Scalars(scalars))
        }
    }

    /// Returns the attribute value of the first node (or `None` if the attribute is missing).
    ///
    /// Mirrors `Crawler::attr($attribute, null)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn attr(&self, attribute: &str) -> Result<Option<String>> {
        let (doc, first) = self.require_first()?;
        Ok(doc
            .element(first)
            .and_then(|e| e.get_attr(attribute))
            .map(ToOwned::to_owned))
    }

    /// Returns the attribute value of the first node, or `default` if the selection is empty or
    /// the attribute is absent.
    ///
    /// Mirrors `Crawler::attr($attribute, $default)`.
    #[must_use]
    pub fn attr_or(&self, attribute: &str, default: &str) -> String {
        self.attr(attribute)
            .ok()
            .flatten()
            .unwrap_or_else(|| default.to_owned())
    }

    /// Returns the node name (`tagName` / `nodeName`) of the first node.
    ///
    /// Mirrors `Crawler::nodeName()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn node_name(&self) -> Result<String> {
        let (doc, first) = self.require_first()?;
        Ok(doc.node_name(first).to_owned())
    }

    /// Returns the text content of the first node, optionally normalizing ASCII whitespace.
    ///
    /// Mirrors `Crawler::text(null, $normalizeWhitespace)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn text(&self, normalize_ws: bool) -> Result<String> {
        let (doc, first) = self.require_first()?;
        let raw = doc.text_content(first);
        if normalize_ws {
            Ok(normalize_whitespace(&raw))
        } else {
            Ok(raw)
        }
    }

    /// Returns the text content of the first node, or `default` if the selection is empty.
    ///
    /// Mirrors `Crawler::text($default, $normalizeWhitespace)`.
    #[must_use]
    pub fn text_or(&self, default: &str, normalize_ws: bool) -> String {
        self.text(normalize_ws).unwrap_or_else(|_| default.to_owned())
    }

    /// Returns only the first direct text/CDATA child of the first selected node (skipping
    /// whitespace-only text children when `normalize_ws` is true).
    ///
    /// Mirrors `Crawler::innerText($normalizeWhitespace)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn inner_text(&self, normalize_ws: bool) -> Result<String> {
        let (doc, first) = self.require_first()?;
        if let Some(node) = doc.node(first) {
            for &child in &node.children {
                if let Some(cn) = doc.node(child)
                    && let NodeKind::Text(t) | NodeKind::CData(t) = &cn.kind
                {
                    if !normalize_ws {
                        return Ok(t.clone());
                    }
                    if !crate::uri::trim_php_whitespace(t).is_empty() {
                        return Ok(normalize_whitespace(t));
                    }
                }
            }
        }
        Ok(String::new())
    }

    /// Returns the inner HTML of the first node.
    ///
    /// Mirrors `Crawler::html()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn html(&self) -> Result<String> {
        let (doc, first) = self.require_first()?;
        Ok(doc.inner_html(first))
    }

    /// Returns the inner HTML of the first node, or `default` if the selection is empty.
    ///
    /// Mirrors `Crawler::html($default)`.
    #[must_use]
    pub fn html_or(&self, default: &str) -> String {
        self.html().unwrap_or_else(|_| default.to_owned())
    }

    /// Returns the outer HTML of the first node.
    ///
    /// Mirrors `Crawler::outerHtml()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`] if the selection is empty.
    pub fn outer_html(&self) -> Result<String> {
        let (doc, first) = self.require_first()?;
        Ok(doc.outer_html(first))
    }

    /// Extracts attributes (and/or `_text`, `_name`) from every node in the selection.
    ///
    /// Returns one `Vec<String>` per node (each inner vector aligned with `attributes`). For
    /// single-attribute extraction, see [`extract_single`](Self::extract_single).
    ///
    /// Mirrors `Crawler::extract($attributes)`.
    #[must_use]
    pub fn extract(&self, attributes: &[&str]) -> Vec<Vec<String>> {
        let Some(doc) = &self.document else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(self.nodes.len());
        for &node in &self.nodes {
            let mut row = Vec::with_capacity(attributes.len());
            for &attr in attributes {
                let val = if attr == "_text" {
                    doc.text_content(node)
                } else if attr == "_name" {
                    doc.node_name(node).to_owned()
                } else {
                    doc.element(node)
                        .and_then(|e| e.get_attr(attr))
                        .unwrap_or("")
                        .to_owned()
                };
                row.push(val);
            }
            out.push(row);
        }
        out
    }

    /// Extracts a single attribute (or `_text`, `_name`) from every node in the selection as a flat
    /// `Vec<String>`, matching PHP's `Crawler::extract([$attr])` single-element flattening.
    #[must_use]
    pub fn extract_single(&self, attribute: &str) -> Vec<String> {
        self.extract(&[attribute])
            .into_iter()
            .map(|mut row| row.pop().unwrap_or_default())
            .collect()
    }

    /// Selects `<a>` links whose normalized text or direct `<img alt>` matches `value`.
    ///
    /// Mirrors `Crawler::selectLink($value)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if query limits are exceeded.
    pub fn select_link(&self, value: &str) -> Result<Self> {
        let lit = Self::xpath_literal(&format!(" {value} "));
        let xpath = format!(
            "descendant-or-self::a[contains(concat(' ', normalize-space(string(.)), ' '), {lit}) or ./img[contains(concat(' ', normalize-space(string(@alt)), ' '), {lit})]]"
        );
        self.filter_relative_xpath(&xpath)
    }

    /// Selects `<img>` elements whose normalized `alt` attribute contains `value`.
    ///
    /// Mirrors `Crawler::selectImage($value)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if query limits are exceeded.
    pub fn select_image(&self, value: &str) -> Result<Self> {
        let lit = Self::xpath_literal(value);
        let xpath = format!("descendant-or-self::img[contains(normalize-space(string(@alt)), {lit})]");
        self.filter_relative_xpath(&xpath)
    }

    /// Selects submit buttons (`<input>` or `<button>`) by text, value, id, name, or alt.
    ///
    /// Mirrors `Crawler::selectButton($value)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if query limits are exceeded.
    pub fn select_button(&self, value: &str) -> Result<Self> {
        let lower_type = "translate(@type, \"ABCDEFGHIJKLMNOPQRSTUVWXYZ\", \"abcdefghijklmnopqrstuvwxyz\")";
        let spaced = Self::xpath_literal(&format!(" {value} "));
        let exact = Self::xpath_literal(value);
        let xpath = format!(
            "descendant-or-self::input[((contains({lower_type}, \"submit\") or contains({lower_type}, \"button\")) and contains(concat(' ', normalize-space(string(@value)), ' '), {spaced})) or (contains({lower_type}, \"image\") and contains(concat(' ', normalize-space(string(@alt)), ' '), {spaced})) or @id={exact} or @name={exact}] | descendant-or-self::button[contains(concat(' ', normalize-space(string(.)), ' '), {spaced}) or contains(concat(' ', normalize-space(string(@value)), ' '), {spaced}) or @id={exact} or @name={exact}]"
        );
        self.filter_relative_xpath(&xpath)
    }

    /// Returns a [`Link`] for the first node in the selection.
    ///
    /// Mirrors `Crawler::link($method = 'get')`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`], [`Error::InvalidNodeType`], or
    /// [`Error::RelativeUriWithoutBase`].
    pub fn link(&self, method: &str) -> Result<Link> {
        let (doc, first) = self.require_first()?;
        Link::new(Arc::clone(doc), first, self.base_href.clone(), Some(method))
    }

    /// Returns [`Link`] objects for every node in the selection (method `"GET"`).
    ///
    /// Mirrors `Crawler::links()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidNodeType`] or [`Error::RelativeUriWithoutBase`].
    pub fn links(&self) -> Result<Vec<Link>> {
        let Some(doc) = &self.document else {
            return Ok(Vec::new());
        };
        self.nodes
            .iter()
            .map(|&n| Link::new(Arc::clone(doc), n, self.base_href.clone(), Some("get")))
            .collect()
    }

    /// Returns an [`Image`] for the first node in the selection.
    ///
    /// Mirrors `Crawler::image()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`], [`Error::InvalidNodeType`], or
    /// [`Error::RelativeUriWithoutBase`].
    pub fn image(&self) -> Result<Image> {
        let (doc, first) = self.require_first()?;
        Image::new(Arc::clone(doc), first, self.base_href.clone())
    }

    /// Returns [`Image`] objects for every node in the selection.
    ///
    /// Mirrors `Crawler::images()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidNodeType`] or [`Error::RelativeUriWithoutBase`].
    pub fn images(&self) -> Result<Vec<Image>> {
        let Some(doc) = &self.document else {
            return Ok(Vec::new());
        };
        self.nodes
            .iter()
            .map(|&n| Image::new(Arc::clone(doc), n, self.base_href.clone()))
            .collect()
    }

    /// Returns a [`Form`] for the first node in the selection (either a `<form>` element or a
    /// submit button inside/linked to a form), optionally applying initial field values and a
    /// method override.
    ///
    /// Mirrors `Crawler::form(?array $values = null, ?string $method = null)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyNodeList`], [`Error::InvalidNodeType`],
    /// [`Error::MissingFormAncestor`], [`Error::RelativeUriWithoutBase`], or a field error.
    pub fn form(&self, values: Option<IndexMap<String, InputValue>>, method: Option<&str>) -> Result<Form> {
        let (doc, first) = self.require_first()?;
        let mut form = Form::new(
            Arc::clone(doc),
            first,
            self.uri.clone(),
            method,
            self.base_href.clone(),
        )?;
        if let Some(vals) = values {
            form.set_values(vals)?;
        }
        Ok(form)
    }

    fn require_first(&self) -> Result<(&Arc<Document>, NodeId)> {
        let first = self.nodes.first().copied().ok_or(Error::EmptyNodeList)?;
        let doc = self.document.as_ref().ok_or(Error::EmptyNodeList)?;
        Ok((doc, first))
    }

    fn filter_relative_xpath(&self, xpath: &str) -> Result<Self> {
        let Some(doc) = &self.document else {
            return Ok(self.sub_crawler(Vec::new()));
        };
        let expr = parse_xpath(xpath, &self.limits)?;
        let prefixes = find_namespace_prefixes(xpath);

        let mut matched = Vec::new();
        let mut seen = HashSet::new();
        for &node in &self.nodes {
            let ns = self.namespaces_for_node(doc, node, &prefixes);
            if let XPathValue::NodeSet(refs) = evaluate(doc, node, &expr, &ns)? {
                for r in refs {
                    if let Some(id) = r.node_id()
                        && seen.insert(id)
                    {
                        matched.push(id);
                    }
                }
            }
        }
        Ok(self.sub_crawler(matched))
    }

    fn matching_nodes(&self, selector: &str, root: NodeId) -> Result<Vec<NodeId>> {
        let Some(doc) = &self.document else {
            return Ok(Vec::new());
        };
        let converter = CssSelectorConverter::new(self.is_html).with_limits(self.limits);
        let xpath = converter.to_xpath(selector)?;
        let expr = parse_xpath(&xpath, &self.limits)?;
        let prefixes = find_namespace_prefixes(&xpath);
        let ns = self.namespaces_for_node(doc, root, &prefixes);

        let mut out = Vec::new();
        if let XPathValue::NodeSet(refs) = evaluate(doc, root, &expr, &ns)? {
            for r in refs {
                if let Some(id) = r.node_id() {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    fn namespaces_for_node(
        &self,
        doc: &Document,
        node: NodeId,
        prefixes: &[String],
    ) -> HashMap<String, String> {
        let mut resolved = HashMap::new();
        let is_doc_root = matches!(doc.node(node).map(|n| &n.kind), Some(NodeKind::Document));
        for prefix in prefixes {
            if !is_doc_root && let Some(uri) = doc.lookup_namespace_uri(node, prefix) {
                resolved.insert(prefix.clone(), uri);
                continue;
            }
            if let Some(uri) = self.namespaces.get(prefix) {
                resolved.insert(prefix.clone(), uri.clone());
                continue;
            }
            if let Some(uri) = doc.discover_namespace(prefix, &self.default_namespace_prefix) {
                resolved.insert(prefix.clone(), uri);
            }
        }
        resolved
    }

    fn sub_crawler(&self, nodes: Vec<NodeId>) -> Self {
        let node_ids = nodes.iter().copied().collect();
        Self {
            document: self.document.clone(),
            nodes,
            node_ids,
            uri: self.uri.clone(),
            base_href: self.base_href.clone(),
            is_html: self.is_html,
            default_namespace_prefix: self.default_namespace_prefix.clone(),
            namespaces: self.namespaces.clone(),
            limits: self.limits,
        }
    }
}
