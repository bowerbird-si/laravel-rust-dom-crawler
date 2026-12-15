//! Rust port of `symfony/dom-crawler` v8.2.1 and `symfony/css-selector` v8.2.1 for Laravel for Rust.
//!
//! Re-exports the framework-free [`laravel_rust_dom_crawler_core`] API and adds extension traits
//! for crawling [`laravel_rust::testing::TestResponse`] and
//! [`laravel_rust::http::client::Response`] directly.
//!
//! Community package, not affiliated with Laravel.
//!
//! # Quick start
//!
//! ```rust
//! use laravel_rust_dom_crawler::{Crawler, CssSelectorConverter};
//!
//! let converter = CssSelectorConverter::html();
//! let xpath = converter.to_xpath("article > h1.title")?;
//! assert_eq!(
//!     xpath,
//!     "descendant-or-self::article/h1[@class and contains(concat(' ', normalize-space(@class), ' '), ' title ')]"
//! );
//!
//! let html = r#"<html><body><article><h1 class="title">Hello</h1><a href="/docs">Docs</a></article></body></html>"#;
//! let crawler = Crawler::from_html(html, Some("https://example.com/"), None)?;
//! assert_eq!(crawler.filter("article > h1.title")?.text(true)?, "Hello");
//! assert_eq!(crawler.select_link("Docs")?.link("get")?.uri()?, "https://example.com/docs");
//! # Ok::<(), laravel_rust_dom_crawler::Error>(())
//! ```

use laravel_rust::http::client::Response as HttpResponse;
use laravel_rust::testing::TestResponse;

pub use laravel_rust_dom_crawler_core as core;
pub use laravel_rust_dom_crawler_core::*;

/// Default base URI applied when crawling a [`TestResponse`] without an explicit URI.
pub const DEFAULT_TEST_RESPONSE_URI: &str = "http://localhost";

/// Extension trait for crawling and asserting DOM selectors on a Laravel [`TestResponse`].
pub trait TestResponseExt {
    /// Parses the response body into a [`Crawler`] using its `Content-Type` header and
    /// [`DEFAULT_TEST_RESPONSE_URI`] as the base URI.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
    fn crawler(&self) -> Result<Crawler>;

    /// Parses the response body into a [`Crawler`] with an explicit page `uri`.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
    fn crawler_with_uri(&self, uri: &str) -> Result<Crawler>;

    /// Parses the response body into a [`Crawler`] with custom safety [`Limits`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
    fn crawler_with_limits(&self, uri: Option<&str>, limits: Limits) -> Result<Crawler>;

    /// Asserts that at least one element matches CSS `selector`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorExists()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails or no element matches `selector`.
    #[track_caller]
    fn assert_selector_exists(&self, selector: &str) -> &Self;

    /// Asserts that no element matches CSS `selector`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorNotExists()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails or any element matches `selector`.
    #[track_caller]
    fn assert_selector_not_exists(&self, selector: &str) -> &Self;

    /// Asserts that exactly `expected` elements match CSS `selector`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorCount()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails or the match count differs from `expected`.
    #[track_caller]
    fn assert_selector_count(&self, expected: usize, selector: &str) -> &Self;

    /// Asserts that the first element matching `selector` has normalized text equal to `expected`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorTextSame()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails, no element matches, or the text does not match.
    #[track_caller]
    fn assert_selector_text_same(&self, selector: &str, expected: &str) -> &Self;

    /// Asserts that the first element matching `selector` has normalized text containing
    /// `expected`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorTextContains()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails, no element matches, or the text does not contain `expected`.
    #[track_caller]
    fn assert_selector_text_contains(&self, selector: &str, expected: &str) -> &Self;

    /// Asserts that at least one element matching `selector` has normalized text equal to
    /// `expected`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertAnySelectorTextSame()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails or no matched element has text equal to `expected`.
    #[track_caller]
    fn assert_any_selector_text_same(&self, selector: &str, expected: &str) -> &Self;

    /// Asserts that at least one element matching `selector` has normalized text containing
    /// `expected`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertAnySelectorTextContains()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails or no matched element contains `expected`.
    #[track_caller]
    fn assert_any_selector_text_contains(&self, selector: &str, expected: &str) -> &Self;

