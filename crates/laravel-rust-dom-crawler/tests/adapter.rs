//! Integration tests for the Laravel adapter (`TestResponseExt` and `HttpResponseExt`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel::Application;
use laravel::axum::response::Html;
use laravel::config::Env;
use laravel::http::client;
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;
use laravel_rust_dom_crawler::{Error, FieldValue, HttpResponseExt, Limits, TestResponseExt};

async fn articles_page() -> Html<&'static str> {
    Html(
        r#"<!doctype html>
        <html>
          <head><base href="https://example.com/blog/"></head>
          <body>
            <main>
              <h1>Articles</h1>
              <ul class="list">
                <li><a href="first-post">First Post</a></li>
                <li><a href="second-post">Second Post</a></li>
              </ul>
              <form action="/search" method="get">
                <input type="text" name="q" value="crawler">
                <button type="submit">Search</button>
              </form>
            </main>
          </body>
        </html>"#,
    )
}

fn web(route: &mut Router) {
    route.get("/articles", articles_page);
}

fn test_env() -> Env {
    Env::from_iter([("APP_KEY", "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")])
}

#[tokio::test]
async fn test_response_ext_crawls_and_asserts_selectors() {
    let app = Application::configure()
        .replace_env(test_env())
        .with_routing(|routing, _| {
            routing.web(web);
        })
        .create();

    let response = app.get("/articles").await;
    response
        .assert_status(200)
        .assert_selector_exists("main > h1")
        .assert_selector_not_exists(".missing")
        .assert_selector_count(2, "ul.list > li")
        .assert_selector_text_same("h1", "Articles")
        .assert_selector_text_contains("h1", "Art")
        .assert_any_selector_text_same("ul.list li a", "Second Post")
        .assert_any_selector_text_contains("ul.list li a", "First")
        .assert_selector_attribute_same("form", "method", "get");

    let crawler = response.crawler_with_uri("https://example.com/articles").unwrap();
    let link = crawler.select_link("First Post").unwrap().link("get").unwrap();
    assert_eq!(link.uri().unwrap(), "https://example.com/blog/first-post");

    let form = crawler.select_button("Search").unwrap().form(None, None).unwrap();
    assert_eq!(form.uri().unwrap(), "https://example.com/search?q=crawler");
    assert_eq!(
        form.values().get("q"),
        Some(&FieldValue::String("crawler".to_owned()))
    );
}

#[tokio::test]
async fn test_response_ext_respects_custom_limits() {
    let app = Application::configure()
        .replace_env(test_env())
        .with_routing(|routing, _| {
            routing.web(web);
        })
        .create();

    let response = app.get("/articles").await;
    let err = response
        .crawler_with_limits(
            Some("https://example.com/articles"),
            Limits::new().with_max_document_bytes(16),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        Error::LimitExceeded {
            limit: "max_document_bytes",
            max: 16
        }
    ));
}

#[tokio::test]
async fn http_response_ext_crawls_fake_http_client_response() {
    let app = Application::configure().replace_env(Env::default()).create();

    app.scope(async || {
        let _guard = client::fake().with(
            "example.com/docs/*",
            client::response()
                .header("content-type", "text/html; charset=utf-8")
                .body("<html><body><h1>Docs</h1><a href=\"next.html\">Next</a></body></html>"),
        );

        let response = client::get("https://example.com/docs/intro").await.unwrap();
        let crawler = response.crawler().unwrap();
        assert_eq!(crawler.filter("h1").unwrap().text(true).unwrap(), "Docs");
        assert_eq!(
            crawler
                .select_link("Next")
                .unwrap()
                .link("get")
                .unwrap()
                .uri()
                .unwrap(),
            "https://example.com/docs/next.html"
        );
    })
    .await;
}
