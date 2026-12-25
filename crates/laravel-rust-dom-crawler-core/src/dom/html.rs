//! Bounded WHATWG HTML5 parser backed by `html5ever` and our flat arena [`Document`].

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tokenizer::TokenizerOpts;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever::{Attribute, QualName};

use crate::dom::arena::{Attr, Document, ElementData, NodeId, NodeKind, XML_NAMESPACE_URI};
use crate::dom::charset::decode_html;
use crate::error::{Error, Result};
use crate::limits::Limits;

/// Decodes raw HTML bytes with the charset (see [`crate::dom::charset`]) and parses them into a
/// bounded arena [`Document`].
pub(crate) fn parse_html_bytes(bytes: &[u8], charset: &str, limits: &Limits) -> Result<Arc<Document>> {
    if bytes.len() > limits.max_document_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_document_bytes",
            max: limits.max_document_bytes,
        });
    }

    let decoded = decode_html(bytes, charset);
    parse_html_str(&decoded, limits)
}

/// Parses an already-decoded UTF-8 HTML string into a bounded arena [`Document`].
pub(crate) fn parse_html_str(html: &str, limits: &Limits) -> Result<Arc<Document>> {
    if html.len() > limits.max_document_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_document_bytes",
            max: limits.max_document_bytes,
        });
    }

    let sink = ArenaSink::new(*limits);
    // PHP's `\Dom\HTMLDocument` parses with scripting disabled, so the content of `<noscript>` is
    // markup, not text. A `U+FEFF` is a character like any other to it: a byte order mark is
    // taken off the bytes before parsing, or kept as text when the charset was given, and one
    // that stands later in the content stays too.
    let opts = ParseOpts {
        tokenizer: TokenizerOpts {
            discard_bom: false,
            ..TokenizerOpts::default()
        },
        tree_builder: TreeBuilderOpts {
            scripting_enabled: false,
            ..TreeBuilderOpts::default()
        },
    };
    let (mut doc, exceeded_nodes) = parse_document(sink, opts).one(html);
    if exceeded_nodes {
        return Err(Error::LimitExceeded {
            limit: "max_nodes",
            max: limits.max_nodes,
        });
    }
    doc.drop_invalid_names();
    doc.drop_redeclared_default_namespaces();
    doc.finalize()?;
    Ok(Arc::new(doc))
}

/// An `html5ever` attribute as PHP's `copyFromHtml5ToDom()` stores it: `setAttribute()` turns a
/// default `xmlns` into a namespace declaration, which it adds to `ns_decls`; it splits a name
/// that starts with `xml:` at the colon into an attribute of the XML namespace, the one prefix
/// `DOMDocument` has bound on its own; and it leaves any other attribute an attribute without a
/// namespace and without a prefix, whatever its name looks like. In SVG and MathML, html5ever
/// splits `xlink:href` into a prefix and a local name, which PHP's parser does not: there too
/// the attribute is `xlink:href`, whose local name is the whole name.
fn copy_attr(attr: Attribute, ns_decls: &mut Vec<(Option<String>, String)>) -> Option<Attr> {
    let name = match attr.name.prefix.as_ref() {
        Some(prefix) if !prefix.is_empty() => format!("{}:{}", prefix, attr.name.local),
        _ => attr.name.local.to_string(),
    };
    let value = attr.value.to_string();
    if name == "xmlns" {
        ns_decls.push((None, value));
        return None;
    }
    if let Some(local) = name.strip_prefix("xml:") {
        let local_name = local.to_owned();
        return Some(Attr {
            name,
            local_name,
            prefix: Some("xml".to_owned()),
            namespace_uri: Some(XML_NAMESPACE_URI.to_owned()),
            value,
        });
    }
    let local_name = name.clone();
    Some(Attr {
        name,
        local_name,
        prefix: None,
        namespace_uri: None,
        value,
    })
}

struct ArenaSink {
    doc: RefCell<Document>,
    qual_names: RefCell<Vec<Option<QualName>>>,
    max_nodes: usize,
    exceeded_nodes: Cell<bool>,
}

impl ArenaSink {
    fn new(limits: Limits) -> Self {
        let max_nodes = limits.max_nodes;
        let doc = Document::new(true, limits);
        Self {
            doc: RefCell::new(doc),
            qual_names: RefCell::new(vec![None]),
            max_nodes,
            exceeded_nodes: Cell::new(false),
        }
    }

    fn alloc_node(&self, kind: NodeKind, qname: Option<QualName>) -> NodeId {
        let mut doc = self.doc.borrow_mut();
        if doc.len() >= self.max_nodes {
            self.exceeded_nodes.set(true);
            return doc.root();
        }
        let id = doc.alloc(kind);
        self.qual_names.borrow_mut().push(qname);
        id
    }
}

