//! Compile-checks and runs the recipes documented in `docs/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use indexmap::IndexMap;
use laravel_rust_dom_crawler::{
    Crawler, CssSelectorConverter, EvalResult, InputValue, Limits, ScalarValue, UriResolver,
};

#[test]
fn doc_selectors_and_xpath_examples() {
    let html = CssSelectorConverter::html();
    assert_eq!(
        html.to_xpath("ul.nav > li:nth-child(2n)").unwrap(),
        "descendant-or-self::ul[@class and contains(concat(' ', normalize-space(@class), ' '), ' nav ')]/*[(name() = 'li') and (position() >= 0 and (position()) mod 2 = 0)]"
    );
    assert_eq!(
        html.to_xpath_with_prefix("section:has(> h2)", "").unwrap(),
        "section[./h2[1]]"
    );

    let xml = CssSelectorConverter::xml();
    assert_eq!(xml.to_xpath("Item").unwrap(), "descendant-or-self::Item");

    let doc_html = "<html><body><ul><li>A</li><li>B</li><li>C</li></ul></body></html>";
    let crawler = Crawler::from_html(doc_html, None, None).unwrap();
    match crawler.evaluate("count(//li)").unwrap() {
        EvalResult::Scalars(values) => {
            assert_eq!(values.first(), Some(&ScalarValue::Number(3.0)));
        }
        _ => panic!("expected scalar count"),
    }
}

#[test]
fn doc_forms_and_links_examples() {
    assert_eq!(
        UriResolver::resolve("../faq.html", Some("https://example.com/docs/v1/page.html")).unwrap(),
        "https://example.com/docs/faq.html"
    );
    assert_eq!(
        UriResolver::resolve("//cdn.example.com/app.js", Some("https://example.com/")).unwrap(),
        "https://cdn.example.com/app.js"
    );

    let html = r#"<html><body>
        <form action="/settings" method="post">
            <input name="user[name]" value="">
            <input name="user[handle]" value="">
            <select name="country">
                <option value="be">Belgium</option>
                <option value="nl">The Netherlands</option>
            </select>
            <input type="checkbox" name="newsletter" value="yes">
            <button type="submit">Save</button>
        </form>
    </body></html>"#;

    let crawler = Crawler::from_html(html, Some("https://example.com/settings"), None).unwrap();
    let mut form = crawler.select_button("Save").unwrap().form(None, None).unwrap();

    let mut user = IndexMap::new();
    user.insert("name".to_owned(), InputValue::from("Jane Van Placeholder"));
    user.insert("handle".to_owned(), InputValue::from("jane-placeholder"));
    form.set_field("user", InputValue::Map(user)).unwrap();

    form.get_field_mut("country")
        .unwrap()
        .as_choice_mut()
        .unwrap()
        .select_by_text("The Netherlands")
        .unwrap();
    form.get_field_mut("newsletter")
        .unwrap()
        .as_choice_mut()
        .unwrap()
        .tick()
        .unwrap();

    assert_eq!(form.uri().unwrap(), "https://example.com/settings");
    assert!(form.php_values().contains_key("user"));
}

#[test]
fn doc_xml_feed_and_bounded_css_examples() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="https://example.com/ns/atom" xmlns:dc="https://example.com/ns/dc">
            <entry>
                <title>v0.1.0</title>
                <dc:creator>Alice</dc:creator>
            </entry>
        </feed>"#;
    let mut crawler = Crawler::from_xml(xml, None, None).unwrap();
    crawler.set_default_namespace_prefix("atom");
    crawler.register_namespace("dc", "https://example.com/ns/dc");

    let entries = crawler.filter_xpath("//atom:entry").unwrap();
    let first = entries.first();
    assert_eq!(
        first.filter_xpath("//atom:title").unwrap().text(true).unwrap(),
        "v0.1.0"
    );
    assert_eq!(
        first.filter_xpath("//dc:creator").unwrap().text(true).unwrap(),
        "Alice"
    );

    let limits = Limits::new()
        .with_max_selector_bytes(2048)
        .with_max_selector_parts(64)
        .with_max_selector_nesting(4);
    let converter = CssSelectorConverter::html()
        .with_limits(limits)
        .with_cache_capacity(256);
    assert_eq!(
        converter.to_xpath("section:has(> h2) > p.lead").unwrap(),
        "descendant-or-self::section[./h2[1]]/p[@class and contains(concat(' ', normalize-space(@class), ' '), ' lead ')]"
    );
}
