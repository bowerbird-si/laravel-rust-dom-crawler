//! Safety limits for untrusted HTML/XML documents, CSS selectors, and XPath queries.

/// Configurable safety limits enforced when parsing untrusted documents and evaluating queries.
///
/// Defaults are sized for typical web pages while preventing memory exhaustion, stack overflow,
/// and quadratic query blow-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Maximum input document size in bytes (default: 16 MiB).
    pub max_document_bytes: usize,
    /// Maximum total DOM nodes allocated for a document (default: 200,000).
    pub max_nodes: usize,
    /// Maximum element nesting depth (default: 256).
    pub max_nesting_depth: usize,
    /// Maximum CSS selector input length in bytes (default: 16 KiB).
    pub max_selector_bytes: usize,
    /// Maximum simple selectors and combinators in a CSS selector (default: 512, matching Symfony).
    pub max_selector_parts: usize,
    /// Maximum nesting depth for `:is()`, `:where()`, and `:has()` (default: 16, matching Symfony).
    pub max_selector_nesting: usize,
    /// Maximum XPath expression input length in bytes (default: 64 KiB).
    pub max_xpath_bytes: usize,
    /// Maximum XPath expression nesting depth (default: 256). Every operator chain (`a or b or c`),
    /// bracket, predicate and function argument nests one level.
    pub max_xpath_depth: usize,
    /// Maximum node-evaluation steps permitted in a single XPath query (default: 1,000,000).
    pub max_xpath_steps: usize,
    /// Maximum bracket depth in form field names like `a[b][c]` (default: 64).
    pub max_form_field_depth: usize,
    /// Maximum number of variables read from the query string of a GET form's action, where PHP
    /// drops those after `max_input_vars` (default: 1,000, as in PHP).
    pub max_input_vars: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_document_bytes: 16 * 1024 * 1024,
            max_nodes: 200_000,
            max_nesting_depth: 256,
            max_selector_bytes: 16 * 1024,
            max_selector_parts: 512,
            max_selector_nesting: 16,
            max_xpath_bytes: 64 * 1024,
            max_xpath_depth: 256,
            max_xpath_steps: 1_000_000,
            max_form_field_depth: 64,
            max_input_vars: 1_000,
        }
    }
}

impl Limits {
    /// Creates a new `Limits` instance with the default bounds.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `max_document_bytes`.
    #[must_use]
    pub const fn with_max_document_bytes(mut self, max: usize) -> Self {
        self.max_document_bytes = max;
        self
    }

    /// Sets `max_nodes`.
    #[must_use]
    pub const fn with_max_nodes(mut self, max: usize) -> Self {
        self.max_nodes = max;
        self
    }

    /// Sets `max_nesting_depth`.
    #[must_use]
    pub const fn with_max_nesting_depth(mut self, max: usize) -> Self {
        self.max_nesting_depth = max;
        self
    }

    /// Sets `max_selector_bytes`.
    #[must_use]
    pub const fn with_max_selector_bytes(mut self, max: usize) -> Self {
        self.max_selector_bytes = max;
        self
    }

    /// Sets `max_selector_parts`.
    #[must_use]
    pub const fn with_max_selector_parts(mut self, max: usize) -> Self {
        self.max_selector_parts = max;
        self
    }

    /// Sets `max_selector_nesting`.
    #[must_use]
    pub const fn with_max_selector_nesting(mut self, max: usize) -> Self {
        self.max_selector_nesting = max;
        self
    }

    /// Sets `max_xpath_bytes`.
    #[must_use]
    pub const fn with_max_xpath_bytes(mut self, max: usize) -> Self {
        self.max_xpath_bytes = max;
        self
    }

    /// Sets `max_xpath_depth`.
    #[must_use]
    pub const fn with_max_xpath_depth(mut self, max: usize) -> Self {
        self.max_xpath_depth = max;
        self
    }

    /// Sets `max_xpath_steps`.
    #[must_use]
    pub const fn with_max_xpath_steps(mut self, max: usize) -> Self {
        self.max_xpath_steps = max;
        self
    }

    /// Sets `max_form_field_depth`.
    #[must_use]
    pub const fn with_max_form_field_depth(mut self, max: usize) -> Self {
        self.max_form_field_depth = max;
        self
    }

    /// Sets `max_input_vars`.
    #[must_use]
    pub const fn with_max_input_vars(mut self, max: usize) -> Self {
        self.max_input_vars = max;
        self
    }
}
