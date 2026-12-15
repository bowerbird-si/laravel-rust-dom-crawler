//! HTML form representation matching `Symfony\Component\DomCrawler\Form` (v8.2.1, MIT).

pub(crate) mod field;
pub(crate) mod registry;

use std::sync::Arc;

use indexmap::IndexMap;

use crate::dom::{Document, NodeId, NodeKind};
use crate::error::{Error, Result};
use crate::form::field::{
    ChoiceFormField, FieldValue, FileFormField, FormField, InputFormField, TextareaFormField,
};
use crate::form::registry::{FormFieldEntry, FormFieldRegistry, FormInputValue, split_segments};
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
        validate_element_base_uri(&raw_uri, current_uri.as_deref(), "Form")?;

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
            let (before_frag, fragment) = match uri.find('#') {
                Some(pos) => (&uri[..pos], &uri[pos..]),
                None => (uri.as_str(), ""),
            };
            let (base, existing_query) = match before_frag.find('?') {
                Some(pos) => (&before_frag[..pos], Some(&before_frag[pos + 1..])),
                None => (before_frag, None),
            };

            let mut merged: IndexMap<String, FieldValue> = IndexMap::new();
            if let Some(q) = existing_query {
                for (k, v) in parse_query_pairs(q) {
                    merged.insert(k, FieldValue::String(v));
                }
            }
            for (k, v) in self.values() {
                merged.insert(k, v);
            }

            let qs = build_query_string(&merged);
            uri = if qs.is_empty() {
                format!("{base}{fragment}")
            } else {
                format!("{base}?{qs}{fragment}")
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
    #[must_use]
    pub fn php_values(&self) -> IndexMap<String, PhpValue> {
        expand_php_map(&self.values(), false, self.doc.limits().max_form_field_depth)
    }

    /// Expands bracket-notation file field values into nested [`PhpValue`] maps/lists, matching
    /// PHP's `Form::getPhpFiles()`.
    #[must_use]
    pub fn php_files(&self) -> IndexMap<String, PhpValue> {
        expand_php_map(&self.files(), true, self.doc.limits().max_form_field_depth)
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
    /// Mirrors `Form::remove($name)`.
    pub fn remove(&mut self, name: &str) {
        self.fields.remove(name);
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
        if let Some(btn_el) = self.doc.element(self.button_node)
            && btn_el.name != "form"
            && let Some(btn_name) = btn_el.get_attr("name")
            && !btn_name.is_empty()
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
        if name.is_empty() {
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
    let el = doc.element(node).ok_or_else(|| Error::InvalidNodeType {
        expected: "form or submit button element".to_owned(),
        actual: doc.node_name(node).to_owned(),
    })?;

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

    Err(Error::InvalidNodeType {
        expected: "form or submit button tag".to_owned(),
        actual: el.name.clone(),
    })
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

fn expand_php_map(
    flat: &IndexMap<String, FieldValue>,
    is_files: bool,
    max_depth: usize,
) -> IndexMap<String, PhpValue> {
    let mut root: IndexMap<String, PhpValue> = IndexMap::new();

    for (name, val) in flat {
        let Ok(segments) = split_segments(name, max_depth) else {
            continue;
        };
        let php_val = field_value_to_php(val, is_files);
        insert_php_path(&mut root, &segments, php_val);
    }

    // Normalize pure 0..N integer-keyed nested maps to lists (matching PHP's array_is_list)
    for v in root.values_mut() {
        normalize_php_lists(v);
    }
    root
}

fn field_value_to_php(val: &FieldValue, is_files: bool) -> PhpValue {
    match val {
        FieldValue::String(s) => PhpValue::String(s.clone()),
        FieldValue::Multiple(items) => {
            PhpValue::List(items.iter().map(|s| PhpValue::String(s.clone())).collect())
        }
        FieldValue::File(f) => {
            let mut map = IndexMap::new();
            map.insert("name".to_owned(), PhpValue::String(f.name.clone()));
            map.insert("type".to_owned(), PhpValue::String(f.mime_type.clone()));
            map.insert("tmp_name".to_owned(), PhpValue::String(f.tmp_name.clone()));
            if is_files {
                map.insert("error".to_owned(), PhpValue::Int(i64::from(f.error)));
                map.insert("size".to_owned(), PhpValue::Int(f.size as i64));
            } else {
                map.insert("error".to_owned(), PhpValue::String(f.error.to_string()));
                map.insert("size".to_owned(), PhpValue::String(f.size.to_string()));
            }
            PhpValue::Map(map)
        }
        FieldValue::None => PhpValue::String(String::new()),
    }
}

fn insert_php_path(map: &mut IndexMap<String, PhpValue>, segments: &[String], val: PhpValue) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    let key = if first.is_empty() {
        next_php_numeric_key(map)
    } else {
        first.clone()
    };

    if rest.is_empty() {
        if let (Some(PhpValue::Map(existing)), PhpValue::Map(incoming)) = (map.get_mut(&key), &val) {
            for (ik, iv) in incoming {
                existing.insert(ik.clone(), iv.clone());
            }
        } else {
            map.insert(key, val);
        }
        return;
    }

    let entry = map.entry(key).or_insert_with(|| PhpValue::Map(IndexMap::new()));
    if !matches!(entry, PhpValue::Map(_)) {
        *entry = PhpValue::Map(IndexMap::new());
    }
    if let PhpValue::Map(child) = entry {
        insert_php_path(child, rest, val);
    }
}

fn next_php_numeric_key(map: &IndexMap<String, PhpValue>) -> String {
    let mut max_int: Option<i64> = None;
    for k in map.keys() {
        if let Ok(n) = k.parse::<i64>()
            && n >= 0
            && k == &n.to_string()
        {
            max_int = Some(match max_int {
                Some(m) => m.max(n),
                None => n,
            });
        }
    }
    match max_int {
        Some(m) => (m + 1).to_string(),
        None => "0".to_owned(),
    }
}

fn normalize_php_lists(val: &mut PhpValue) {
    if let PhpValue::Map(map) = val {
        for v in map.values_mut() {
            normalize_php_lists(v);
        }
        let is_list = !map.is_empty() && map.keys().enumerate().all(|(i, k)| *k == i.to_string());
        if is_list {
            let items: Vec<PhpValue> = map.drain(..).map(|(_, v)| v).collect();
            *val = PhpValue::List(items);
        }
    }
}

fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.find('=') {
            Some(pos) => (&pair[..pos], &pair[pos + 1..]),
            None => (pair, ""),
        };
        out.push((form_url_decode(k), form_url_decode(v)));
    }
    out
}

fn build_query_string(values: &IndexMap<String, FieldValue>) -> String {
    let mut parts = Vec::new();
    for (k, v) in values {
        match v {
            FieldValue::String(s) => {
                parts.push(format!("{}={}", form_url_encode(k), form_url_encode(s)));
            }
            FieldValue::Multiple(items) => {
                for (i, item) in items.iter().enumerate() {
                    let key = format!("{k}[{i}]");
                    parts.push(format!("{}={}", form_url_encode(&key), form_url_encode(item)));
                }
            }
            FieldValue::File(_) | FieldValue::None => {}
        }
    }
    parts.join("&")
}

/// Encodes according to PHP `http_build_query` (`PHP_QUERY_RFC1738`: spaces as `+`).
fn form_url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                out.push(char::from(b));
            }
            b' ' => out.push('+'),
            other => {
                out.push('%');
                out.push(hex_upper(other >> 4));
                out.push(hex_upper(other & 0x0F));
            }
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn form_url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
