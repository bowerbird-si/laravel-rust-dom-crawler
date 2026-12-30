//! Safe, bounded XML parser backed by `roxmltree` with DTD and external entities disabled.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roxmltree::{Document as RoDoc, NodeType, ParsingOptions};

use crate::dom::arena::{Attr, Document, ElementData, MANY_NAMESPACES, NodeId, NodeKind, XML_NAMESPACE_URI};
use crate::dom::charset::declared_encoding;
use crate::error::{Error, Result};
use crate::limits::Limits;

// Keep namespace diagnostics independent of the reader's Display implementation.
fn xml_message(error: roxmltree::Error) -> String {
    use roxmltree::Error as Xml;
    match error {
        Xml::InvalidXmlPrefixUri(pos) => format!("wrong URI for prefix 'xml' at {pos}"),
        Xml::UnexpectedXmlUri(pos) => format!("only 'xml' may use the XML namespace URI at {pos}"),
        Xml::UnexpectedXmlnsUri(pos) => format!("reserved xmlns URI at {pos}"),
        Xml::InvalidElementNamePrefix(pos) => format!("reserved prefix 'xmlns' at {pos}"),
        Xml::DuplicatedNamespace(name, pos) if name.is_empty() => {
            format!("duplicate default namespace at {pos}")
        }
        Xml::DuplicatedNamespace(name, pos) => format!("duplicate namespace '{name}' at {pos}"),
        Xml::UnknownNamespace(name, pos) => format!("undeclared prefix '{name}' at {pos}"),
        Xml::DuplicatedAttribute(name, pos) => format!("duplicate attribute '{name}' at {pos}"),
        other => other.to_string(),
    }
}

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

    let options = || ParsingOptions {
        allow_dtd: false,
        nodes_limit: u32::try_from(limits.max_nodes).unwrap_or(u32::MAX),
        entity_resolver: None,
    };
    let budget = content.len().saturating_mul(4).max(1_000_000);
    let copy = check_namespaces(effective, budget)?;
    let parsed = match RoDoc::parse_with_options(effective, options()) {
        // `roxmltree` 0.21 refuses the element where its misreading of `z:xmlns` as a declaration
        // of the default namespace clashes: with a real one, or with a value only the `xml`
        // prefix may name. Such a document parses once the attribute is named `z:xmln-` in the
        // copy `roxmltree` reads; the element is still read from `effective`, where it keeps
        // its name, and every byte of the copy is where it is in `effective`.
        Err(
            error @ (roxmltree::Error::DuplicatedNamespace(..)
            | roxmltree::Error::UnexpectedXmlUri(_)
            | roxmltree::Error::UnexpectedXmlnsUri(_)),
        ) => match &copy {
            Some(copy) => RoDoc::parse_with_options(copy, options()),
            None => Err(error),
        },
        parsed => parsed,
    };
    let ro = parsed.map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => Error::LimitExceeded {
            limit: "max_nodes",
            max: limits.max_nodes,
        },
        other => Error::XmlParse(xml_message(other)),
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
        if rn.is_element() {
            let element = element_data(effective, rn, &doc, frame.parent_id);
            let new_id = doc.alloc(NodeKind::Element(element));
            doc.append_child(frame.parent_id, new_id);
            let children: Vec<_> = rn.children().collect();
            for child in children.into_iter().rev() {
                stack.push(Frame {
                    parent_id: new_id,
                    ro_node: child,
                    depth: frame.depth + 1,
                });
            }
            continue;
        }

        let kinds = match rn.node_type() {
            NodeType::Root => continue,
            NodeType::Text => character_data_nodes(effective, rn),
            NodeType::Comment => vec![NodeKind::Comment(rn.text().unwrap_or("").to_owned())],
            NodeType::PI => match rn.pi() {
                Some(pi) => vec![NodeKind::ProcessingInstruction {
                    target: pi.target.to_owned(),
                    data: pi.value.unwrap_or("").to_owned(),
                }],
                None => continue,
            },
            NodeType::Element => continue,
        };
        for kind in kinds {
            if doc.len() >= limits.max_nodes {
                return Err(Error::LimitExceeded {
                    limit: "max_nodes",
                    max: limits.max_nodes,
                });
            }
            let new_id = doc.alloc(kind);
            doc.append_child(frame.parent_id, new_id);
        }
    }

    // libxml2 records the encoding the declaration names as the document's encoding, and
    // `saveHTML()` then writes characters beyond ASCII as they are; without one it writes them as
    // `&#xHH;`.
    doc.set_numeric_char_refs(declared_encoding(content.as_bytes()).is_none());
    doc.finalize()?;
    Ok(Arc::new(doc))
}

