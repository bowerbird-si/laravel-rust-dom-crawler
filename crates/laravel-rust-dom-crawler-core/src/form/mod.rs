//! HTML form representation matching `Symfony\Component\DomCrawler\Form` (v8.2.1, MIT).

pub(crate) mod field;
pub(crate) mod php_array;
pub(crate) mod php_string;
pub(crate) mod registry;

use std::borrow::Cow;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::dom::{Document, NodeId, NodeKind};
use crate::error::{Error, Result, not_an_element};
use crate::form::field::{
    ChoiceFormField, FieldValue, FileFormField, FormField, InputFormField, TextareaFormField,
};
use crate::form::php_array::{self as php, PhpArray, PhpKey};
use crate::form::registry::{FormFieldEntry, FormFieldRegistry, FormInputValue};
use crate::uri::{UriResolver, validate_element_base_uri};

pub use field::{ChoiceInput, ChoiceType, UploadedFile, upload_error};
pub use registry::{FormFieldEntry as FieldEntry, FormInputValue as InputValue};

/// Expanded PHP-style value returned by [`Form::php_values`] and [`Form::php_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PhpValue {
    /// Scalar string value.
    String(String),
    /// Integer value (used for `size` and `error` inside `getPhpFiles()`).
    Int(i64),
    /// PHP's `false`, which `getPhpValues()` gives a field whose name `parse_str()` registers
    /// nothing under, such as `[foo]`.
    Bool(bool),
    /// Sequential list (0..N dense integer keys in PHP).
    List(Vec<PhpValue>),
    /// Associative map preserving insertion order.
    Map(IndexMap<String, PhpValue>),
}

/// Represents an HTML `<form>` selected directly or via one of its submit buttons.
///
/// Mirrors `Symfony\Component\DomCrawler\Form`.
#[derive(Debug, Clone)]
pub struct Form {
    doc: Arc<Document>,
    form_node: NodeId,
    button_node: NodeId,
    current_uri: Option<String>,
    base_href: Option<String>,
    method_override: Option<String>,
    fields: FormFieldRegistry,
}

impl Form {
    /// Creates a `Form` from a `<form>` element or a submit `<button>` / `<input>` associated
    /// with a form (either as an ancestor or via the HTML5 `form` attribute).
    ///
    /// Mirrors `new Form($node, $currentUri, $method, $baseHref)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidNodeType`], [`Error::MissingFormAncestor`],
    /// [`Error::RelativeUriWithoutBase`], or [`Error::LimitExceeded`].
    pub fn new(
        doc: Arc<Document>,
        node: NodeId,
        current_uri: Option<String>,
        method: Option<&str>,
        base_href: Option<String>,
    ) -> Result<Self> {
        let form_node = resolve_form_node(&doc, node)?;
        let button_node = node;
        let method_override = method.filter(|m| !m.is_empty()).map(str::to_ascii_uppercase);

        // Validate base URI against raw action before adjusting current_uri for <base href>.
        let raw_uri = raw_form_uri(&doc, form_node, button_node);
        validate_element_base_uri(&raw_uri, current_uri.as_deref())?;

        let mut form = Self {
            doc: Arc::clone(&doc),
            form_node,
            button_node,
            current_uri,
            base_href,
            method_override,
            fields: FormFieldRegistry::new(doc.limits().max_form_field_depth),
        };
        form.initialize()?;
        Ok(form)
    }

    /// Returns the `<form>` element [`NodeId`].
    ///
    /// Mirrors `Form::getFormNode()`.
    #[must_use]
    pub const fn form_node(&self) -> NodeId {
        self.form_node
    }

    /// Returns the owning document.
    #[must_use]
    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// Returns the form's `name` attribute (or `""` if absent).
    ///
    /// Mirrors `Form::getName()`.
    #[must_use]
    pub fn name(&self) -> &str {
        self.doc
            .element(self.form_node)
            .and_then(|e| e.get_attr("name"))
            .unwrap_or("")
    }

    /// Returns the uppercase HTTP method (`"GET"` if unspecified), honoring constructor override and
    /// button `formmethod` override.
    ///
    /// Mirrors `Form::getMethod()`.
    #[must_use]
    pub fn method(&self) -> String {
        if let Some(m) = &self.method_override {
            return m.clone();
        }
        if self.button_node != self.form_node
            && let Some(fm) = self
                .doc
                .element(self.button_node)
                .and_then(|e| e.get_attr("formmethod"))
            && !fm.is_empty()
        {
            return fm.to_ascii_uppercase();
        }
        self.doc
            .element(self.form_node)
            .and_then(|e| e.get_attr("method"))
            .filter(|m| !m.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "GET".to_owned())
    }

    /// Returns the resolved submission URI, merging form field values into the query string for
    /// non-body methods (e.g. `GET`).
    ///
    /// Mirrors `Form::getUri()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RelativeUriWithoutBase`] if the action URI is relative without a base URI.
    pub fn uri(&self) -> Result<String> {
        let raw = raw_form_uri(&self.doc, self.form_node, self.button_node);
        let mut uri = UriResolver::resolve(&raw, self.current_uri.as_deref())?;

        let method = self.method();
        if !matches!(method.as_str(), "POST" | "PUT" | "DELETE" | "PATCH") {
            let end = uri.find(['?', '#']).unwrap_or(uri.len());
            let base = &uri[..end];
            let fragment_at = uri.find('#');
            let fragment = fragment_at.map_or("", |at| &uri[at..]);

            // `parse_url($uri, PHP_URL_QUERY)`, where PHP writes `_` for a control character.
            let query = uri[end..]
                .strip_prefix('?')
                .map(|_| &uri[end + 1..fragment_at.unwrap_or(uri.len())]);
            let current = match query {
                Some(query) if !query.is_empty() && query != "0" => {
                    let bytes: Vec<u8> = query
                        .bytes()
                        .map(|byte| if byte < 0x20 || byte == 0x7F { b'_' } else { byte })
                        .collect();
                    php::parse_str(&String::from_utf8_lossy(&bytes), self.doc.limits().max_input_vars)
                }
                _ => PhpArray::new(),
            };
            let mut values = PhpArray::new();
            for (name, value) in self.values() {
                values.set(PhpKey::new(&name), submitted_value(&value));
            }

            let query = php::http_build_query(&php::array_merge(&current, &values));
            uri = if query.is_empty() {
                format!("{base}{fragment}")
            } else {
                format!("{base}?{query}{fragment}")
            };
        }

        Ok(uri)
    }