    /// Asserts that the first element matching `selector` has attribute `attribute` whose trimmed
    /// value equals `expected`.
    ///
    /// Mirrors Symfony's `WebTestCase::assertSelectorAttributeValueSame()`.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails, no element matches, or the attribute does not equal `expected`.
    #[track_caller]
    fn assert_selector_attribute_same(&self, selector: &str, attribute: &str, expected: &str) -> &Self;
}

impl TestResponseExt for TestResponse {
    fn crawler(&self) -> Result<Crawler> {
        crawl_test_response(self, Some(DEFAULT_TEST_RESPONSE_URI), Limits::default())
    }

    fn crawler_with_uri(&self, uri: &str) -> Result<Crawler> {
        crawl_test_response(self, Some(uri), Limits::default())
    }

    fn crawler_with_limits(&self, uri: Option<&str>, limits: Limits) -> Result<Crawler> {
        crawl_test_response(self, uri, limits)
    }

    #[track_caller]
    fn assert_selector_exists(&self, selector: &str) -> &Self {
        let check = match self.crawler().and_then(|c| selector_exists(&c, selector)) {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_selector_not_exists(&self, selector: &str) -> &Self {
        let check = match self.crawler().and_then(|c| selector_exists(&c, selector)) {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(
            !check.matched,
            "Failed asserting that {} does not match.",
            check.description
        );
        self
    }

    #[track_caller]
    fn assert_selector_count(&self, expected: usize, selector: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| selector_count(&c, expected, selector))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_selector_text_same(&self, selector: &str, expected: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| selector_text_same(&c, selector, expected))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_selector_text_contains(&self, selector: &str, expected: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| selector_text_contains(&c, selector, expected))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_any_selector_text_same(&self, selector: &str, expected: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| any_selector_text_same(&c, selector, expected))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_any_selector_text_contains(&self, selector: &str, expected: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| any_selector_text_contains(&c, selector, expected))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }

    #[track_caller]
    fn assert_selector_attribute_same(&self, selector: &str, attribute: &str, expected: &str) -> &Self {
        let check = match self
            .crawler()
            .and_then(|c| selector_attribute_value_same(&c, selector, attribute, expected))
        {
            Ok(check) => check,
            Err(err) => panic!("failed to evaluate selector \"{selector}\": {err}"),
        };
        assert!(check.matched, "Failed asserting that {}.", check.description);
        self
    }
}

/// Extension trait for crawling an outgoing Laravel HTTP client [`HttpResponse`].
pub trait HttpResponseExt {
    /// Parses the HTTP client response body into a [`Crawler`], using the response's final URL
    /// (after redirects) and `Content-Type` header.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
    fn crawler(&self) -> Result<Crawler>;

    /// Parses the HTTP client response body into a [`Crawler`] with custom safety [`Limits`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
    fn crawler_with_limits(&self, limits: Limits) -> Result<Crawler>;
}

impl HttpResponseExt for HttpResponse {
    fn crawler(&self) -> Result<Crawler> {
        crawl_http_response(self, Limits::default())
    }

    fn crawler_with_limits(&self, limits: Limits) -> Result<Crawler> {
        crawl_http_response(self, limits)
    }
}

/// Parses a Laravel [`TestResponse`] into a [`Crawler`] using its `Content-Type` header and the
/// supplied URI and safety limits.
///
/// # Errors
///
/// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
pub fn crawl_test_response(response: &TestResponse, uri: Option<&str>, limits: Limits) -> Result<Crawler> {
    let mut crawler = Crawler::new(uri, None).with_limits(limits);
    let body = response.text();
    let content_type = response.header("content-type");
    crawler.add_content(&body, content_type)?;
    Ok(crawler)
}

/// Parses a Laravel HTTP client [`HttpResponse`] into a [`Crawler`] using its final URL, raw body
/// bytes, `Content-Type` header, and safety limits.
///
/// # Errors
///
/// Returns [`Error`] if XML parsing fails or safety limits are exceeded.
pub fn crawl_http_response(response: &HttpResponse, limits: Limits) -> Result<Crawler> {
    let mut crawler = Crawler::new(Some(response.url()), None).with_limits(limits);
    let content_type = response.header("content-type");
    crawler.add_content_bytes(response.bytes(), content_type)?;
    Ok(crawler)
}