/// The element as libxml2 keeps it: its name, its attributes and its namespace declarations as
/// the start tag writes them, each namespace read from the declarations in scope, which are the
/// element's own, the last first, and else the nearest declared above it: `parent_id` is the
/// element or the document it will hang under, as it is not linked yet. `roxmltree` is not asked
/// for any of it: it reports only what it resolves, and it resolves wrong an attribute such as
/// `p:xmlns`, which it takes for a declaration of the default namespace.
fn element_data(input: &str, rn: roxmltree::Node<'_, '_>, doc: &Document, parent_id: NodeId) -> ElementData {
    let (name, written) = start_tag(input, rn.range().start);
    let mut own: Vec<(Option<&str>, String)> = Vec::new();
    for attr in &written {
        if let Some(declared) = declares(attr.name) {
            let uri = attribute_value(attr.value);
            // A declaration with a prefix and no URI declares nothing: libxml2 drops it, as it
            // does `xmlns:xml`, whose prefix is bound on its own. `xmlns=""` ends the default
            // namespace, and libxml2 keeps the declaration.
            if declared != Some("xml") && (declared.is_none() || !uri.is_empty()) {
                own.push((declared, uri));
            }
        }
    }
    // What the element declares is read once for each lookup when it declares many.
    let declared: HashMap<Option<&str>, &str> = if own.len() > MANY_NAMESPACES {
        own.iter()
            .map(|(prefix, uri)| (prefix.as_deref(), uri.as_str()))
            .collect()
    } else {
        HashMap::new()
    };
    let namespace_of = |prefix: Option<&str>| {
        let declared_here = if declared.is_empty() {
            own.iter()
                .rev()
                .find(|(declared, _)| declared.as_deref() == prefix)
                .map(|(_, uri)| uri.as_str())
        } else {
            declared.get(&prefix).copied()
        };
        declared_here
            .or_else(|| doc.namespace_in_scope_on(parent_id, prefix))
            .or_else(|| (prefix == Some("xml")).then_some(XML_NAMESPACE_URI))
            .map(ToOwned::to_owned)
    };
    let (prefix, local_name) = match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    };
    // An empty URI is no namespace.
    let namespace_uri = namespace_of(prefix).filter(|uri| !uri.is_empty());
    let attrs = written
        .iter()
        .filter(|attr| declares(attr.name).is_none())
        .map(|attr| {
            let (a_prefix, local_name) = match attr.name.split_once(':') {
                Some((a_prefix, local)) => (Some(a_prefix), local),
                None => (None, attr.name),
            };
            Attr {
                name: attr.name.to_owned(),
                local_name: local_name.to_owned(),
                prefix: a_prefix.map(ToOwned::to_owned),
                // An attribute without a prefix has no namespace, whatever is the default one in scope.
                namespace_uri: a_prefix.and_then(|a_prefix| namespace_of(Some(a_prefix))),
                value: attribute_value(attr.value),
            }
        })
        .collect();
    ElementData {
        name: name.to_owned(),
        local_name: local_name.to_owned(),
        prefix: prefix.map(ToOwned::to_owned),
        namespace_uri,
        attrs,
        ns_decls: own
            .into_iter()
            .map(|(prefix, uri)| (prefix.map(ToOwned::to_owned), uri))
            .collect(),
    }
}