    /// Sets values for multiple fields at once.
    ///
    /// Mirrors `Form::setValues($values)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] or [`Error::InvalidFieldOperation`].
    pub fn set_values(&mut self, values: IndexMap<String, FormInputValue>) -> Result<&mut Self> {
        for (name, val) in values {
            self.fields.set(&name, val)?;
        }
        Ok(self)
    }

    /// Sets the value of a single field (or compound field group).
    ///
    /// Mirrors `$form[$name] = $value`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] or [`Error::InvalidFieldOperation`].
    pub fn set_field(&mut self, name: &str, value: impl Into<FormInputValue>) -> Result<&mut Self> {
        self.fields.set(name, value.into())?;
        Ok(self)
    }

    /// Returns flat field values (excluding disabled fields, file fields, and fields without
    /// values).
    ///
    /// Mirrors `Form::getValues()`.
    #[must_use]
    pub fn values(&self) -> IndexMap<String, FieldValue> {
        let mut out = IndexMap::new();
        for (name, field) in self.fields.all() {
            if field.is_disabled() {
                continue;
            }
            if !matches!(field, FormField::File(_)) && field.has_value() {
                let val = match field {
                    FormField::Choice(c) => c.submitted_value(),
                    other => other.value(),
                };
                out.insert(name, val);
            }
        }
        out
    }

    /// Returns file field values for `POST`, `PUT`, `DELETE`, and `PATCH` forms (empty map for
    /// `GET`).
    ///
    /// Mirrors `Form::getFiles()`.
    #[must_use]
    pub fn files(&self) -> IndexMap<String, FieldValue> {
        let method = self.method();
        if !matches!(method.as_str(), "POST" | "PUT" | "DELETE" | "PATCH") {
            return IndexMap::new();
        }
        let mut out = IndexMap::new();
        for (name, field) in self.fields.all() {
            if field.is_disabled() {
                continue;
            }
            if let FormField::File(f) = field {
                out.insert(name, f.value());
            }
        }
        out
    }

    /// Expands bracket-notation field values (`foo[bar][]`) into nested [`PhpValue`] maps/lists,
    /// matching PHP's `Form::getPhpValues()`.
    ///
    /// A field whose value is an empty list, such as a `<select multiple>` without a selected
    /// option, is left out, as in PHP. The keys are the names: where integer keys make PHP's
    /// array a list, as for fields named `0[]`, they stay strings (`"0"`, `"1"`).
    #[must_use]
    pub fn php_values(&self) -> IndexMap<String, PhpValue> {
        let max_input_vars = self.doc.limits().max_input_vars;
        expand_php(
            self.values()
                .iter()
                .map(|(name, value)| (name, submitted_value(value))),
            false,
            max_input_vars,
        )
    }

    /// Expands bracket-notation file field values into nested [`PhpValue`] maps/lists, matching
    /// PHP's `Form::getPhpFiles()`, with integer `error` and `size`. As with [`Self::php_values`],
    /// the keys stay strings where integer keys make PHP's array a list.
    #[must_use]
    pub fn php_files(&self) -> IndexMap<String, PhpValue> {
        let max_input_vars = self.doc.limits().max_input_vars;
        expand_php(
            self.files().iter().map(|(name, value)| (name, file_value(value))),
            true,
            max_input_vars,
        )
    }

