//! Framework-free Rust port of `symfony/dom-crawler` v8.2.1 and `symfony/css-selector` v8.2.1.
//!
//! Provides CSS3/4 selector to XPath 1.0 compilation ([`css_selector::CssSelectorConverter`]),
//! bounded HTML5 and XML DOM parsing with DTD/external-entity rejection, XPath 1.0 filtering and
//! evaluation, DOM traversal, URI resolution ([`UriResolver`]), links ([`Link`]), images
//! ([`Image`]), and HTML forms ([`Form`]).
//!
//! Community package, not affiliated with Laravel.

pub mod constraints;
pub mod crawler;
pub mod css_selector;
pub mod dom;
pub mod error;
pub mod form;
pub mod image;
pub mod limits;
pub mod link;
pub mod uri;
pub(crate) mod xpath;

pub use constraints::{
    ConstraintCheck, any_selector_text_contains, any_selector_text_same, selector_attribute_value_same,
    selector_count, selector_exists, selector_text_contains, selector_text_same,
};
pub use crawler::{Crawler, EvalResult, ScalarValue};
pub use css_selector::{CssSelectorConverter, xpath_literal};
pub use dom::{Attr, CrawlerNode, Document, ElementData, NodeData, NodeId, NodeKind, normalize_whitespace};
pub use error::{Error, Result};
pub use form::field::{
    ChoiceFormField, ChoiceInput, ChoiceType, FieldValue, FileFormField, FormField, InputFormField,
    TextareaFormField, UploadedFile, upload_error,
};
pub use form::{FieldEntry, Form, InputValue, PhpValue};
pub use image::Image;
pub use limits::Limits;
pub use link::Link;
pub use uri::UriResolver;
