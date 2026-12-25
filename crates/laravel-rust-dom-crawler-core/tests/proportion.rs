//! Work that would grow with the square of a document's size. Each test times the work for `n`
//! and for `4 * n` and fails when the larger takes more than ten times the smaller: work that
//! grows with the square would take sixteen.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use laravel_rust_dom_crawler_core::{Crawler, Error};

/// Times what `make(n)` gives back, for `n` and for `4 * n`, five times each, and fails when the
/// larger takes more than ten times the smaller: work that grows with the square would take
/// sixteen. The sizes are kept small enough for both to lie in a machine's inner cache, where
/// time follows work and not what the cache holds: beyond it a linear loop reads slower per
/// element, which a test with large sizes mistakes for growth. A slow machine or a loaded CI run
/// makes both slower alike, and the best run of each is taken.
fn work_grows_in_proportion(name: &str, n: usize, make: impl Fn(usize) -> Box<dyn Fn()>) {
    let small = make(n);
    let large = make(4 * n);
    let (mut best_small, mut best_large) = (Duration::MAX, Duration::MAX);
    for _ in 0..5 {
        let start = Instant::now();
        small();
        best_small = best_small.min(start.elapsed());
        let start = Instant::now();
        large();
        best_large = best_large.min(start.elapsed());
    }
    assert!(
        best_large <= 10 * best_small,
        "{name}: {n} take {best_small:?} and {} take {best_large:?}, more than ten times as much",
        4 * n
    );
}

/// `n` inputs, each with a name of its own.
fn inputs(n: usize) -> String {
    (0..n)
        .map(|i| format!(r#"<input name="f{i}" value="v">"#))
        .collect()
}

/// A document whose `n` elements each declare a namespace of their own: the `namespace` axis
/// gives it `2 * n` namespace nodes.
fn under_own_declarations(n: usize) -> String {
    format!(
        "<r>{}</r>",
        (0..n)
            .map(|i| format!(r#"<e xmlns:p{i}="urn:{i}"/>"#))
            .collect::<String>()
    )
}

/// A document whose root declares `n` namespaces and that holds `n` elements.
fn under_declarations(n: usize) -> String {
    let declarations: String = (0..n).map(|i| format!(r#" xmlns:p{i}="urn:{i}""#)).collect();
    format!(
        "<r{declarations}>{}</r>",
        std::iter::repeat_n("<p1:e/>", n).collect::<String>()
    )
}

#[test]
fn an_html_document_is_read_in_proportion_to_its_size() {
    work_grows_in_proportion("a form of inputs", 2000, |n| {
        let page = format!(r#"<form action="https://example.com/page">{}</form>"#, inputs(n));
        Box::new(move || {
            Crawler::from_html(&page, None, None).unwrap();
        })
    });
}

#[test]
fn an_xml_document_is_read_in_proportion_to_its_size() {
    work_grows_in_proportion("an XML document of prefixed elements", 200, |n| {
        let xml = format!(
            r#"<r xmlns:p="urn:p">{}</r>"#,
            std::iter::repeat_n(r#"<p:e p:a="1" p:b="2" p:c="3" p:d="4" p:f="5">t</p:e>"#, n)
                .collect::<String>()
        );
        Box::new(move || {
            Crawler::from_xml(&xml, None, None).unwrap();
        })
    });
    work_grows_in_proportion("an XML document under many namespace declarations", 300, |n| {
        let xml = under_declarations(n);
        Box::new(move || {
            Crawler::from_xml(&xml, None, None).unwrap();
        })
    });
}

#[test]
fn the_namespace_axis_grows_in_proportion_to_its_nodes() {
    work_grows_in_proportion("the namespace axis", 300, |n| {
        let crawler = Crawler::from_xml(&under_own_declarations(n), None, None).unwrap();
        Box::new(move || {
            crawler.evaluate("count(//*/namespace::*)").unwrap();
        })
    });
}

#[test]
fn the_namespace_axis_counts_its_nodes_against_the_step_budget() {
    // 2,000 declarations on the root give 2,001 elements 2,000 namespace nodes each: four million
    // steps, where the budget is a million.
    let crawler = Crawler::from_xml(&under_declarations(2000), None, None).unwrap();
    match crawler.evaluate("count(//*/namespace::*)") {
        Err(Error::LimitExceeded {
            limit: "max_xpath_steps",
            ..
        }) => {}
        other => panic!("the namespace axis gives {other:?} where the step budget ends it"),
    }
}

#[test]
fn two_node_sets_are_compared_in_proportion_to_their_size() {
    work_grows_in_proportion("two node-sets compared", 400, |n| {
        let html = format!(
            "{}{}",
            std::iter::repeat_n("<x>a</x>", n).collect::<String>(),
            std::iter::repeat_n("<y>b</y>", n).collect::<String>()
        );
        let crawler = Crawler::from_html(&html, None, None).unwrap();
        Box::new(move || {
            crawler.evaluate("//x = //y").unwrap();
            crawler.evaluate("//x < //y").unwrap();
        })
    });
}

#[test]
fn the_namespaces_of_an_expression_are_read_once() {
    // `q` is declared on one element only, so that it is looked for through the document.
    work_grows_in_proportion("an expression with a prefix over many nodes", 300, |n| {
        let xml = format!(
            r#"<r>{}<z xmlns:q="urn:q"/></r>"#,
            std::iter::repeat_n("<e/>", n).collect::<String>()
        );
        let crawler = Crawler::from_xml(&xml, None, None).unwrap();
        let elements = crawler.filter_xpath("//e").unwrap();
        Box::new(move || {
            elements.evaluate("descendant::q:x").unwrap();
        })
    });
}

#[test]
fn id_is_read_in_proportion_to_its_ids() {
    work_grows_in_proportion("`id()` over many ids", 300, |n| {
        let xml = format!(
            "<r>{}</r>",
            (0..n)
                .map(|i| format!(r#"<e xml:id="i{i}"/>"#))
                .collect::<String>()
        );
        let ids = (0..n).map(|i| format!("i{i}")).collect::<Vec<_>>().join(" ");
        let crawler = Crawler::from_xml(&xml, None, None).unwrap();
        Box::new(move || {
            crawler.evaluate(&format!("count(id('{ids}'))")).unwrap();
        })
    });
}

#[test]
fn the_disabled_of_a_fieldset_is_read_in_proportion_to_the_form() {
    for (name, before, legend) in [
        ("a form in a disabled fieldset without a legend", "", ""),
        (
            "a form in a disabled fieldset with its legend behind as many siblings",
            "<i></i>",
            "<legend>",
        ),
    ] {
        work_grows_in_proportion(name, 300, |n| {
            let mut page = format!(
                r#"<form method="get" action="https://example.com/page"><fieldset disabled>{}{legend}"#,
                std::iter::repeat_n(before, n).collect::<String>()
            );
            page.push_str(&inputs(n));
            if !legend.is_empty() {
                page.push_str("</legend>");
            }
            page.push_str("</fieldset></form>");
            let crawler = Crawler::from_html(&page, None, None).unwrap();
            let form = crawler.filter("form").unwrap().form(None, None).unwrap();
            Box::new(move || {
                let _ = form.values();
            })
        });
    }
}