/// Charge each declaring element for the distinct prefixes in scope, including the default.
/// Also prepare the fallback copy for prefixed attributes that roxmltree reads as declarations.
fn check_namespaces(content: &str, budget: usize) -> Result<Option<String>> {
    if !content.contains("xmlns") {
        return Ok(None);
    }
    let mut remaining = budget;
    let mut depth = 0usize;
    let mut scope = HashSet::new();
    // Shadowing changes the binding but not the count. Only first bindings need undoing.
    let mut bindings = Vec::new();
    let bytes = content.as_bytes();
    let mut copy: Option<String> = None;
    let mut kept_from = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let after = |end: &str| {
            content[i..]
                .find(end)
                .map_or(bytes.len(), |at| i + at + end.len())
        };
        if bytes[i..].starts_with(b"<!--") {
            i = after("-->");
        } else if bytes[i..].starts_with(b"<![CDATA[") {
            i = after("]]>");
        } else if bytes[i..].starts_with(b"<?") {
            i = after("?>");
        } else {
            // A tag: past its name, then its attributes, each with its value skipped whole.
            let closing = bytes.get(i + 1) == Some(&b'/');
            let mut declaring = false;
            i += 1 + usize::from(closing);
            while i < bytes.len() && !is_xml_space(bytes[i]) && !matches!(bytes[i], b'>' | b'/') {
                i += 1;
            }
            loop {
                while i < bytes.len() && is_xml_space(bytes[i]) {
                    i += 1;
                }
                match bytes.get(i) {
                    None | Some(b'>' | b'/') => break,
                    _ => {}
                }
                let name_start = i;
                while i < bytes.len() && !is_xml_space(bytes[i]) && !matches!(bytes[i], b'=' | b'>') {
                    i += 1;
                }
                let name = &content[name_start..i];
                let prefixed = name.ends_with(":xmlns");
                if let Some(prefix) = declares(name).or_else(|| prefixed.then_some(None)) {
                    declaring = true;
                    if scope.insert(prefix) {
                        bindings.push((depth, prefix));
                    }
                }
                if prefixed {
                    let out = copy.get_or_insert_with(|| String::with_capacity(content.len()));
                    out.push_str(&content[kept_from..i - "xmlns".len()]);
                    out.push_str("xmln-");
                    kept_from = i;
                }
                while i < bytes.len() && is_xml_space(bytes[i]) {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'=') {
                    i += 1;
                    while i < bytes.len() && is_xml_space(bytes[i]) {
                        i += 1;
                    }
                    if let Some(&quote) = bytes.get(i).filter(|byte| matches!(byte, b'"' | b'\'')) {
                        i = content[i + 1..]
                            .find(quote as char)
                            .map_or(bytes.len(), |at| i + 1 + at + 1);
                    }
                }
            }
            if declaring {
                remaining = remaining.checked_sub(scope.len()).ok_or(Error::LimitExceeded {
                    limit: "max_namespaces",
                    max: budget,
                })?;
            }
            if closing {
                depth = depth.saturating_sub(1);
            }
            if closing || bytes.get(i) == Some(&b'/') {
                while let Some(&(level, prefix)) = bindings.last() {
                    if level != depth {
                        break;
                    }
                    scope.remove(&prefix);
                    bindings.pop();
                }
            } else {
                depth += 1;
            }
        }
    }
    Ok(copy.map(|mut copy| {
        copy.push_str(&content[kept_from..]);
        copy
    }))
}

/// An attribute of a start tag as written: its name and the text between its quotes.
struct WrittenAttr<'a> {
    name: &'a str,
    value: &'a str,
}

/// The name of the start tag that begins at `at`, the `<` of the tag, and its attributes in
/// order as written.
fn start_tag(input: &str, at: usize) -> (&str, Vec<WrittenAttr<'_>>) {
    let bytes = input.as_bytes();
    let name_start = if bytes.get(at) == Some(&b'<') { at + 1 } else { at };
    let mut i = name_start;
    while i < bytes.len() && !is_xml_space(bytes[i]) && !matches!(bytes[i], b'>' | b'/') {
        i += 1;
    }
    let name = &input[name_start..i];
    let mut attrs = Vec::new();
    loop {
        while i < bytes.len() && is_xml_space(bytes[i]) {
            i += 1;
        }
        match bytes.get(i) {
            None | Some(b'>' | b'/') => break,
            _ => {}
        }
        let name_start = i;
        while i < bytes.len() && !is_xml_space(bytes[i]) && bytes[i] != b'=' {
            i += 1;
        }
        let attr_name = &input[name_start..i];
        while i < bytes.len() && is_xml_space(bytes[i]) {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            break;
        }
        i += 1;
        while i < bytes.len() && is_xml_space(bytes[i]) {
            i += 1;
        }
        let Some(&quote) = bytes.get(i).filter(|byte| matches!(byte, b'"' | b'\'')) else {
            break;
        };
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        attrs.push(WrittenAttr {
            name: attr_name,
            value: &input[value_start..i],
        });
        i += 1;
    }
    (name, attrs)
}