    /// Returns whether a field (or compound field group) with `name` exists.
    ///
    /// Mirrors `Form::has($name)`.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.fields.has(name)
    }

    /// Removes a field (or compound field group) by `name`.
    ///
    /// Mirrors `Form::remove($name)`: a name that reaches nothing removes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldAsArray`] where PHP stops with a fatal `Error`: the last segment of
    /// `name` lies under a field, as in `a[b][c]` when `a[b]` is a field. Returns
    /// [`Error::LimitExceeded`] for a name deeper than `max_form_field_depth`.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        self.fields.remove(name)
    }

    /// Returns the field or compound field group at `name`.
    ///
    /// Mirrors `Form::get($name)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] if `name` is not registered.
    pub fn get(&self, name: &str) -> Result<&FormFieldEntry> {
        self.fields.get_entry(name)
    }

    /// Returns a mutable reference to a single leaf [`FormField`] at `name`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] or [`Error::InvalidFieldOperation`] if `name` refers to a
    /// compound group rather than a single field.
    pub fn get_field_mut(&mut self, name: &str) -> Result<&mut FormField> {
        match self.fields.get_entry_mut(name)? {
            FormFieldEntry::Field(f) => Ok(f),
            FormFieldEntry::Group(_) => Err(Error::InvalidFieldOperation(format!(
                "Field \"{name}\" is a compound group, not a single FormField."
            ))),
        }
    }

    /// Returns a reference to a single leaf [`FormField`] at `name`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] or [`Error::InvalidFieldOperation`] if `name` refers to a
    /// compound group rather than a single field.
    pub fn get_field(&self, name: &str) -> Result<&FormField> {
        match self.fields.get_entry(name)? {
            FormFieldEntry::Field(f) => Ok(f),
            FormFieldEntry::Group(_) => Err(Error::InvalidFieldOperation(format!(
                "Field \"{name}\" is a compound group, not a single FormField."
            ))),
        }
    }

    /// Registers or replaces a [`FormField`] in this form.
    ///
    /// Mirrors `Form::set($field)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] if the field name exceeds `max_form_field_depth`.
    pub fn set(&mut self, field: FormField) -> Result<()> {
        self.fields.add(field)
    }

    /// Returns all leaf fields in document/registration order.
    ///
    /// Mirrors `Form::all()`.
    #[must_use]
    pub fn all(&self) -> Vec<(String, &FormField)> {
        self.fields.all()
    }

    /// Disables choice option validation on every [`ChoiceFormField`] in this form.
    ///
    /// Mirrors `Form::disableValidation()`.
    pub fn disable_validation(&mut self) -> &mut Self {
        self.fields.for_each_mut(|field| {
            if let FormField::Choice(c) = field {
                c.disable_validation();
            }
        });
        self
    }

    fn initialize(&mut self) -> Result<()> {
        // 1. Add clicked submit button if it has a non-empty name
        // A name PHP sees as false, `""` or `"0"`, does not count.
        if let Some(btn_el) = self.doc.element(self.button_node)
            && btn_el.name != "form"
            && let Some(btn_name) = btn_el.get_attr("name")
            && !matches!(btn_name, "" | "0")
        {
            if btn_el.name == "input"
                && btn_el
                    .get_attr("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("image"))
            {
                let x = InputFormField::new_image_coordinate(
                    Arc::clone(&self.doc),
                    self.button_node,
                    format!("{btn_name}.x"),
                    "0".to_owned(),
                );
                let y = InputFormField::new_image_coordinate(
                    Arc::clone(&self.doc),
                    self.button_node,
                    format!("{btn_name}.y"),
                    "0".to_owned(),
                );
                self.fields.add(FormField::Input(x))?;
                self.fields.add(FormField::Input(y))?;
            } else {
                self.fields.add(FormField::Input(InputFormField::new(
                    Arc::clone(&self.doc),
                    self.button_node,
                )?))?;
            }
        }

        // 2. Collect form control nodes in document order matching Symfony's Form::initialize XPath
        let field_nodes = collect_form_field_nodes(&self.doc, self.form_node);
        for node_id in field_nodes {
            self.add_dom_field(node_id)?;
        }

        // 3. Apply <base href> when form has a non-empty action attribute
        if let Some(base) = &self.base_href {
            let action = self
                .doc
                .element(self.form_node)
                .and_then(|e| e.get_attr("action"))
                .unwrap_or("");
            if !action.is_empty() {
                self.current_uri = Some(base.clone());
            }
        }

        Ok(())
    }

    fn add_dom_field(&mut self, node_id: NodeId) -> Result<()> {
        let Some(el) = self.doc.element(node_id) else {
            return Ok(());
        };
        let Some(name) = el.get_attr("name") else {
            return Ok(());
        };
        if matches!(name, "" | "0") {
            return Ok(());
        }

        let tag = el.name.as_str();
        let input_type = el.get_attr("type").unwrap_or("").to_ascii_lowercase();

        if tag == "select" || (tag == "input" && input_type == "checkbox") {
            let choice = ChoiceFormField::new(Arc::clone(&self.doc), node_id)?;
            self.fields.add(FormField::Choice(choice))?;
        } else if tag == "input" && input_type == "radio" {
            let existing_is_choice = matches!(
                self.fields.get_entry(name),
                Ok(FormFieldEntry::Field(FormField::Choice(_)))
            );
            if existing_is_choice {
                if let Ok(FormFieldEntry::Field(FormField::Choice(c))) = self.fields.get_entry_mut(name) {
                    c.add_choice(node_id)?;
                }
            } else {
                let choice = ChoiceFormField::new(Arc::clone(&self.doc), node_id)?;
                self.fields.add(FormField::Choice(choice))?;
            }
        } else if tag == "input" && input_type == "file" {
            let file = FileFormField::new(Arc::clone(&self.doc), node_id)?;
            self.fields.add(FormField::File(file))?;
        } else if tag == "input" && !matches!(input_type.as_str(), "submit" | "button" | "image" | "reset") {
            let input = InputFormField::new(Arc::clone(&self.doc), node_id)?;
            self.fields.add(FormField::Input(input))?;
        } else if tag == "textarea" {
            let ta = TextareaFormField::new(Arc::clone(&self.doc), node_id)?;
            self.fields.add(FormField::Textarea(ta))?;
        }

        Ok(())
    }
}

fn resolve_form_node(doc: &Document, node: NodeId) -> Result<NodeId> {
    let el = doc.element(node).ok_or_else(|| not_an_element(doc, node))?;

    let is_button = el.name == "button"
        || (el.name == "input"
            && matches!(
                el.get_attr("type").unwrap_or("").to_ascii_lowercase().as_str(),
                "submit" | "button" | "image"
            ));

    if is_button {
        if let Some(form_id) = el.get_attr("form") {
            let form = doc.get_element_by_id(form_id).ok_or_else(|| {
                Error::MissingFormAncestor(format!(
                    "The selected node has an invalid form attribute ({form_id})."
                ))
            })?;
            return Ok(form);
        }
        let mut cur = doc.parent(node);
        while let Some(id) = cur {
            if doc.element(id).is_some_and(|e| e.name == "form") {
                return Ok(id);
            }
            cur = doc.parent(id);
        }
        return Err(Error::MissingFormAncestor(
            "The selected node does not have a form ancestor.".to_owned(),
        ));
    }

    if el.name == "form" {
        return Ok(node);
    }

    Err(Error::Logic(format!(
        "Unable to submit on a \"{}\" tag.",
        el.name
    )))
}

