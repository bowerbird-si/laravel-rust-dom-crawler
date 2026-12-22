//! The behaviours the port keeps on purpose where PHP answers otherwise. Each test names PHP's
//! answer; `parity.toml` and the README's "Differences from PHP" list them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel_rust_dom_crawler_core::{Crawler, Error};

/// The HTML of a document, without the `<html><head></head><body>` frame the parser adds.
fn body_of(content: &str) -> String {
    let html = Crawler::from_html(content, None, None)
        .expect("the HTML parses")
        .outer_html()
        .expect("the root has nodes");
    html.replace("<html><head></head><body>", "")
        .replace("</body></html>", "")
}

/// PHP's HTML5 parser (lexbor) drops everything that follows `<area>`, `<base>`, `<basefont>`,
/// `<col>`, `<frame>`, `<input>`, `<link>` or `<param>` inside SVG or MathML, and everything that
/// follows `<isindex>`: for the documents below it answers `<svg><base href="/x/"></svg>`,
/// `<svg><col></svg>`, `<svg><input></svg>`, `<math><param></math>` and `<div><isindex></div>`.
/// html5ever follows the WHATWG algorithm and keeps it.
#[test]
fn svg_and_mathml_keep_what_follows_the_tags_phps_parser_drops() {
    assert_eq!(
        body_of("<svg><base href=\"/x/\"><circle/></svg>"),
        "<svg><base href=\"/x/\"><circle></circle></svg>"
    );
    assert_eq!(
        body_of("<svg><col><rect/></svg>"),
        "<svg><col><rect></rect></svg>"
    );
    assert_eq!(
        body_of("<svg><input><text>t</text></svg>"),
        "<svg><input><text>t</text></svg>"
    );
    assert_eq!(
        body_of("<math><param><mn>2</mn></math>"),
        "<math><param><mn>2</mn></math>"
    );
    assert_eq!(
        body_of("<div><isindex><b>x</b></div>"),
        "<div><isindex><b>x</b></div>"
    );
}

/// PHP's HTML5 parser (lexbor) rebuilds an element of its list of active formatting elements, with
/// the text it held, inside a `<textarea>` that follows it: for the document below it answers
/// `<div><b>x</b></div><textarea><b>x</b></textarea>`. The WHATWG algorithm keeps the text alone.
#[test]
fn textarea_keeps_its_text_without_the_formatting_element_php_rebuilds() {
    assert_eq!(
        body_of("<div><b>x</div><textarea>x</textarea>"),
        "<div><b>x</b></div><textarea>x</textarea>"
    );
}

/// PHP's `loadXML()` fails without a word for malformed XML, and the crawler stays empty: for an
/// unclosed element, a mismatched end tag, two roots, an undefined entity or a name that is not
/// an XML name, `html()` throws "The current node list is empty.". The port answers
/// `Error::XmlParse`.
#[test]
fn malformed_xml_is_an_error_where_php_leaves_an_empty_crawler() {
    for xml in [
        "<root><a>1</a>",
        "<root><a>1</b></root>",
        "<root/><root2/>",
        "<root><a>&foo;</a></root>",
        "<root><1a>1</1a></root>",
    ] {
        assert!(
            matches!(Crawler::from_xml(xml, None, None), Err(Error::XmlParse(_))),
            "{xml}"
        );
    }
}

/// PHP reads a DTD and expands the entities it declares: for the second document below its text
/// is `x`. The port answers `Error::XmlParse` for every DTD (see also `tests/security.rs`).
#[test]
fn a_dtd_is_an_error_whether_or_not_it_declares_entities() {
    for xml in [
        "<!DOCTYPE root><root><a>1</a></root>",
        "<!DOCTYPE root [<!ENTITY e \"x\">]><root><a>&e;</a></root>",
    ] {
        assert!(
            matches!(Crawler::from_xml(xml, None, None), Err(Error::XmlParse(_))),
            "{xml}"
        );
    }
}

/// libxml2 reads an element, or an attribute, whose prefix the document never declares by its
/// name, `p:foo`, without a namespace. The port answers `Error::XmlParse`.
#[test]
fn an_undeclared_namespace_prefix_is_an_error() {
    for xml in ["<root><p:foo>1</p:foo></root>", "<root><a p:x=\"1\">1</a></root>"] {
        assert!(
            matches!(Crawler::from_xml(xml, None, None), Err(Error::XmlParse(_))),
            "{xml}"
        );
    }
}

/// PHP stops with a fatal `Error` (`Call to undefined method DOMText::getAttribute()`) when
/// `extract()` asks an attribute of a node that is not an element. The port gives an empty string.
#[test]
fn extract_gives_an_empty_string_for_an_attribute_of_a_text_node() {
    let crawler = Crawler::from_html("<p>t</p>", None, None).expect("the HTML parses");
    let texts = crawler.filter_xpath("//p/text()").expect("the text nodes select");
    assert_eq!(texts.extract(&["lang", "_text"]), [["", "t"]]);
}

/// PHP's HTML parser (lexbor) has no character for the second half of Shift_JIS, the pairs whose
/// lead byte is `E1` to `FB`: for `<p>` followed by `FA 40` and `<p>` it answers `U+FFFD` and `@`,
/// and for `E2 82 AC` it answers `U+FFFD` and `ぎ`. The Encoding Standard reads `ⅰ`, and `竄`
/// followed by `ｬ`.
#[test]
fn shift_jis_is_read_with_the_characters_of_the_encoding_standard() {
    let text = |bytes: &[u8]| {
        let mut crawler = Crawler::new(None, None);
        crawler
            .add_html_bytes(bytes, "shift_jis")
            .expect("the HTML parses");
        crawler
            .filter("p")
            .expect("`p` is a selector")
            .text(false)
            .expect("there is a `p`")
    };
    assert_eq!(text(b"<p>\xFA\x40</p>"), "\u{2170}");
    assert_eq!(text(b"<p>\xE2\x82\xAC</p>"), "\u{7AC4}\u{FF6C}");
}

/// The `replacement` encoding, which the labels `hz-gb-2312`, `iso-2022-cn` and `csiso2022kr`
/// name, reads a whole input as one `U+FFFD` in the Encoding Standard: the port answers that
/// character. PHP's parser reads nothing: for the document below it answers an empty text.
#[test]
fn the_replacement_encoding_is_one_replacement_character() {
    let mut crawler = Crawler::new(None, None);
    crawler
        .add_content_bytes(b"<meta charset=\"hz-gb-2312\"><p>x</p>", None)
        .expect("the HTML parses");
    assert_eq!(crawler.filter("p").expect("`p` is a selector").count(), 0);
    assert_eq!(crawler.text(false).expect("the root has nodes"), "\u{FFFD}");
}

/// PHP reads XML declared `encoding="UTF-7"` through libxml2: for the document below it answers
/// `é`. The Encoding Standard has no UTF-7, so the port answers `Error::XmlParse`.
#[test]
fn xml_in_an_encoding_the_standard_does_not_know_is_an_error() {
    let error = Crawler::from_bytes(
        b"<?xml version=\"1.0\" encoding=\"UTF-7\"?><r><p>+AOk-</p></r>",
        None,
        None,
        None,
    )
    .expect_err("UTF-7 is not an encoding of the standard");
    assert!(
        matches!(error, Error::XmlParse(ref message) if message == "Unsupported encoding 'UTF-7'."),
        "{error}"
    );
}