/// A name that declares a namespace: the prefix it declares, `None` for the default namespace.
fn declares(name: &str) -> Option<Option<&str>> {
    match name.strip_prefix("xmlns") {
        Some("") => Some(None),
        Some(declared) if declared.starts_with(':') => Some(Some(&declared[1..])),
        _ => None,
    }
}

/// The value of an attribute as an XML reader normalizes it: its references replaced, and a
/// blank that is not one read as a space.
fn attribute_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find(['&', '\t', '\n', '\r']) {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        if after.starts_with('&')
            && let Some(end) = after[1..].find(';')
        {
            push_reference(&after[1..1 + end], &mut out);
            rest = &after[end + 2..];
        } else {
            // A CRLF is one line end, so one blank.
            out.push(' ');
            rest = after.strip_prefix("\r\n").unwrap_or(&after[1..]);
        }
    }
    out.push_str(rest);
    out
}

const fn is_xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// The nodes of a run of character data as libxml2 makes them: the text up to each `<![CDATA[`
/// as a text node, then a node for the section alone. `roxmltree` reads the whole run as one
/// text node, whose range is that of its first part.
fn character_data_nodes(input: &str, rn: roxmltree::Node<'_, '_>) -> Vec<NodeKind> {
    let end = rn.next_sibling().map_or_else(
        || match rn.parent() {
            Some(parent) if parent.is_element() => input[..parent.range().end]
                .rfind('<')
                .unwrap_or(parent.range().end),
            _ => input.len(),
        },
        |next| next.range().start,
    );
    const OPEN: &str = "<![CDATA[";
    let mut at = rn.range().start;
    let mut nodes = Vec::new();
    while at < end {
        let rest = &input[at..end];
        if let Some(after) = rest.strip_prefix(OPEN) {
            let close = after.find("]]>").unwrap_or(after.len());
            nodes.push(NodeKind::CData(line_ends(&after[..close])));
            at += OPEN.len() + close + "]]>".len();
        } else {
            let stop = rest.find(OPEN).unwrap_or(rest.len());
            if stop > 0 {
                nodes.push(NodeKind::Text(character_references(&line_ends(&rest[..stop]))));
            }
            at += stop;
        }
    }
    nodes
}

/// A carriage return and a CRLF as one line feed, as an XML reader normalizes line ends.
fn line_ends(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    }
}

