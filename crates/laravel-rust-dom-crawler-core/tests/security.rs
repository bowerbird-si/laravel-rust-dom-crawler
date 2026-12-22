//! Security, boundary, and edge-case tests for `laravel-rust-dom-crawler-core`.

use std::sync::Arc;

use laravel_rust_dom_crawler_core::{Crawler, CssSelectorConverter, Error, FieldValue, Limits, upload_error};

#[test]
fn xml_rejects_doctype_and_external_entities() {
    let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE foo [
  <!ENTITY xxe SYSTEM "file:///etc/passwd">
]>
<root>&xxe;</root>"#;

    let err = Crawler::from_xml(xxe, None, None).unwrap_err();
    assert!(
        matches!(err, Error::XmlParse(_)),
        "expected XmlParse, got {err:?}"
    );
}

#[test]
fn xml_rejects_billion_laughs_dtd() {
    let laughs = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [
  <!ENTITY lol "lol">
  <!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
]>
<root>&lol2;</root>"#;

    let err = Crawler::from_xml(laughs, None, None).unwrap_err();
    assert!(
        matches!(err, Error::XmlParse(_)),
        "expected XmlParse, got {err:?}"
    );
}

#[test]
fn html_enforces_max_document_bytes() {
    let limits = Limits::new().with_max_document_bytes(64);
    let mut crawler = Crawler::new(None, None).with_limits(limits);
    let big = format!("<html><body>{}</body></html>", "a".repeat(200));
    let err = crawler.add_html_content(&big, "UTF-8").unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_document_bytes",
            max: 64
        }
    ));
}

#[test]
fn html_enforces_max_nodes() {
    let limits = Limits::new().with_max_nodes(20);
    let mut crawler = Crawler::new(None, None).with_limits(limits);
    let html = format!("<html><body>{}</body></html>", "<span>x</span>".repeat(50));
    let err = crawler.add_html_content(&html, "UTF-8").unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_nodes",
            max: 20
        }
    ));
}

#[test]
fn html_enforces_max_nesting_depth() {
    let limits = Limits::new().with_max_nesting_depth(16);
    let mut crawler = Crawler::new(None, None).with_limits(limits);
    let open = "<div>".repeat(40);
    let close = "</div>".repeat(40);
    let html = format!("<html><body>{open}leaf{close}</body></html>");
    let err = crawler.add_html_content(&html, "UTF-8").unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_nesting_depth",
            max: 16
        }
    ));
}

#[test]
fn xml_enforces_max_nesting_depth() {
    let limits = Limits::new().with_max_nesting_depth(10);
    let mut crawler = Crawler::new(None, None).with_limits(limits);
    let open = "<a>".repeat(25);
    let close = "</a>".repeat(25);
    let xml = format!("<?xml version=\"1.0\"?>{open}x{close}");
    let err = crawler.add_xml_content(&xml).unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_nesting_depth",
            max: 10
        }
    ));
}

#[test]
fn css_selector_enforces_parts_and_nesting_limits() {
    let converter = CssSelectorConverter::html();
    // >512 parts rejected
    let many_classes = format!("div{}", ".a".repeat(520));
    assert!(matches!(
        converter.to_xpath(&many_classes),
        Err(Error::CssSyntax(_))
    ));

    // >16 nested :is() rejected
    let deep_is = format!("{}p{}", ":is(".repeat(18), ")".repeat(18));
    assert!(matches!(converter.to_xpath(&deep_is), Err(Error::CssSyntax(_))));

    // >16 nested :has() rejected
    let deep_has = format!("{}p{}", ":has(".repeat(18), ")".repeat(18));
    assert!(matches!(converter.to_xpath(&deep_has), Err(Error::CssSyntax(_))));
}

#[test]
fn xpath_enforces_step_budget() {
    let limits = Limits::new().with_max_xpath_steps(5);
    let mut crawler = Crawler::new(None, None).with_limits(limits);
    crawler
        .add_html_content(
            "<html><body><div><p>1</p><p>2</p><p>3</p><p>4</p><p>5</p></div></body></html>",
            "UTF-8",
        )
        .unwrap();
    let err = crawler.filter_xpath("//p").unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_xpath_steps",
            max: 5
        }
    ));
}

#[test]
fn add_node_deduplicates_and_rejects_cross_document_nodes() {
    let c1 = Crawler::from_html("<html><body><p>A</p><p>B</p></body></html>", None, None).unwrap();
    let c2 = Crawler::from_html("<html><body><p>C</p></body></html>", None, None).unwrap();

    let doc1 = Arc::clone(c1.document().unwrap());
    let doc2 = Arc::clone(c2.document().unwrap());
    let ps = c1.filter("p").unwrap();
    let first_p = ps.node(0).unwrap();
    let second_p = ps.node(1).unwrap();
    let other_p = c2.filter("p").unwrap().node(0).unwrap();

    let mut manual = Crawler::new(None, None);
    manual.add_crawler_node(Arc::clone(&doc1), first_p).unwrap();
    manual.add_crawler_node(Arc::clone(&doc1), first_p).unwrap(); // deduplicated
    manual
        .add_crawler_nodes(Arc::clone(&doc1), [first_p, second_p])
        .unwrap();
    assert_eq!(manual.count(), 2);

    let err = manual.add_crawler_node(doc2, other_p).unwrap_err();
    assert_eq!(err, Error::CrossDocumentNode);
}

#[test]
fn file_form_field_upload_copies_and_cleans_up_temp_file() {
    let src = std::env::temp_dir().join(format!("dom-crawler-test-upload-{}.txt", std::process::id()));
    std::fs::write(&src, b"synthetic upload payload").unwrap();

    let crawler = Crawler::from_html(
        "<html><body><form action=\"/upload\" method=\"post\"><input type=\"file\" name=\"doc\"><button type=\"submit\">Go</button></form></body></html>",
        Some("https://example.com/"),
        None,
    )
    .unwrap();
    let mut form = crawler.select_button("Go").unwrap().form(None, None).unwrap();
    let tmp_path;
    {
        let field = form.get_field_mut("doc").unwrap();
        let file_field = field.as_file_mut().unwrap();
        file_field.upload(Some(src.to_str().unwrap()));
        match file_field.value() {
            FieldValue::File(f) => {
                assert_eq!(f.error, upload_error::OK);
                assert_eq!(f.size, 24);
                assert!(f.tmp_name.ends_with(".txt"));
                assert!(std::path::Path::new(&f.tmp_name).is_file());
                tmp_path = std::path::PathBuf::from(f.tmp_name);
            }
            other => panic!("expected File value, got {other:?}"),
        }
    }
    drop(form);
    assert!(
        !tmp_path.exists(),
        "temporary upload copy should be removed when form drops"
    );
    let _ = std::fs::remove_file(&src);
}
