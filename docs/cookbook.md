# Cookbook

End-to-end recipes for testing Laravel HTML responses, crawling external HTTP responses, populating complex forms, and reading namespaced XML feeds.

## Recipe 1: Assert rendered HTML in a Laravel integration test

**Goal:** Verify page headings, list counts, links, and form actions on a Laravel route using `TestResponseExt`.

**Setup:** Depend on `laravel-rust-dom-crawler` and enable `tokio` for async tests.

**Complete code:**

```rust
use laravel::Application;
use laravel::axum::response::Html;
use laravel::config::Env;
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;
use laravel_rust_dom_crawler::TestResponseExt;

async fn catalog_page() -> Html<&'static str> {
    Html(
        r#"<!doctype html>
        <html>
          <head><base href="https://example.com/catalog/"></head>
          <body>
            <h1>Catalog</h1>
            <ul class="items">
              <li><a href="widget">Widget</a></li>
              <li><a href="gadget">Gadget</a></li>
            </ul>
          </body>
        </html>"#,
    )
}

fn web(route: &mut Router) {
    route.get("/catalog", catalog_page);
}

#[tokio::test]
async fn catalog_renders_items() {
    let env = Env::from_iter([(
        "APP_KEY",
        "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    )]);
    let app = Application::configure()
        .replace_env(env)
        .with_routing(|routing, _| {
            routing.web(web);
        })
        .create();

    let response = app.get("/catalog").await;
    response
        .assert_status(200)
        .assert_selector_exists("h1")
        .assert_selector_text_same("h1", "Catalog")
        .assert_selector_count(2, "ul.items > li")
        .assert_any_selector_text_same("ul.items li a", "Gadget");

    let crawler = response
        .crawler_with_uri("https://example.com/catalog")
        .expect("valid HTML");
    let link = crawler
        .select_link("Widget")
        .expect("select link")
        .link("get")
        .expect("link element");
    assert_eq!(link.uri().expect("resolved URI"), "https://example.com/catalog/widget");
}
```

**How it works and pitfalls:** `response.crawler()` defaults the base URI to `http://localhost`; pass `crawler_with_uri` when you need links resolved against a specific host.

## Recipe 2: Crawl an outgoing Laravel HTTP client response

**Goal:** Fetch a remote HTML page with `laravel::http::client` and parse it with `HttpResponseExt`, automatically using the response's final URL and `Content-Type` header.

**Complete code:**

```rust
use laravel::http::client;
use laravel_rust_dom_crawler::{Error, HttpResponseExt, Limits};

async fn fetch_next_doc_link(url: &str) -> Result<String, Error> {
    let response = client::get(url)
        .await
        .map_err(|e| Error::Io(e.to_string()))?;

    let limits = Limits::new()
        .with_max_document_bytes(2 * 1024 * 1024)
        .with_max_nodes(50_000);

    let crawler = response.crawler_with_limits(limits)?;
    crawler.select_link("Next")?.link("get")?.uri()
}
```

**How it works and pitfalls:** `HttpResponseExt::crawler_with_limits` reads raw bytes as Symfony does: HTML is UTF-8 when its bytes are valid and otherwise ISO-8859-1, unless a `<meta charset>` names another encoding; XML is read from a byte order mark or from the encoding its declaration names. Always validate the resolved URI scheme and host before making a follow-up request.

## Recipe 3: Populate a multi-field form with choices and nested brackets

**Goal:** Fill text inputs, select options by visible text, tick checkboxes, and inspect both flat values and expanded PHP values.

**Complete code:**

```rust
use indexmap::IndexMap;
use laravel_rust_dom_crawler::{Crawler, Error, InputValue};

fn submit_profile_form(html: &str) -> Result<String, Error> {
    let crawler = Crawler::from_html(html, Some("https://example.com/settings"), None)?;
    let mut form = crawler.select_button("Save")?.form(None, None)?;

    let mut user = IndexMap::new();
    user.insert("name".to_owned(), InputValue::from("Jane Van Placeholder"));
    user.insert("handle".to_owned(), InputValue::from("jane-placeholder"));
    form.set_field("user", InputValue::Map(user))?;

    if let Some(country) = form.get_field_mut("country")?.as_choice_mut() {
        country.select_by_text("The Netherlands")?;
    }
    if let Some(opt_in) = form.get_field_mut("newsletter")?.as_choice_mut() {
        opt_in.tick()?;
    }

    let _nested = form.php_values();
    form.uri()
}
```

**How it works and pitfalls:** Passing a value that does not match any `<option>` or radio choice returns `Err(Error::InvalidFieldOperation)` unless `form.disable_validation()` was called first.

## Recipe 4: Query a multi-namespace XML Atom feed

**Goal:** Parse an untrusted XML feed with DTDs forbidden and extract elements from both the default namespace and a prefixed namespace.

**Complete code:**

```rust
use laravel_rust_dom_crawler::{Crawler, Error};

fn extract_entries(xml: &str) -> Result<Vec<(String, String)>, Error> {
    let mut crawler = Crawler::from_xml(xml, None, None)?;
    crawler.set_default_namespace_prefix("atom");
    crawler.register_namespace("dc", "https://example.com/ns/dc");

    let entries = crawler.filter_xpath("//atom:entry")?;
    let mut results = Vec::new();
    for entry in entries.each(|node, _| node) {
        let title = entry.filter_xpath("//atom:title")?.text(true)?;
        let author = entry.filter_xpath("//dc:creator")?.text(true)?;
        results.push((title, author));
    }
    Ok(results)
}
```

**How it works and pitfalls:** XML documents containing `<!DOCTYPE ...>` are rejected with `Error::XmlParse` to prevent XXE and entity-expansion attacks.

## Recipe 5: Reuse a bounded CSS-to-XPath compiler

**Goal:** Compile untrusted CSS selectors with strict size and nesting limits while caching repeated expressions.

**Complete code:**

```rust
use laravel_rust_dom_crawler::{CssSelectorConverter, Error, Limits};

fn compile_user_selector(selector: &str) -> Result<String, Error> {
    let limits = Limits::new()
        .with_max_selector_bytes(2048)
        .with_max_selector_parts(64)
        .with_max_selector_nesting(4);

    let converter = CssSelectorConverter::html()
        .with_limits(limits)
        .with_cache_capacity(256);

    converter.to_xpath(selector)
}
```

**How it works and pitfalls:** Selectors that exceed `max_selector_bytes` return `Error::LimitExceeded`; selectors exceeding `max_selector_parts` or `max_selector_nesting` return `Error::CssSyntax`.