/// Character data with its references replaced.
fn character_references(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let Some(end) = after.find(';') else {
            break;
        };
        push_reference(&after[..end], &mut out);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Appends what the reference between `&` and `;` names, `name`: the five entities and the
/// character references, the only ones a document without a DTD has.
fn push_reference(name: &str, out: &mut String) {
    let number = |digits: &str, radix: u32| u32::from_str_radix(digits, radix).ok().and_then(char::from_u32);
    let character = match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        name if name.starts_with("#x") || name.starts_with("#X") => number(&name[2..], 16),
        name if name.starts_with('#') => number(&name[1..], 10),
        _ => None,
    };
    match character {
        Some(character) => out.push(character),
        None => {
            out.push('&');
            out.push_str(name);
            out.push(';');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_xml;
    use crate::dom::arena::NodeKind;
    use crate::limits::Limits;
    use crate::{Crawler, EvalResult, ScalarValue};

    #[test]
    fn namespace_diagnostics_include_the_offending_position() {
        for (xml, message) in [
            (
                r#"<a xmlns:q="http://www.w3.org/XML/1998/namespace"/>"#,
                "only 'xml' may use the XML namespace URI at 1:4",
            ),
            (
                r#"<a xmlns:p="urn:p" xmlns="http://www.w3.org/XML/1998/namespace"/>"#,
                "only 'xml' may use the XML namespace URI at 1:20",
            ),
            (r#"<a xmlns:xml="urn:x"/>"#, "wrong URI for prefix 'xml' at 1:4"),
            (r#"<a xmlns:xml=""/>"#, "wrong URI for prefix 'xml' at 1:4"),
            (
                r#"<a xmlns:p="urn:p" xmlns="http://www.w3.org/2000/xmlns/"/>"#,
                "reserved xmlns URI at 1:20",
            ),
            (
                r#"<a xmlns:q="urn:a" xmlns:q="urn:b"/>"#,
                "duplicate namespace 'q' at 1:20",
            ),
            (
                r#"<a xmlns:p="urn:p" xmlns="urn:a" xmlns="urn:b"/>"#,
                "duplicate default namespace at 1:34",
            ),
            (r#"<a b="1" b="2"/>"#, "duplicate attribute 'b' at 1:10"),
            (
                r#"<a xmlns:p="urn:x" xmlns:q="urn:x" p:b="1" q:b="2"/>"#,
                "duplicate attribute 'b' at 1:44",
            ),
            (r#"<xmlns:q/>"#, "reserved prefix 'xmlns' at 1:2"),
            (r#"<a><q:b/></a>"#, "undeclared prefix 'q' at 1:5"),
            (r#"<a q:b="1"/>"#, "undeclared prefix 'q' at 1:4"),
        ] {
            let error = parse_xml(xml, &Limits::new()).err().expect("invalid XML");
            assert_eq!(error.to_string(), format!("XML parse error: {message}"), "{xml}");
        }
    }

    /// The scalars `xpath` gives on `crawler`.
    fn scalars(crawler: &Crawler, xpath: &str) -> Vec<ScalarValue> {
        match crawler.evaluate(xpath).expect("the expression evaluates") {
            EvalResult::Scalars(values) => values,
            _ => panic!("`{xpath}` gives scalars"),
        }
    }

    /// The document element as PHP's `saveXML($node)` writes it.
    fn saved(xml: &str) -> String {
        let doc = parse_xml(xml, &Limits::new()).expect("the XML parses");
        doc.outer_html(doc.document_element().expect("a document element"))
    }

    #[test]
    fn limit_xml_namespace_declarations() {
        let declarations = (0..1000)
            .map(|i| format!(" xmlns:p{i}='urn:{i}'"))
            .collect::<String>();
        let repeated = "<a xmlns:p0='urn:other'/>".repeat(999);
        let document = |extra: &str| format!("<r><b{declarations}>{repeated}</b>{extra}</r>");
        assert!(parse_xml(&document(""), &Limits::new()).is_ok());
        assert!(matches!(
            parse_xml(&document("<c xmlns:q='q'/>"), &Limits::new()),
            Err(super::Error::LimitExceeded {
                limit: "max_namespaces",
                max: 1_000_000
            })
        ));

        let mut larger = document("<c xmlns:q='q'/>");
        larger.push_str(&" ".repeat(250_001 - larger.len()));
        assert!(parse_xml(&larger, &Limits::new()).is_ok());

        let xml = "<r xmlns:p='p'><!--<x xmlns:j='j'/>--><![CDATA[<a/>]]><?i a?><a xmlns:q='q' a='>'/><b xmlns:p='b'/></r>";
        assert!(super::check_namespaces(xml, 4).is_ok());
        assert!(super::check_namespaces(xml, 3).is_err());
    }

    /// libxml2 keeps a document as it is written: the prefix of each name, where a URI in scope
    /// under another prefix, or as the default namespace, would do; and every namespace
    /// declaration on the element that writes it, used or not, before its attributes.
    #[test]
    fn names_and_declarations_stay_as_written() {
        assert_eq!(
            saved(
                r#"<r xmlns:p="urn:p" xmlns="urn:d"><p:a xmlns:q="urn:q" xmlns="urn:e"><q:b>t</q:b><c/></p:a></r>"#
            ),
            r#"<r xmlns:p="urn:p" xmlns="urn:d"><p:a xmlns:q="urn:q" xmlns="urn:e"><q:b>t</q:b><c></c></p:a></r>"#
        );
        assert_eq!(
            saved(r#"<中 xmlns="urn:empty" xmlns:xlink="urn:p"><中 xmlns:q="urn:empty" n0=" "/></中>"#),
            r#"<中 xmlns="urn:empty" xmlns:xlink="urn:p"><中 xmlns:q="urn:empty" n0=" "></中></中>"#
        );
        // Declarations come before attributes, whatever their order in the tag.
        assert_eq!(
            saved(r#"<r xmlns:p="urn:p"><a y="2" xmlns="urn:d" x="1" p:b="3"/></r>"#),
            r#"<r xmlns:p="urn:p"><a xmlns="urn:d" y="2" x="1" p:b="3"></a></r>"#
        );
        // A document with no `xmlns:` has its default namespace renamed away, as Symfony does.
        assert_eq!(
            saved(r#"<r><a y="2" xmlns="urn:d" x="1"/></r>"#),
            r#"<r><a y="2" ns="urn:d" x="1"></a></r>"#
        );
        // A document with no `xmlns:` has its default namespace renamed away, as Symfony does.
        assert_eq!(
            saved(r#"<r><a y="2" xmlns="urn:d" x="1"/></r>"#),
            r#"<r><a y="2" ns="urn:d" x="1"></a></r>"#
        );
        assert_eq!(
            saved(r#"<r xmlns="urn:d"><b xmlns=""><c/></b></r>"#),
            r#"<r ns="urn:d"><b ns=""><c></c></b></r>"#
        );
        // `xmlns=""` ends the default namespace and stays; a name without a prefix matches the
        // element and what is below it again, not `r`, which keeps the default namespace.
        assert_eq!(
            saved(r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:a><b xmlns=""><c/></b></p:a></r>"#),
            r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:a><b xmlns=""><c></c></b></p:a></r>"#
        );
        let crawler = Crawler::from_xml(
            r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:a><b xmlns=""><c/></b></p:a></r>"#,
            None,
            None,
        )
        .expect("the XML parses");
        assert_eq!(
            scalars(&crawler, "count(//b | //c | //r | //p:a)"),
            [ScalarValue::Number(3.0)]
        );
    }

    /// A declaration with a prefix and no URI declares nothing: libxml2 drops it, and the prefix
    /// stays bound to what encloses it. It drops `xmlns:xml` too, whose prefix is bound on its own.
    #[test]
    fn a_declaration_without_a_uri_declares_nothing() {
        assert_eq!(
            saved(r#"<r xmlns:q="urn:d"><a xmlns:q=""><q:b>x</q:b></a></r>"#),
            r#"<r xmlns:q="urn:d"><a><q:b>x</q:b></a></r>"#
        );
        assert_eq!(
            saved(r#"<r xmlns:xml="http://www.w3.org/XML/1998/namespace" xml:lang="en"><e/></r>"#),
            r#"<r xml:lang="en"><e></e></r>"#
        );
    }

    /// Only `xmlns` and `xmlns:prefix` declare a namespace. An attribute such as `z:xmlns` is an
    /// attribute: PHP writes `<a xmlns="urn:d" z:xmlns="urn:x">`, `d` below it takes the default
    /// namespace of `a`, not of the attribute's value, and neither a value that names the
    /// namespace of the `xml` prefix nor a comment that spells the attribute makes a difference.
    #[test]
    fn an_attribute_named_xmlns_after_a_prefix_declares_nothing() {
        assert_eq!(
            saved(r#"<r xmlns:z="urn:z"><a z:xmlns="urn:x" xmlns="urn:d"><z:c/><d/></a></r>"#),
            r#"<r xmlns:z="urn:z"><a xmlns="urn:d" z:xmlns="urn:x"><z:c></z:c><d></d></a></r>"#
        );
        assert_eq!(
            saved(
                r#"<r xmlns:z="urn:z"><!-- z:xmlns="urn:x" --><a z:xmlns="http://www.w3.org/XML/1998/namespace" q="z:xmlns="><!-- z:xmlns="urn:d" --></a></r>"#
            ),
            r#"<r xmlns:z="urn:z"><!-- z:xmlns="urn:x" --><a z:xmlns="http://www.w3.org/XML/1998/namespace" q="z:xmlns="><!-- z:xmlns="urn:d" --></a></r>"#
        );
        let with_declaration = Crawler::from_xml(
            r#"<r xmlns:z="urn:z"><a z:xmlns="urn:x" xmlns="urn:d"><z:c/><d/></a></r>"#,
            None,
            None,
        )
        .expect("the XML parses");
        let d = "namespace-uri(//*[local-name() = 'd'])";
        let c = "namespace-uri(//*[local-name() = 'c'])";
        assert_eq!(
            scalars(&with_declaration, d),
            [ScalarValue::String("urn:d".to_owned())]
        );
        assert_eq!(
            scalars(&with_declaration, c),
            [ScalarValue::String("urn:z".to_owned())]
        );
        // Without the real declaration `d` has no namespace: the attribute declared none.
        let without = Crawler::from_xml(
            r#"<r xmlns:z="urn:z"><a z:xmlns="urn:x"><z:c/><d/></a></r>"#,
            None,
            None,
        )
        .expect("the XML parses");
        assert_eq!(scalars(&without, d), [ScalarValue::String(String::new())]);
        assert_eq!(scalars(&without, c), [ScalarValue::String("urn:z".to_owned())]);
    }

    /// A CDATA section is a node of its own, as libxml2 reads it, not part of the text around it;
    /// it is written back as it is. PHP's `//text()` gives `t1`, `c<d&e`, `t2`, `]`, `t3`, `` and
    /// `t4` for the document below, the odd ones CDATA sections.
    #[test]
    fn cdata_sections_are_nodes_of_their_own() {
        let xml = r#"<r>t1<![CDATA[c<d&e]]>t2<![CDATA[]]]>t3<![CDATA[]]>t4</r>"#;
        assert_eq!(saved(xml), r#"<r>t1c<d&et2]t3t4</r>"#);
        let doc = parse_xml(xml, &Limits::new()).expect("the XML parses");
        let crawler = Crawler::from_xml(xml, None, None).expect("the XML parses");
        let texts = crawler.filter_xpath("//text()").expect("the text nodes select");
        let listed: Vec<(bool, String)> = texts
            .nodes()
            .iter()
            .map(|node| {
                let is_cdata = match doc
                    .node(node.node_id().expect("a node"))
                    .expect("in the arena")
                    .kind
                {
                    NodeKind::Text(_) => false,
                    NodeKind::CData(_) => true,
                    ref other => panic!("{other:?}"),
                };
                (is_cdata, node.value(&doc))
            })
            .collect();
        let (is_cdata, values): (Vec<bool>, Vec<String>) = listed.into_iter().unzip();
        assert_eq!(is_cdata, [false, true, false, true, false, true, false]);
        assert_eq!(values, ["t1", "c<d&e", "t2", "]", "t3", "", "t4"]);
    }

    /// References in an attribute value are replaced, and a blank that is not one reads as a
    /// space; libxml2 then writes a carriage return as `&#13;`.
    #[test]
    fn attribute_values_are_normalized() {
        assert_eq!(
            saved("<r a=\"x&#9;y&#10;z&#13;w\" b=\"p\tq\" c=\"&#38;#13;\"/>"),
            "<r a=\"x\ty\nz&#13;w\" b=\"p q\" c=\"&amp;#13;\"></r>"
        );
    }

    /// PHP writes the URI of a namespace as it is, for `&`, which it writes `&#38;`; a value with
    /// double quotes but no single quote goes in single quotes.
    #[test]
    fn namespace_uris_are_written_as_php_writes_them() {
        assert_eq!(
            saved("<r xmlns:q=\"a&#13;b&#9;c&#10;d\" xmlns=\"e&#13;f\"/>"),
            "<r xmlns:q=\"a\rb\tc\nd\" xmlns=\"e\rf\"></r>"
        );
        assert_eq!(
            saved(r#"<r xmlns:q="&lt;&amp;&gt;&apos;&quot;" xmlns="x&apos;&quot;y"/>"#),
            r#"<r xmlns:q="<&#38;>'&quot;" xmlns="x'&quot;y"></r>"#
        );
        assert_eq!(
            saved(r#"<r xmlns:q="a'b'c" xmlns="p&quot;q"/>"#),
            r#"<r xmlns:q="a'b'c" xmlns='p"q'></r>"#
        );
    }

    /// A document whose declaration names no encoding has its characters beyond ASCII written as
    /// `&#xHH;`, in text and in attribute values alike.
    #[test]
    fn without_an_encoding_characters_beyond_ascii_are_references() {
        assert_eq!(
            saved(r#"<r a="é中">t é 😀</r>"#),
            r#"<r a="&#xE9;&#x4E2D;">t &#xE9; &#x1F600;</r>"#
        );
        assert_eq!(
            saved("<?xml version=\"1.0\" encoding=\"UTF-8\"?><r a=\"é中\">t é 😀</r>"),
            r#"<r a="é中">t é 😀</r>"#
        );
    }
}