fn raw_form_uri(doc: &Document, form_node: NodeId, button_node: NodeId) -> String {
    if button_node != form_node
        && let Some(fa) = doc.element(button_node).and_then(|e| e.get_attr("formaction"))
        && !fa.is_empty()
    {
        return fa.to_owned();
    }
    doc.element(form_node)
        .and_then(|e| e.get_attr("action"))
        .unwrap_or("")
        .to_owned()
}

fn collect_form_field_nodes(doc: &Document, form_node: NodeId) -> Vec<NodeId> {
    let form_id = doc
        .element(form_node)
        .and_then(|e| e.get_attr("id"))
        .map(ToOwned::to_owned);
    let root = doc.root_of(form_node);
    let in_document = matches!(doc.node(root).map(|n| &n.kind), Some(NodeKind::Document));

    let mut out = Vec::new();

    // Helper: check `(not(ancestor::template) or ancestor::turbo-stream)`
    let is_excluded_template = |id: NodeId| -> bool {
        let mut has_template = false;
        let mut has_turbo = false;
        let mut cur = doc.parent(id);
        while let Some(p) = cur {
            if let Some(el) = doc.element(p) {
                if el.name == "template" {
                    has_template = true;
                } else if el.name == "turbo-stream" {
                    has_turbo = true;
                }
            }
            cur = doc.parent(p);
        }
        has_template && !has_turbo
    };

    let is_control = |id: NodeId| -> bool {
        doc.element(id)
            .is_some_and(|e| matches!(e.name.as_str(), "input" | "button" | "textarea" | "select"))
    };

    let is_descendant_of = |mut id: NodeId, ancestor: NodeId| -> bool {
        while let Some(p) = doc.parent(id) {
            if p == ancestor {
                return true;
            }
            id = p;
        }
        false
    };

    if in_document && let Some(ref fid) = form_id {
        // Walk entire document in document order: matches elements with `@form=fid`, or
        // descendants of any `<form id=fid>` without `@form`.
        let mut stack = vec![root];
        while let Some(curr) = stack.pop() {
            if let Some(n) = doc.node(curr) {
                if is_control(curr) && !is_excluded_template(curr) {
                    let el_form_attr = doc.element(curr).and_then(|e| e.get_attr("form"));
                    let matches = match el_form_attr {
                        Some(f) => f == fid.as_str(),
                        None => has_form_ancestor_with_id(doc, curr, fid),
                    };
                    if matches {
                        out.push(curr);
                    }
                }
                for &c in n.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
    } else {
        // Walk descendants of `form_node`
        let mut stack = Vec::new();
        if let Some(n) = doc.node(form_node) {
            for &c in n.children.iter().rev() {
                stack.push(c);
            }
        }
        while let Some(curr) = stack.pop() {
            if let Some(n) = doc.node(curr) {
                if is_control(curr) && !is_excluded_template(curr) && is_descendant_of(curr, form_node) {
                    let has_form_attr = doc.element(curr).is_some_and(|e| e.has_attr("form"));
                    if !in_document || !has_form_attr {
                        out.push(curr);
                    }
                }
                for &c in n.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
    }

    out
}

fn has_form_ancestor_with_id(doc: &Document, mut id: NodeId, target_id: &str) -> bool {
    while let Some(p) = doc.parent(id) {
        if let Some(el) = doc.element(p)
            && el.name == "form"
            && el.get_attr("id") == Some(target_id)
        {
            return true;
        }
        id = p;
    }
    false
}

/// PHP's `getPhpValues()` and `getPhpFiles()`: each field goes through
/// `parse_str(http_build_query([$name => $value]))` and keeps the first variable of that, under
/// the start of the name that is as long as its key; `array_replace_recursive()` merges them.
fn expand_php<'a>(
    fields: impl Iterator<Item = (&'a String, php::PhpValue)>,
    file_fields: bool,
    max_input_vars: usize,
) -> IndexMap<String, PhpValue> {
    let mut merged = PhpArray::new();
    for (name, value) in fields {
        let mut single = PhpArray::new();
        single.set(PhpKey::new(name), value);
        let query = php::http_build_query(&single);
        if query.is_empty() {
            continue;
        }
        let mut expanded = php::parse_str(&query, max_input_vars);
        if file_fields {
            digit_strings_to_ints(&mut expanded);
        }

        // `substr($name, 0, strlen(key($expandedValue)))`, and `current($expandedValue)`.
        let key_len = expanded.first_key().map_or(0, |key| key.len());
        let end = name.len().min(key_len);
        let var_name = if name.is_char_boundary(end) {
            Cow::Borrowed(&name[..end])
        } else {
            Cow::Owned(String::from_utf8_lossy(&name.as_bytes()[..end]).into_owned())
        };
        let value = expanded.first().cloned().unwrap_or(php::PhpValue::Bool(false));

        let mut one = PhpArray::new();
        one.set(PhpKey::new(&var_name), value);
        merged = php::array_replace_recursive(&merged, &one);
    }

    // The top level is a map keyed by name, where PHP has a list when integer keys count from 0.
    merged
        .iter()
        .map(|(key, value)| (key.to_name(), expand(value)))
        .collect()
}

/// The `array_walk_recursive()` of `getPhpFiles()`: an `error` or `size` that is digits is an
/// integer again after `http_build_query()` and `parse_str()` made it a string.
fn digit_strings_to_ints(array: &mut PhpArray) {
    for (key, entry) in array.iter_mut() {
        if let php::PhpValue::Array(inner) = entry {
            digit_strings_to_ints(inner);
        }
        let PhpKey::Str(key) = key else {
            continue;
        };
        if let php::PhpValue::Str(digits) = entry
            && matches!(key.as_str(), "error" | "size")
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            let int = digits.parse().unwrap_or(i64::MAX);
            *entry = php::PhpValue::Int(int);
        }
    }
}

/// A PHP array as [`Form::php_values`] and [`Form::php_files`] return it: a list when its keys
/// are 0 to n-1 in order, otherwise a map.
fn expand(value: &php::PhpValue) -> PhpValue {
    match value {
        php::PhpValue::Str(string) => PhpValue::String(string.clone()),
        php::PhpValue::Int(int) => PhpValue::Int(*int),
        php::PhpValue::Bool(boolean) => PhpValue::Bool(*boolean),
        php::PhpValue::Array(array) if !array.is_empty() && array.is_list() => {
            PhpValue::List(array.iter().map(|(_, value)| expand(value)).collect())
        }
        php::PhpValue::Array(array) => PhpValue::Map(
            array
                .iter()
                .map(|(key, value)| (key.to_name(), expand(value)))
                .collect(),
        ),
    }
}

/// The value of a submitted field as `getValues()` hands it to `http_build_query()`.
fn submitted_value(value: &FieldValue) -> php::PhpValue {
    match value {
        FieldValue::String(string) => php::PhpValue::Str(string.clone()),
        FieldValue::Multiple(items) => {
            let mut list = PhpArray::new();
            for item in items {
                list.push(php::PhpValue::Str(item.clone()));
            }
            php::PhpValue::Array(list)
        }
        FieldValue::None | FieldValue::File(_) => {
            unreachable!("`getValues()` holds neither a field without a value nor a file field")
        }
    }
}

/// The value of a file field as `getFiles()` hands it to `http_build_query()`.
fn file_value(value: &FieldValue) -> php::PhpValue {
    match value {
        // `setFilePath()` stores the path as it is, where `upload()` and `setErrorCode()` store
        // an uploaded file.
        FieldValue::String(path) => php::PhpValue::Str(path.clone()),
        FieldValue::File(file) => {
            let mut map = PhpArray::new();
            for (key, value) in [
                ("name", php::PhpValue::Str(file.name.clone())),
                ("type", php::PhpValue::Str(file.mime_type.clone())),
                ("tmp_name", php::PhpValue::Str(file.tmp_name.clone())),
                ("error", php::PhpValue::Int(i64::from(file.error))),
                ("size", php::PhpValue::Int(file.size as i64)),
            ] {
                map.set(PhpKey::Str(key.to_owned()), value);
            }
            php::PhpValue::Array(map)
        }
        FieldValue::None | FieldValue::Multiple(_) => {
            unreachable!("`getFiles()` holds file fields only")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Form, InputValue, PhpValue};
    use crate::error::Error;
    use crate::form::field::FormField;
    use crate::{Crawler, FieldValue, Limits};
    use indexmap::IndexMap;

    const PAGE: &str = "https://example.com/page";

    fn form_of(html: &str) -> Form {
        Crawler::from_html(html, Some(PAGE), None)
            .expect("the HTML parses")
            .filter("form")
            .expect("the form selects")
            .form(None, None)
            .expect("the form is built")
    }

    /// An array with keys, as PHP would receive from `setValues()`.
    fn group(entries: &[(&str, InputValue)]) -> InputValue {
        InputValue::Map(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        )
    }

    fn list(values: &[&str]) -> InputValue {
        InputValue::List(values.iter().map(|value| InputValue::from(*value)).collect())
    }

    fn values(form: &Form) -> Vec<(String, String)> {
        form.values()
            .into_iter()
            .map(|(name, value)| match value {
                FieldValue::String(string) => (name, string),
                FieldValue::Multiple(items) => (name, format!("[{}]", items.join(", "))),
                other => panic!("`{name}` has {other:?}"),
            })
            .collect()
    }

    fn expected(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn outcome<T>(result: Result<T, Error>) -> String {
        match result {
            Ok(_) => "no error".to_owned(),
            Err(error) => error.to_string(),
        }
    }

    /// What `set_field()` answers when it fails with `Error::FieldNotFound`: the segment.
    fn unreachable(form: &mut Form, name: &str, value: InputValue) -> String {
        match form.set_field(name, value) {
            Err(Error::FieldNotFound(segment)) => segment,
            other => panic!("`{name}` gives {}", outcome(other)),
        }
    }

    /// What `set_field()` answers when it fails with `Error::InvalidFieldOperation`.
    fn refused(form: &mut Form, name: &str, value: InputValue) -> String {
        match form.set_field(name, value) {
            Err(Error::InvalidFieldOperation(message)) => message,
            other => panic!("`{name}` gives {}", outcome(other)),
        }
    }

    /// `FormFieldRegistry::all()` fills an array keyed by name, so a field listed under the name
    /// of an earlier one replaces it. Only a field under the falsy top-level key `0` brings that
    /// about: `0[a]` is listed as `a`.
    #[test]
    fn field_under_falsy_base_key_takes_an_earlier_fields_place() {
        let form = form_of(
            "<form method=\"post\"><textarea name=\"a\">text</textarea><input name=\"0[a]\" type=\"file\" value=\"x\"><textarea name=\"b\">t2</textarea></form>",
        );
        let all = form.all();
        let listed: Vec<(&str, &str)> = all
            .iter()
            .map(|(name, field)| (name.as_str(), field.name()))
            .collect();
        assert_eq!(listed, [("a", "0[a]"), ("b", "b")]);
        assert!(matches!(all[0].1, FormField::File(_)));
        assert_eq!(values(&form), expected(&[("b", "t2")]));
        assert_eq!(form.files().keys().map(String::as_str).collect::<Vec<_>>(), ["a"]);
        assert_eq!(
            form.php_files().keys().map(String::as_str).collect::<Vec<_>>(),
            ["a"]
        );
        // The registry itself keeps both.
        assert!(form.has("a") && form.has("0[a]") && form.has("b"));
        assert_eq!(
            form.get_field("a").expect("`a` is a field").value(),
            FieldValue::String("text".to_owned())
        );
    }

    /// `FormFieldRegistry::set()` lists every leaf of an array first, so it is the first leaf that
    /// is unreachable which fails, under its whole path; and a falsy base lists its entries under
    /// their own key.
    #[test]
    fn array_values_are_set_leaf_by_leaf() {
        let mut form = form_of(
            "<form method=\"post\"><input name=\"[a][b]\"><input name=\"t\"><input name=\"0[a]\"><input name=\"g[x]\"></form>",
        );
        assert_eq!(
            unreachable(&mut form, "[a][b]", group(&[("k", list(&["v"]))])),
            "[a][b][k][0]"
        );
        assert_eq!(
            unreachable(
                &mut form,
                "[a][b]",
                group(&[("k", group(&[("m", InputValue::from("v"))]))])
            ),
            "[a][b][k][m]"
        );
        assert_eq!(
            unreachable(
                &mut form,
                "t",
                group(&[("k", group(&[("m", InputValue::from("v"))]))])
            ),
            "k"
        );
        assert_eq!(unreachable(&mut form, "t", list(&["a", "b"])), "0");
        assert_eq!(
            unreachable(
                &mut form,
                "g",
                group(&[("x", InputValue::from("new")), ("y", list(&["z"]))])
            ),
            "y"
        );
        assert_eq!(
            unreachable(&mut form, "nope", group(&[("k", list(&["v"]))])),
            "nope"
        );
        assert_eq!(
            unreachable(&mut form, "nope", InputValue::List(Vec::new())),
            "nope"
        );
        // A falsy base lists its entries under their own key: `0` given `[k]` sets `0` itself.
        assert_eq!(
            unreachable(&mut form, "0", group(&[("a", InputValue::from("new"))])),
            "a"
        );
        assert_eq!(
            refused(&mut form, "0", list(&["k"])),
            "Cannot set value on a compound field \"0\"."
        );
        assert_eq!(
            refused(&mut form, "g", InputValue::from("s")),
            "Cannot set value on a compound field \"g\"."
        );
        // An empty array sets nothing, once its base is reachable; nothing above changed a value.
        form.set_field("t", InputValue::List(Vec::new()))
            .expect("an empty array sets nothing");
        form.set_field("[a][b]", InputValue::Map(IndexMap::new()))
            .expect("an empty array sets nothing");
        form.set_field("g", group(&[("x", InputValue::from("new"))]))
            .expect("`g[x]` is reachable");
        assert_eq!(
            values(&form),
            expected(&[("[a][b]", ""), ("t", ""), ("a", ""), ("g[x]", "new")])
        );
    }

    /// `Form::remove()` removes what its name reaches. Where the last segment of the name lies
    /// under a field, PHP stops with a fatal `Error`: the port answers with that message.
    #[test]
    fn remove_stops_where_php_uses_a_field_as_an_array() {
        let mut form = form_of(
            "<form method=\"post\"><textarea name=\"a[b]\">t</textarea><input name=\"c\"><select name=\"d\"><option value=\"1\">1</option></select><input name=\"e\" type=\"file\"></form>",
        );
        let fatal = |form: &mut Form, name: &str| match form.remove(name) {
            Err(Error::FieldAsArray(message)) => message,
            other => panic!("remove(`{name}`) gives {}", outcome(other)),
        };
        assert_eq!(
            fatal(&mut form, "a[b][c]"),
            "Cannot use object of type Symfony\\Component\\DomCrawler\\Field\\TextareaFormField as array"
        );
        assert_eq!(
            fatal(&mut form, "c[d]"),
            "Cannot use object of type Symfony\\Component\\DomCrawler\\Field\\InputFormField as array"
        );
        assert_eq!(
            fatal(&mut form, "d[x]"),
            "Cannot use object of type Symfony\\Component\\DomCrawler\\Field\\ChoiceFormField as array"
        );
        assert_eq!(
            fatal(&mut form, "e[x]"),
            "Cannot use object of type Symfony\\Component\\DomCrawler\\Field\\FileFormField as array"
        );
        // Under a field, only the last segment makes PHP use the field as an array: a name that
        // goes deeper still removes nothing, as one that reaches nothing does.
        for name in ["nope", "", "nope[x]", "a[z]", "c[d][e]", "e[x][y]"] {
            form.remove(name)
                .expect("a name that reaches nothing removes nothing");
        }
        form.remove("a[b]").expect("the field is removed");
        form.remove("d").expect("the field is removed");
        assert!(!form.has("a[b]") && !form.has("d") && form.has("e"));
        assert_eq!(values(&form), expected(&[("c", "")]));
    }

    /// A choice names itself, with its name attribute as it is, in the errors of `setValue()`,
    /// and takes its values in their order, stopping at the first it cannot take.
    #[test]
    fn choice_errors_name_the_field_and_come_in_order() {
        let mut form = form_of(
            "<form method=\"post\"><select name=\"a[b]\n\n\" multiple><option value=\"1\">1</option><option value=\"2\">2</option></select><select name=\"s\"><option value=\"v\">v</option></select></form>",
        );
        let name = "a[b]\n\n";
        assert_eq!(
            refused(&mut form, "a[b]", list(&["nope", "v"])),
            format!("Input \"{name}\" cannot take \"nope\" as a value (possible values: \"1\", \"2\").")
        );
        assert_eq!(
            refused(&mut form, "a[b]", list(&["1", "v"])),
            format!("Input \"{name}\" cannot take \"v\" as a value (possible values: \"1\", \"2\").")
        );
        // An array among the values stops PHP with a `TypeError`; the port refuses it in place.
        let nested = InputValue::List(vec![
            InputValue::from("1"),
            InputValue::List(vec![InputValue::from("x")]),
            InputValue::from("nope"),
        ]);
        assert_eq!(
            refused(&mut form, "a[b]", nested),
            format!("Input \"{name}\" cannot take \"an array\" as a value (possible values: \"1\", \"2\").")
        );
        // The port's value for a field that takes several values is a list; PHP keeps the keys of
        // an array with keys, and refuses its values as it refuses those of a list.
        assert_eq!(
            refused(&mut form, "a[b]", group(&[("k", InputValue::from("nope"))])),
            format!("Input \"{name}\" cannot take \"nope\" as a value (possible values: \"1\", \"2\").")
        );
        assert_eq!(
            refused(&mut form, "a[b]", group(&[("k", InputValue::from("1"))])),
            format!("The value for \"{name}\" is a map: a field that takes several values takes a list.")
        );
        assert_eq!(
            refused(&mut form, "s", list(&["v"])),
            "The value for \"s\" cannot be an array."
        );
        assert_eq!(
            refused(&mut form, "s", InputValue::from("nope")),
            "Input \"s\" cannot take \"nope\" as a value (possible values: \"v\")."
        );
        form.set_field("a[b]", list(&["2", "1"]))
            .expect("both are options");
        assert_eq!(values(&form), expected(&[("a[b]", "[2, 1]"), ("s", "v")]));
    }

    /// A choice matches an option where PHP's `==` says two strings are equal: `1` takes `1.0`
    /// and `01`, `2` takes ` 2`.
    #[test]
    fn choice_fields_compare_option_values_as_php_does() {
        let mut form = form_of(
            "<form method=\"post\"><select name=\"s\"><option value=\"1.0\">a</option><option value=\"01\">b</option><option value=\" 2\">c</option><option value=\"3 \">d</option><option value=\"abc\">e</option><option value=\"\">f</option></select><select name=\"m\" multiple><option value=\"01\">a</option><option value=\"1\">b</option><option value=\"1.0\">c</option></select><input type=\"checkbox\" name=\"c\" value=\"1.0\"><input type=\"radio\" name=\"r\" value=\"1.0\"><input type=\"radio\" name=\"r\" value=\"2\"></form>",
        );
        form.set_field("s", InputValue::from("1"))
            .expect("`1` equals `1.0`");
        assert_eq!(values(&form)[0], ("s".to_owned(), "1".to_owned()));
        form.set_field("s", InputValue::from(" 2"))
            .expect("`2` equals ` 2`");
        assert_eq!(values(&form)[0], ("s".to_owned(), " 2".to_owned()));
        form.set_field("s", InputValue::from("1abc"))
            .expect_err("`1abc` is no number");
        assert_eq!(
            refused(&mut form, "s", InputValue::from("9")),
            "Input \"s\" cannot take \"9\" as a value (possible values: \"1.0\", \"01\", \" 2\", \"3 \", \"abc\", \"\")."
        );
        form.set_field("m", list(&["1", "01", "1.0"]))
            .expect("each takes an option of its own");
        assert_eq!(
            refused(&mut form, "m", list(&["1", "2", "1.0"])),
            "Input \"m\" cannot take \"2\" as a value (possible values: \"01\", \"1\", \"1.0\")."
        );
        form.set_field("r", InputValue::from("1"))
            .expect("`1` equals `1.0`");
        form.set_field("c", InputValue::from(true))
            .expect("the checkbox is ticked");
        let value = |name: &str| {
            values(&form)
                .into_iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value)
        };
        assert_eq!(value("m").as_deref(), Some("[1, 01, 1.0]"));
        assert_eq!(value("r").as_deref(), Some("1"));
        assert_eq!(value("c").as_deref(), Some("1.0"));
    }

    /// `getUri()` of a GET form reads the query of the action as PHP's `parse_str()` does, merges
    /// it with the values and writes it back with `http_build_query()`; `getPhpValues()` undoes
    /// the change `parse_str()` makes to a name.
    #[test]
    fn uri_round_trips_the_query_of_the_action_as_php_does() {
        let form = form_of(
            "<form action=\"/s?a.b=1&-1=x&1=y&0=z&a[0]=q&a=q&=e&x[+1]=v&x[ 1]=w&k[]=1&k[2]=3&f=%20&a%5B%5D=1\" method=\"get\"><input name=\"a\" value=\"text\"><input name=\"b\" value=\"v\"></form>",
        );
        assert_eq!(
            form.uri().expect("the URI resolves"),
            "https://example.com/s?a_b=1&0=x&1=y&2=z&a=text&x%5B+1%5D=w&k%5B0%5D=1&k%5B2%5D=3&f=+&b=v"
        );
        let mut php_values = IndexMap::new();
        php_values.insert("a".to_owned(), PhpValue::String("text".to_owned()));
        php_values.insert("b".to_owned(), PhpValue::String("v".to_owned()));
        assert_eq!(form.php_values(), php_values);

        let form = form_of(
            "<form action=\"/s\" method=\"get\"><input name=\"a. b\" value=\"1\"><input name=\"a b\" value=\"2\"><input name=\"a.b\" value=\"3\"><input name=\"a[ b]\" value=\"4\"></form>",
        );
        assert_eq!(
            form.uri().expect("the URI resolves"),
            "https://example.com/s?a.+b=1&a+b=2&a.b=3&a%5B+b%5D=4"
        );
        let mut php_values = IndexMap::new();
        php_values.insert("a. b".to_owned(), PhpValue::String("1".to_owned()));
        php_values.insert("a b".to_owned(), PhpValue::String("2".to_owned()));
        php_values.insert("a.b".to_owned(), PhpValue::String("3".to_owned()));
        php_values.insert(
            "a".to_owned(),
            PhpValue::Map(
                [(" b".to_owned(), PhpValue::String("4".to_owned()))]
                    .into_iter()
                    .collect(),
            ),
        );
        assert_eq!(form.php_values(), php_values);
    }

    /// `parse_str()` reads no more variables than PHP's `max_input_vars`, 1000 by default.
    #[test]
    fn uri_reads_as_many_variables_as_max_input_vars() {
        let query = (1..=1003)
            .map(|index| format!("k{index}=1"))
            .collect::<Vec<_>>()
            .join("&");
        let html =
            format!("<form action=\"/s?{query}\" method=\"get\"><input name=\"z\" value=\"9\"></form>");
        let uri = |limits: Limits| {
            let mut crawler = Crawler::new(Some(PAGE), None).with_limits(limits);
            crawler.add_html_content(&html, "UTF-8").expect("the HTML parses");
            crawler
                .filter("form")
                .expect("the form selects")
                .form(None, None)
                .expect("the form is built")
                .uri()
                .expect("the URI resolves")
        };
        let default = uri(Limits::new());
        assert!(
            default.starts_with("https://example.com/s?k1=1&k2=1&k3=1&"),
            "{default}"
        );
        assert!(default.ends_with("&k999=1&k1000=1&z=9"), "{default}");
        // PHP's `-1` reads every variable, and `0` reads none: the query of the action is lost.
        let unlimited = uri(Limits::new().with_max_input_vars(usize::MAX));
        assert!(unlimited.ends_with("&k1003=1&z=9"), "{unlimited}");
        assert_eq!(
            uri(Limits::new().with_max_input_vars(0)),
            "https://example.com/s?z=9"
        );
    }

    /// Where integer keys make PHP's `getPhpValues()` and `getPhpFiles()` a list, the port returns
    /// its map with the keys as strings: two fields named `0[]` give PHP `["", ""]`.
    #[test]
    fn php_values_stay_a_map_where_php_answers_a_list() {
        let form = form_of("<form method=\"post\"><input name=\"0[]\"><input name=\"0[]\"></form>");
        let empty = || PhpValue::String(String::new());
        let mut expected = IndexMap::new();
        expected.insert("0".to_owned(), empty());
        expected.insert("1".to_owned(), empty());
        assert_eq!(form.php_values(), expected);
        assert_eq!(form.php_files(), IndexMap::new());

        let form = form_of(
            "<form method=\"post\"><input type=\"file\" name=\"0[]\"><input type=\"file\" name=\"0[]\"></form>",
        );
        assert_eq!(form.php_values(), IndexMap::new());
        let files = form.php_files();
        assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), ["0", "1"]);
        for value in files.values() {
            let PhpValue::Map(file) = value else {
                panic!("a file is a map, not {value:?}");
            };
            assert_eq!(file["name"], empty());
            assert_eq!(file["error"], PhpValue::Int(4));
        }
    }

    /// `setFilePath()` stores the path as it is, where `upload()` and `setErrorCode()` store an
    /// uploaded file: for `doc[main]` given error code 2 and `doc[extra]` given a path, PHP's
    /// `getFiles()` answers `["doc[main]" => [..., "error" => 2, ...], "doc[extra]" => "/tmp/x"]`,
    /// and `getPhpFiles()` expands the path as a string.
    #[test]
    fn a_file_field_set_with_a_path_holds_the_path() {
        let mut form = form_of(
            "<form method=\"post\"><input type=\"file\" name=\"doc[main]\"><input type=\"file\" name=\"doc[extra]\"></form>",
        );
        form.get_field_mut("doc[main]")
            .expect("the field exists")
            .as_file_mut()
            .expect("a file field")
            .set_error_code(2)
            .expect("a valid code");
        form.get_field_mut("doc[extra]")
            .expect("the field exists")
            .as_file_mut()
            .expect("a file field")
            .set_file_path("/tmp/example-upload.txt");
        let files = form.files();
        assert!(matches!(&files["doc[main]"], FieldValue::File(file) if file.error == 2));
        assert_eq!(
            files["doc[extra]"],
            FieldValue::String("/tmp/example-upload.txt".to_owned())
        );
        let files = form.php_files();
        let PhpValue::Map(doc) = &files["doc"] else {
            panic!("`doc` is a map, not {:?}", files["doc"]);
        };
        assert!(matches!(&doc["main"], PhpValue::Map(file) if file["error"] == PhpValue::Int(2)));
        assert_eq!(
            doc["extra"],
            PhpValue::String("/tmp/example-upload.txt".to_owned())
        );
    }

    /// The error of a relative action without a base URI names PHP's `AbstractUriElement`, as
    /// `Link` and `Image` do too.
    #[test]
    fn relative_action_without_a_base_uri_names_abstract_uri_element() {
        let error = Crawler::from_html(
            "<form action=\"/s\" method=\"post\"><input name=\"a\"></form>",
            None,
            None,
        )
        .expect("the HTML parses")
        .filter("form")
        .expect("the form selects")
        .form(None, None)
        .expect_err("the action is relative");
        assert_eq!(
            error.to_string(),
            "The URL of the element is relative, so you must define its base URI passing an absolute URL to the constructor of the \"Symfony\\Component\\DomCrawler\\AbstractUriElement\" class (\"\" was passed)."
        );
    }
}
