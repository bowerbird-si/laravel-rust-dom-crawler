//! CSS3/4 selector to XPath 1.0 compiler.
//!
//! Provenance: ported from `symfony/css-selector` v8.2.1 (MIT) and Python `cssselect` v0.7.1
//! (BSD-3-Clause).

mod parser;
mod tokenizer;
mod translator;

use std::sync::Mutex;

use indexmap::IndexMap;

use crate::error::Result;
use crate::limits::Limits;

pub use translator::xpath_literal;

/// Default maximum number of compiled CSS selectors held in the converter's LRU cache.
pub const DEFAULT_MAX_CACHED_ITEMS: usize = 1024;

/// Default XPath axis prefix applied by [`CssSelectorConverter::to_xpath`].
pub const DEFAULT_XPATH_PREFIX: &str = "descendant-or-self::";

/// Converts CSS3/4 selectors to XPath 1.0 expressions.
///
/// Mirrors `Symfony\Component\CssSelector\CssSelectorConverter`.
#[derive(Debug)]
pub struct CssSelectorConverter {
    html: bool,
    limits: Limits,
    max_cached_items: usize,
    cache: Mutex<IndexMap<(String, String), String>>,
}

impl Clone for CssSelectorConverter {
    fn clone(&self) -> Self {
        Self {
            html: self.html,
            limits: self.limits,
            max_cached_items: self.max_cached_items,
            cache: Mutex::new(IndexMap::new()),
        }
    }
}

impl Default for CssSelectorConverter {
    fn default() -> Self {
        Self::html()
    }
}

impl CssSelectorConverter {
    /// Creates a new converter. Pass `html = true` for HTML documents (lowercased tag/attribute
    /// names and HTML pseudo-classes) or `html = false` for case-sensitive XML documents.
    ///
    /// Mirrors `new CssSelectorConverter($html)`.
    #[must_use]
    pub fn new(html: bool) -> Self {
        Self {
            html,
            limits: Limits::default(),
            max_cached_items: DEFAULT_MAX_CACHED_ITEMS,
            cache: Mutex::new(IndexMap::new()),
        }
    }

    /// Creates a converter configured for HTML documents (`html = true`).
    #[must_use]
    pub fn html() -> Self {
        Self::new(true)
    }

    /// Creates a converter configured for XML documents (`html = false`).
    #[must_use]
    pub fn xml() -> Self {
        Self::new(false)
    }

    /// Overrides the safety limits enforced when parsing CSS selectors.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Overrides the LRU cache capacity (`0` disables caching).
    #[must_use]
    pub fn with_cache_capacity(mut self, max_cached_items: usize) -> Self {
        self.max_cached_items = max_cached_items;
        self
    }

    /// Returns whether HTML mode is enabled.
    #[must_use]
    pub const fn is_html(&self) -> bool {
        self.html
    }

    /// Translates a CSS selector expression to XPath using the default
    /// `"descendant-or-self::"` prefix.
    ///
    /// Mirrors `CssSelectorConverter::toXPath($cssExpr)`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::CssSyntax`], [`crate::Error::CssExpression`], or
    /// [`crate::Error::LimitExceeded`] if the selector is invalid, unsupported, or exceeds limits.
    pub fn to_xpath(&self, css_expr: &str) -> Result<String> {
        self.to_xpath_with_prefix(css_expr, DEFAULT_XPATH_PREFIX)
    }

    /// Translates a CSS selector expression to XPath with a custom axis prefix.
    ///
    /// Mirrors `CssSelectorConverter::toXPath($cssExpr, $prefix)`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::CssSyntax`], [`crate::Error::CssExpression`], or
    /// [`crate::Error::LimitExceeded`] if the selector is invalid, unsupported, or exceeds limits.
    pub fn to_xpath_with_prefix(&self, css_expr: &str, prefix: &str) -> Result<String> {
        if self.max_cached_items > 0 {
            let key = (prefix.to_owned(), css_expr.to_owned());
            if let Ok(mut cache) = self.cache.lock()
                && let Some(val) = cache.shift_remove(&key)
            {
                cache.insert(key, val.clone());
                return Ok(val);
            }
        }

        let selectors = parser::parse_selectors(css_expr, &self.limits)?;
        let translator = translator::Translator::new(self.html);
        let xpath = translator.selectors_to_xpath(&selectors, prefix)?;

        if self.max_cached_items > 0
            && let Ok(mut cache) = self.cache.lock()
        {
            if cache.len() >= self.max_cached_items {
                cache.shift_remove_index(0);
            }
            cache.insert((prefix.to_owned(), css_expr.to_owned()), xpath.clone());
        }

        Ok(xpath)
    }
}
