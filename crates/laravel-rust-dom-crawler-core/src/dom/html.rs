//! Bounded WHATWG HTML5 parser backed by `html5ever` and our flat arena [`Document`].

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

use encoding_rs::Encoding;
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{ParseOpts, parse_document};
use markup5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use markup5ever::{Attribute, ExpandedName, QualName};

use crate::dom::arena::{Attr, Document, ElementData, NodeId, NodeKind};
use crate::error::{Error, Result};
use crate::limits::Limits;

/// Decodes raw HTML bytes using the requested charset (with UTF-8 / ISO-8859-1 fallback) and
/// parses them into a bounded arena [`Document`].
pub(crate) fn parse_html_bytes(bytes: &[u8], charset: &str, limits: &Limits) -> Result<Arc<Document>> {
    if bytes.len() > limits.max_document_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_document_bytes",
            max: limits.max_document_bytes,
        });
    }

    let decoded = decode_with_charset(bytes, charset);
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
    let (mut doc, exceeded_nodes) = parse_document(sink, ParseOpts::default()).one(html);
    if exceeded_nodes {
        return Err(Error::LimitExceeded {
            limit: "max_nodes",
            max: limits.max_nodes,
        });
    }
    doc.finalize()?;
    Ok(Arc::new(doc))
}

/// Detects charset from UTF-8 validity and an optional `<meta ... charset=...>` tag, matching
/// `Crawler::addContent()`.
pub(crate) fn detect_charset(bytes: &[u8]) -> String {
    let mut charset = if std::str::from_utf8(bytes).is_ok() {
        "UTF-8".to_owned()
    } else {
        "ISO-8859-1".to_owned()
    };

    if let Some(meta_charset) = sniff_meta_charset(bytes)
        && Encoding::for_label(meta_charset.as_bytes()).is_some()
    {
        charset = meta_charset;
    }

    charset
}

fn sniff_meta_charset(bytes: &[u8]) -> Option<String> {
    // Only scan the first 8 KiB for `<meta ... charset=...>` to keep sniffing O(1).
    let head = &bytes[..bytes.len().min(8192)];
    let lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    let lower_str = String::from_utf8_lossy(&lower);

    let mut pos = 0usize;
    while let Some(rel) = lower_str[pos..].find("<meta") {
        let start = pos + rel;
        let end = lower_str[start..].find('>').map(|r| start + r)?;
        let tag_lower = &lower_str[start..end];
        if let Some(cs_idx) = tag_lower.find("charset") {
            let after_cs = &head[start + cs_idx + "charset".len()..end];
            let mut i = 0usize;
            while i < after_cs.len() && after_cs[i] == b' ' {
                i += 1;
            }
            if i < after_cs.len() && after_cs[i] == b'=' {
                i += 1;
                while i < after_cs.len() && after_cs[i] == b' ' {
                    i += 1;
                }
                if i < after_cs.len() && (after_cs[i] == b'"' || after_cs[i] == b'\'') {
                    i += 1;
                }
                let val_start = i;
                while i < after_cs.len()
                    && (after_cs[i].is_ascii_alphanumeric()
                        || matches!(after_cs[i], b'-' | b'_' | b':' | b'.'))
                {
                    i += 1;
                }
                if i > val_start {
                    return String::from_utf8(after_cs[val_start..i].to_vec()).ok();
                }
            }
        }
        pos = end + 1;
    }
    None
}

fn decode_with_charset<'a>(bytes: &'a [u8], charset: &str) -> Cow<'a, str> {
    let trimmed = charset.trim();
    if trimmed.eq_ignore_ascii_case("utf-8") || trimmed.eq_ignore_ascii_case("utf8") {
        return String::from_utf8_lossy(bytes);
    }
    if let Some(enc) = Encoding::for_label(trimmed.as_bytes()) {
        let (cow, _, _) = enc.decode(bytes);
        return cow;
    }
    String::from_utf8_lossy(bytes)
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

        let mut converted_attrs = Vec::with_capacity(attrs.len());
        let mut ns_decls = Vec::new();
        for attr in attrs {
            let a_local = attr.name.local.to_string();
            let a_prefix = attr.name.prefix.as_ref().map(ToString::to_string);
            let a_name = match &a_prefix {
                Some(p) if !p.is_empty() => format!("{p}:{a_local}"),
                _ => a_local.clone(),
            };
            let val = attr.value.to_string();
            if a_name == "xmlns" {
                ns_decls.push((None, val.clone()));
            } else if let Some(rest) = a_name.strip_prefix("xmlns:") {
                ns_decls.push((Some(rest.to_owned()), val.clone()));
            }
            converted_attrs.push(Attr {
                name: a_name,
                local_name: a_local,
                prefix: a_prefix,
                namespace_uri: None,
                value: val,
            });
        }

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
                let a_local = attr.name.local.to_string();
                let a_prefix = attr.name.prefix.as_ref().map(ToString::to_string);
                let a_name = match &a_prefix {
                    Some(p) if !p.is_empty() => format!("{p}:{a_local}"),
                    _ => a_local.clone(),
                };
                if !el.has_attr(&a_name) {
                    el.attrs.push(Attr {
                        name: a_name,
                        local_name: a_local,
                        prefix: a_prefix,
                        namespace_uri: None,
                        value: attr.value.to_string(),
                    });
                }
            }
        }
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

/// Suppress unused-import warning when `ExpandedName` is not directly named.
#[allow(dead_code)]
fn _check_expanded_name(_: ExpandedName<'_>) {}
