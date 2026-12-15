//! Rust port of symfony/dom-crawler: and symfony/css-selector: CSS3 selector to XPath compilation and HTML/XML DOM traversal, links, images, and forms.
//!
//! Upstream: <https://github.com/symfony/dom-crawler>
//!
//! ```
//! assert_eq!(laravel_rust_dom_crawler::version(), env!("CARGO_PKG_VERSION"));
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The version of this crate.
///
/// ```
/// assert!(!laravel_rust_dom_crawler::version().is_empty());
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }
}
