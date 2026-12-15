# Getting started

Install `laravel-rust-dom-crawler`, compile CSS selectors to XPath, crawl HTML or XML documents, and assert selectors on Laravel test responses.

## Prerequisites

- Rust 1.99 or newer (edition 2024).
- For the Laravel adapter: `laravel-rust` 0.3. For standalone usage without the framework, depend on `laravel-rust-dom-crawler-core` directly.

## Installation

Add the adapter crate to a Laravel for Rust application:

```shellscript
cargo add --git https://github.com/bowerbird-si/laravel-rust-dom-crawler laravel-rust-dom-crawler
```

Or add the framework-free core crate directly:

```shellscript
cargo add --git https://github.com/bowerbird-si/laravel-rust-dom-crawler laravel-rust-dom-crawler-core
```

## Minimal runnable example

This program compiles a CSS selector to XPath, crawls an HTML page, resolves a relative link, and populates a form. It matches [`examples/quickstart.rs`](../crates/laravel-rust-dom-crawler/examples/quickstart.rs):

```rust
use laravel_rust_dom_crawler::{Crawler, CssSelectorConverter, Error};

fn main() -> Result<(), Error> {
    let converter = CssSelectorConverter::html();
    let xpath = converter.to_xpath("article.post > h2 + p")?;
    println!("Compiled XPath: {xpath}");

    let html = r#"
        <!doctype html>
        <html lang="en">
          <body>
            <article class="post">
              <h2>Release Notes</h2>
              <p>DOM crawling and CSS selector compilation in Rust.</p>
              <a href="/guides/getting-started">Read the guide</a>
            </article>
            <form action="/subscribe" method="post">
              <input type="text" name="topic" value="">
              <input type="checkbox" name="updates" value="yes">
              <button type="submit">Subscribe</button>
            </form>
          </body>
        </html>
    "#;

    let crawler = Crawler::from_html(html, Some("https://example.com/news/"), None)?;
    let summary = crawler.filter("article.post > h2 + p")?.text(true)?;
    println!("Summary: {summary}");

    let link = crawler.select_link("Read the guide")?.link("get")?;
    println!("Guide URL: {}", link.uri()?);

    let mut form = crawler.select_button("Subscribe")?.form(None, None)?;
    form.set_field("topic", "releases")?;
    if let Some(checkbox) = form.get_field_mut("updates")?.as_choice_mut() {
        checkbox.tick()?;
    }
    println!("Form target: {} {}", form.method(), form.uri()?);
    println!("Form values: {:?}", form.values());

    Ok(())
}
```

## Laravel response assertions

Import `TestResponseExt` in integration tests to crawl or assert CSS selectors directly on a `laravel::testing::TestResponse`:

```rust
use laravel::Application;
use laravel::axum::response::Html;
use laravel::config::Env;
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;
use laravel_rust_dom_crawler::TestResponseExt;

async fn articles_page() -> Html<&'static str> {
    Html("<html><body><main><h1>Articles</h1></main></body></html>")
}

fn web(route: &mut Router) {
    route.get("/articles", articles_page);
}

async fn check_articles() {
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

    app.get("/articles")
        .await
        .assert_status(200)
        .assert_selector_exists("main > h1")
        .assert_selector_text_same("h1", "Articles");
}
```

## Next

- Learn how CSS3/4 selectors and XPath 1.0 queries work in [Selectors and XPath](selectors-and-xpath.md).
- Work with links, images, and forms in [Forms and links](forms-and-links.md).
- Review safety bounds for untrusted markup in [Security](security.md).
