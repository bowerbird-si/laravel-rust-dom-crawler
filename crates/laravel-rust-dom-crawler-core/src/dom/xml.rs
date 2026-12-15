//! Safe, bounded XML parser backed by `roxmltree` with DTD and external entities disabled.

use std::sync::Arc;

use roxmltree::{Document as RoDoc, NodeType, ParsingOptions};

use crate::dom::arena::{Attr, Document, ElementData, NodeId, NodeKind};
use crate::error::{Error, Result};
use crate::limits::Limits;

/// Parses XML content into a bounded arena [`Document`].
///
/// Security: DTD declarations and external entities are always forbidden (`allow_dtd = false`,
/// `entity_resolver = None`), and `max_document_bytes`, `max_nodes`, and `max_nesting_depth` are
/// strictly enforced.
pub(crate) fn parse_xml(content: &str, limits: &Limits) -> Result<Arc<Document>> {
    if content.len() > limits.max_document_bytes {
        return Err(Error::LimitExceeded {
            limit: "max_document_bytes",
            max: limits.max_document_bytes,
        });
    }

    // Match `Crawler::addXmlContent`: blank input yields an empty XML document.
    if crate::uri::trim_php_whitespace(content).is_empty() {
        return Ok(Arc::new(Document::new(false, *limits)));
    }

    // Match `Crawler::addXmlContent`: remove default namespace if it is the only namespace.
    let owned;
    let effective = if !content.contains("xmlns:") {
        owned = content.replace("xmlns", "ns");
        owned.as_str()
    } else {
        content
    };

    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: u32::try_from(limits.max_nodes).unwrap_or(u32::MAX),
        entity_resolver: None,
    };

    let ro = RoDoc::parse_with_options(effective, options).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => Error::LimitExceeded {
            limit: "max_nodes",
            max: limits.max_nodes,
        },
        other => Error::XmlParse(other.to_string()),
    })?;

    let mut doc = Document::new(false, *limits);
    let root_id = doc.root();

    // Iterative DFS copying `roxmltree` nodes into our arena.
    struct Frame<'a, 'input> {
        parent_id: NodeId,
        ro_node: roxmltree::Node<'a, 'input>,
        depth: usize,
    }

    let mut stack: Vec<Frame<'_, '_>> = Vec::new();
    let root_children: Vec<_> = ro.root().children().collect();
    for child in root_children.into_iter().rev() {
        stack.push(Frame {
            parent_id: root_id,
            ro_node: child,
            depth: 1,
        });
    }

    while let Some(frame) = stack.pop() {
        if frame.depth > limits.max_nesting_depth {
            return Err(Error::LimitExceeded {
                limit: "max_nesting_depth",
                max: limits.max_nesting_depth,
            });
        }
        if doc.len() >= limits.max_nodes {
            return Err(Error::LimitExceeded {
                limit: "max_nodes",
                max: limits.max_nodes,
            });
        }

        let rn = frame.ro_node;
        let kind = match rn.node_type() {
            NodeType::Root => continue,
            NodeType::Text => NodeKind::Text(rn.text().unwrap_or("").to_owned()),
            NodeType::Comment => NodeKind::Comment(rn.text().unwrap_or("").to_owned()),
            NodeType::PI => {
                if let Some(pi) = rn.pi() {
                    NodeKind::ProcessingInstruction {
                        target: pi.target.to_owned(),
                        data: pi.value.unwrap_or("").to_owned(),
                    }
                } else {
                    continue;
                }
            }
            NodeType::Element => {
                let local_name = rn.tag_name().name().to_owned();
                let namespace_uri = rn.tag_name().namespace().map(ToOwned::to_owned);
                let prefix = namespace_uri
                    .as_deref()
                    .and_then(|uri| rn.lookup_prefix(uri))
                    .map(ToOwned::to_owned);
                let qname = match &prefix {
                    Some(p) if !p.is_empty() => format!("{p}:{local_name}"),
                    _ => local_name.clone(),
                };

                // Extract namespace declarations introduced or overridden on this element
                let parent_ns: Vec<(Option<&str>, &str)> = rn
                    .parent_element()
                    .map(|p| p.namespaces().map(|n| (n.name(), n.uri())).collect())
                    .unwrap_or_default();
                let mut ns_decls = Vec::new();
                for ns in rn.namespaces() {
                    let pair = (ns.name(), ns.uri());
                    if !parent_ns.contains(&pair) {
                        ns_decls.push((ns.name().map(ToOwned::to_owned), ns.uri().to_owned()));
                    }
                }

                let mut attrs = Vec::new();
                for a in rn.attributes() {
                    let a_local = a.name().to_owned();
                    let a_ns = a.namespace().map(ToOwned::to_owned);
                    let a_prefix = a_ns
                        .as_deref()
                        .and_then(|uri| rn.lookup_prefix(uri))
                        .map(ToOwned::to_owned);
                    let a_qname = match &a_prefix {
                        Some(p) if !p.is_empty() => format!("{p}:{a_local}"),
                        _ => a_local.clone(),
                    };
                    attrs.push(Attr {
                        name: a_qname,
                        local_name: a_local,
                        prefix: a_prefix,
                        namespace_uri: a_ns,
                        value: a.value().to_owned(),
                    });
                }

                NodeKind::Element(ElementData {
                    name: qname,
                    local_name,
                    prefix,
                    namespace_uri,
                    attrs,
                    ns_decls,
                })
            }
        };

        let new_id = doc.alloc(kind);
        doc.append_child(frame.parent_id, new_id);

        if rn.is_element() {
            let children: Vec<_> = rn.children().collect();
            for child in children.into_iter().rev() {
                stack.push(Frame {
                    parent_id: new_id,
                    ro_node: child,
                    depth: frame.depth + 1,
                });
            }
        }
    }

    doc.finalize()?;
    Ok(Arc::new(doc))
}