#[derive(Debug)]
struct OwnedElemName(QualName);

impl markup5ever::interface::tree_builder::ElemName for OwnedElemName {
    fn ns(&self) -> &markup5ever::Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &markup5ever::LocalName {
        &self.0.local
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = (Document, bool);
    type ElemName<'a>
        = OwnedElemName
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        (self.doc.into_inner(), self.exceeded_nodes.get())
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        self.doc.borrow().root()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let qnames = self.qual_names.borrow();
        let qn = qnames
            .get(target.index())
            .and_then(|o| o.clone())
            .unwrap_or_else(|| QualName::new(None, markup5ever::ns!(html), markup5ever::LocalName::from("")));
        OwnedElemName(qn)
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _flags: ElementFlags) -> Self::Handle {
        let local_name = name.local.to_string();
        let prefix = name.prefix.as_ref().map(ToString::to_string);
        let qname_str = match &prefix {
            Some(p) if !p.is_empty() => format!("{p}:{local_name}"),
            _ => local_name.clone(),
        };

        let mut ns_decls = Vec::new();
        let converted_attrs: Vec<Attr> = attrs
            .into_iter()
            .filter_map(|attr| copy_attr(attr, &mut ns_decls))
            .collect();

        let el = ElementData {
            name: qname_str,
            local_name,
            prefix,
            namespace_uri: None,
            attrs: converted_attrs,
            ns_decls,
        };

        self.alloc_node(NodeKind::Element(el), Some(name))
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.alloc_node(NodeKind::Comment(text.to_string()), None)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Self::Handle {
        self.alloc_node(
            NodeKind::ProcessingInstruction {
                target: target.to_string(),
                data: data.to_string(),
            },
            None,
        )
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        if self.exceeded_nodes.get() {
            return;
        }
        match child {
            NodeOrText::AppendNode(id) => {
                if id != *parent && id.index() != 0 {
                    self.doc.borrow_mut().append_child(*parent, id);
                }
            }
            NodeOrText::AppendText(text) => {
                // Merge with preceding sibling text node if present
                let mut doc = self.doc.borrow_mut();
                if let Some(&last_child) = doc.node(*parent).and_then(|n| n.children.last())
                    && let Some(NodeKind::Text(existing)) = doc.node_mut(last_child).map(|n| &mut n.kind)
                {
                    existing.push_str(&text);
                    return;
                }
                drop(doc);
                let text_id = self.alloc_node(NodeKind::Text(text.to_string()), None);
                if !self.exceeded_nodes.get() {
                    self.doc.borrow_mut().append_child(*parent, text_id);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.doc.borrow().parent(*element).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        // Attach `<template>` children directly under `<template>`, matching Symfony's
        // `Crawler::copyFromHtml5ToDom()` so `<turbo-stream><template>` and `ancestor::template`
        // XPath queries behave identically to PHP.
        *target
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        if self.exceeded_nodes.get() {
            return;
        }
        match new_node {
            NodeOrText::AppendNode(id) => {
                if id != *sibling && id.index() != 0 {
                    self.doc.borrow_mut().insert_before(*sibling, id);
                }
            }
            NodeOrText::AppendText(text) => {
                // Merge with previous sibling text node if present
                let mut doc = self.doc.borrow_mut();
                if let Some(parent) = doc.parent(*sibling)
                    && let Some(pos) = doc
                        .node(parent)
                        .and_then(|p| p.children.iter().position(|&c| c == *sibling))
                    && pos > 0
                {
                    let prev = doc.node(parent).map(|p| p.children[pos - 1]);
                    if let Some(prev_id) = prev
                        && let Some(NodeKind::Text(existing)) = doc.node_mut(prev_id).map(|n| &mut n.kind)
                    {
                        existing.push_str(&text);
                        return;
                    }
                }
                drop(doc);
                let text_id = self.alloc_node(NodeKind::Text(text.to_string()), None);
                if !self.exceeded_nodes.get() {
                    self.doc.borrow_mut().insert_before(*sibling, text_id);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut doc = self.doc.borrow_mut();
        if let Some(NodeKind::Element(el)) = doc.node_mut(*target).map(|n| &mut n.kind) {
            for attr in attrs {
                let mut ns_decls = Vec::new();
                let copied = copy_attr(attr, &mut ns_decls);
                el.ns_decls.extend(ns_decls);
                if let Some(copied) = copied
                    && !el.attrs.iter().any(|a| a.name == copied.name)
                {
                    el.attrs.push(copied);
                }
            }
        }
        // What the element declares may have grown: it is read from the element again.
        doc.forget_declared_namespaces(*target);
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.doc.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        if node != new_parent {
            self.doc.borrow_mut().reparent_children(*node, *new_parent);
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Self::Handle) -> bool {
        let doc = self.doc.borrow();
        let Some(el) = doc.element(*handle) else {
            return false;
        };
        if let Some(enc) = el.get_attr("encoding") {
            enc.eq_ignore_ascii_case("text/html") || enc.eq_ignore_ascii_case("application/xhtml+xml")
        } else {
            false
        }
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &Self::Handle) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::copy_attr;
    use crate::dom::arena::XML_NAMESPACE_URI;
    use html5ever::tendril::StrTendril;
    use markup5ever::{Attribute, LocalName, QualName};

    type Stored = (String, String, Option<String>, Option<String>);

    /// An attribute as html5ever hands it over: `split` is whether it comes from SVG or MathML,
    /// where `xlink:href` and the like have a prefix and a namespace.
    fn copied(
        name: &str,
        value: &str,
        split: bool,
        declarations: &mut Vec<(Option<String>, String)>,
    ) -> Option<Stored> {
        let (prefix, local) = match split.then(|| name.split_once(':')) {
            Some(Some((prefix, local))) if matches!(prefix, "xlink" | "xmlns") => (Some(prefix), local),
            _ => (None, name),
        };
        copy_attr(
            Attribute {
                name: QualName::new(
                    prefix.map(markup5ever::Prefix::from),
                    markup5ever::ns!(xlink),
                    LocalName::from(local),
                ),
                value: StrTendril::from_slice(value),
            },
            declarations,
        )
        .map(|attr| (attr.name, attr.local_name, attr.prefix, attr.namespace_uri))
    }

    /// `DOMElement::setAttribute()`, with which the crawler copies the tree, splits a name that
    /// starts with `xml:` at the colon and binds the prefix to the XML namespace, the one
    /// `DOMDocument` has bound on its own. The prefix is case-sensitive; any other prefix stays in
    /// the name of an attribute without a namespace.
    #[test]
    fn xml_prefix_makes_an_attribute_of_the_xml_namespace() {
        let xml = Some("xml".to_owned());
        let namespace = Some(XML_NAMESPACE_URI.to_owned());
        let plain = |name: &str| Some((name.to_owned(), name.to_owned(), None, None));
        assert_eq!(
            copied("xml:lang", "en", false, &mut Vec::new()),
            Some((
                "xml:lang".to_owned(),
                "lang".to_owned(),
                xml.clone(),
                namespace.clone()
            ))
        );
        assert_eq!(
            copied("xml:x.y", "3", false, &mut Vec::new()),
            Some((
                "xml:x.y".to_owned(),
                "x.y".to_owned(),
                xml.clone(),
                namespace.clone()
            ))
        );
        assert_eq!(
            copied("xml:", "", false, &mut Vec::new()),
            Some(("xml:".to_owned(), String::new(), xml, namespace))
        );
        assert_eq!(
            copied("XML:lang", "up", false, &mut Vec::new()),
            plain("XML:lang")
        );
        assert_eq!(
            copied("x:xml:lang", "yes", false, &mut Vec::new()),
            plain("x:xml:lang")
        );
        assert_eq!(
            copied("data-xml:lang", "d", false, &mut Vec::new()),
            plain("data-xml:lang")
        );
        assert_eq!(copied("foo:bar", "1", false, &mut Vec::new()), plain("foo:bar"));
        assert_eq!(copied("lang", "fr", false, &mut Vec::new()), plain("lang"));
        // In SVG and MathML, html5ever splits `xlink:href`; PHP's parser keeps the name.
        assert_eq!(
            copied("xlink:href", "#a", true, &mut Vec::new()),
            plain("xlink:href")
        );
        assert_eq!(
            copied(
                "xmlns:xlink",
                "http://www.w3.org/1999/xlink",
                true,
                &mut Vec::new()
            ),
            plain("xmlns:xlink")
        );
        assert_eq!(
            copied("xml:lang", "de", true, &mut Vec::new()),
            Some((
                "xml:lang".to_owned(),
                "lang".to_owned(),
                Some("xml".to_owned()),
                Some(XML_NAMESPACE_URI.to_owned())
            ))
        );
    }

    /// A default `xmlns` attribute, in HTML as in SVG, is a namespace declaration and not an attribute.
    #[test]
    fn default_xmlns_declares_a_namespace() {
        for split in [false, true] {
            let mut declarations = Vec::new();
            assert_eq!(copied("xmlns", "urn:d", split, &mut declarations), None);
            assert_eq!(declarations, [(None, "urn:d".to_owned())]);
        }
    }
}
