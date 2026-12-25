//! HTML form field types matching `Symfony\Component\DomCrawler\Field\*` (v8.2.1, MIT).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::{Document, NodeId, NodeKind, normalize_whitespace};
use crate::error::{Error, Result, not_an_element};
use crate::form::php_string::smart_strcmp;
use crate::form::registry::FormInputValue;

static TEMP_UPLOAD_COUNTER: AtomicU64 = AtomicU64::new(1);

/// PHP upload error constants matching `UPLOAD_ERR_*`.
pub mod upload_error {
    /// No error; file uploaded with success (`UPLOAD_ERR_OK`).
    pub const OK: i32 = 0;
    /// File exceeds `upload_max_filesize` (`UPLOAD_ERR_INI_SIZE`).
    pub const INI_SIZE: i32 = 1;
    /// File exceeds `MAX_FILE_SIZE` (`UPLOAD_ERR_FORM_SIZE`).
    pub const FORM_SIZE: i32 = 2;
    /// File was only partially uploaded (`UPLOAD_ERR_PARTIAL`).
    pub const PARTIAL: i32 = 3;
    /// No file was uploaded (`UPLOAD_ERR_NO_FILE`).
    pub const NO_FILE: i32 = 4;
    /// Missing temporary folder (`UPLOAD_ERR_NO_TMP_DIR`).
    pub const NO_TMP_DIR: i32 = 6;
    /// Failed to write file to disk (`UPLOAD_ERR_CANT_WRITE`).
    pub const CANT_WRITE: i32 = 7;
    /// A PHP extension stopped the file upload (`UPLOAD_ERR_EXTENSION`).
    pub const EXTENSION: i32 = 8;
}

/// Guard that deletes a temporary uploaded copy when all clones of the [`UploadedFile`] drop.
#[derive(Debug)]
struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Metadata for a file input matching PHP's `$_FILES` entry shape.
#[derive(Debug, Clone)]
pub struct UploadedFile {
    /// Original file basename.
    pub name: String,
    /// MIME type (empty string by default, matching Symfony).
    pub mime_type: String,
    /// Path to the temporary uploaded copy (empty when no file was uploaded).
    pub tmp_name: String,
    /// PHP upload error code (`0` = `UPLOAD_ERR_OK`, `4` = `UPLOAD_ERR_NO_FILE`, etc.).
    pub error: i32,
    /// File size in bytes.
    pub size: u64,
    _guard: Option<Arc<TempFileGuard>>,
}

impl PartialEq for UploadedFile {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.mime_type == other.mime_type
            && self.tmp_name == other.tmp_name
            && self.error == other.error
            && self.size == other.size
    }
}

impl Eq for UploadedFile {}

/// Value stored in a [`FormField`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldValue {
    /// Single string value (text input, textarea, single select, checked checkbox/radio, or file path).
    String(String),
    /// Multiple string values (`<select multiple>`).
    Multiple(Vec<String>),
    /// File upload metadata (`FileFormField`).
    File(UploadedFile),
    /// Unset value (unchecked checkbox/radio or unselected `<select size="N">`).
    None,
}

impl From<&str> for FieldValue {
    fn from(s: &str) -> Self {
        Self::String(s.to_owned())
    }
}

impl From<String> for FieldValue {
    fn from(s: String) -> Self {
        Self::String(s)
    }
}

impl From<Vec<String>> for FieldValue {
    fn from(v: Vec<String>) -> Self {
        Self::Multiple(v)
    }
}

impl From<bool> for FieldValue {
    fn from(b: bool) -> Self {
        if b {
            Self::String("on".to_owned())
        } else {
            Self::None
        }
    }
}

/// Value accepted when assigning to a choice field (`ChoiceFormField::select`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChoiceInput {
    /// Single string value.
    String(String),
    /// Multiple string values (for `<select multiple>`).
    Multiple(Vec<String>),
    /// Boolean check/uncheck (for checkboxes).
    Bool(bool),
}

impl From<&str> for ChoiceInput {
    fn from(s: &str) -> Self {
        Self::String(s.to_owned())
    }
}

impl From<String> for ChoiceInput {
    fn from(s: String) -> Self {
        Self::String(s)
    }
}

impl From<Vec<String>> for ChoiceInput {
    fn from(v: Vec<String>) -> Self {
        Self::Multiple(v)
    }
}

impl From<Vec<&str>> for ChoiceInput {
    fn from(v: Vec<&str>) -> Self {
        Self::Multiple(v.into_iter().map(ToOwned::to_owned).collect())
    }
}

impl From<bool> for ChoiceInput {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

/// Choice field subtype (`select`, `checkbox`, or `radio`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChoiceType {
    /// `<select>` element.
    Select,
    /// `<input type="checkbox">`.
    Checkbox,
    /// `<input type="radio">` group.
    Radio,
}

impl ChoiceType {
    /// Returns the PHP string representation (`"select"`, `"checkbox"`, or `"radio"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Checkbox => "checkbox",
            Self::Radio => "radio",
        }
    }
}

/// Polymorphic HTML form field (`Input`, `Textarea`, `Choice`, or `File`).
///
/// Mirrors `Symfony\Component\DomCrawler\Field\FormField`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum FormField {
    /// `<input>` (text/hidden/email/etc.) or submitted `<button>`.
    Input(InputFormField),
    /// `<textarea>`.
    Textarea(TextareaFormField),
    /// `<select>`, `<input type="checkbox">`, or `<input type="radio">`.
    Choice(ChoiceFormField),
    /// `<input type="file">`.
    File(FileFormField),
}

impl FormField {
    /// Returns the field's `name` attribute (with `[]` stripped for `<select multiple>`).
    ///
    /// Mirrors `FormField::getName()`.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Input(f) => &f.name,
            Self::Textarea(f) => &f.name,
            Self::Choice(f) => &f.name,
            Self::File(f) => &f.name,
        }
    }

    /// Returns the underlying element [`NodeId`].
    #[must_use]
    pub const fn node(&self) -> NodeId {
        match self {
            Self::Input(f) => f.node,
            Self::Textarea(f) => f.node,
            Self::Choice(f) => f.node,
            Self::File(f) => f.node,
        }
    }

    /// Returns the owning document.
    #[must_use]
    pub fn document(&self) -> &Arc<Document> {
        match self {
            Self::Input(f) => &f.doc,
            Self::Textarea(f) => &f.doc,
            Self::Choice(f) => &f.doc,
            Self::File(f) => &f.doc,
        }
    }

    /// Returns the current field value.
    ///
    /// Mirrors `FormField::getValue()`.
    #[must_use]
    pub fn value(&self) -> FieldValue {
        match self {
            Self::Input(f) => FieldValue::String(f.value.clone()),
            Self::Textarea(f) => FieldValue::String(f.value.clone()),
            Self::Choice(f) => f.value(),
            Self::File(f) => f.value(),
        }
    }

    /// Returns whether this field should be included in submitted form values.
    ///
    /// Mirrors `FormField::hasValue()`.
    #[must_use]
    pub fn has_value(&self) -> bool {
        match self {
            Self::Choice(f) => f.has_value(),
            Self::Input(_) | Self::Textarea(_) | Self::File(_) => true,
        }
    }

    /// Returns whether this field is disabled (directly or via a disabled `<fieldset>` outside its
    /// first `<legend>`).
    ///
    /// Mirrors `FormField::isDisabled()`.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        match self {
            Self::Input(f) => is_node_disabled(&f.doc, f.node),
            Self::Textarea(f) => is_node_disabled(&f.doc, f.node),
            Self::Choice(f) => f.is_disabled(),
            Self::File(f) => is_node_disabled(&f.doc, f.node),
        }
    }

    /// Returns the `<label>` element associated with this field (`label[for=id]` or nearest
    /// ancestor `<label>`), if any.
    ///
    /// Mirrors `FormField::getLabel()`.
    #[must_use]
    pub fn label(&self) -> Option<NodeId> {
        find_label(self.document(), self.node())
    }

    /// Returns the trimmed text content of the associated `<label>` element, if any.
    #[must_use]
    pub fn label_text(&self) -> Option<String> {
        let lbl = self.label()?;
        Some(self.document().text_content(lbl).trim().to_owned())
    }

    /// Sets the field's value from a string.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if a choice field rejects the value.
    pub fn set_string_value(&mut self, value: Option<&str>) -> Result<()> {
        match self {
            Self::Input(f) => {
                f.set_value(value);
                Ok(())
            }
            Self::Textarea(f) => {
                f.set_value(value);
                Ok(())
            }
            Self::Choice(f) => f.select(ChoiceInput::String(value.unwrap_or("").to_owned())),
            Self::File(f) => {
                f.upload(value);
                Ok(())
            }
        }
    }

    /// Returns a reference to the inner [`ChoiceFormField`] if this is a choice field.
    #[must_use]
    pub fn as_choice(&self) -> Option<&ChoiceFormField> {
        match self {
            Self::Choice(c) => Some(c),
            _ => None,
        }
    }

    /// Returns a mutable reference to the inner [`ChoiceFormField`] if this is a choice field.
    #[must_use]
    pub fn as_choice_mut(&mut self) -> Option<&mut ChoiceFormField> {
        match self {
            Self::Choice(c) => Some(c),
            _ => None,
        }
    }

    /// Returns a reference to the inner [`FileFormField`] if this is a file field.
    #[must_use]
    pub fn as_file(&self) -> Option<&FileFormField> {
        match self {
            Self::File(f) => Some(f),
            _ => None,
        }
    }

    /// Returns a mutable reference to the inner [`FileFormField`] if this is a file field.
    #[must_use]
    pub fn as_file_mut(&mut self) -> Option<&mut FileFormField> {
        match self {
            Self::File(f) => Some(f),
            _ => None,
        }
    }
}

/// Text/hidden/button `<input>` form field.
///
/// Mirrors `Symfony\Component\DomCrawler\Field\InputFormField`.
#[derive(Debug, Clone)]
pub struct InputFormField {
    doc: Arc<Document>,
    node: NodeId,
    name: String,
    value: String,
}

impl InputFormField {
    /// Creates an `InputFormField` from an `<input>` or `<button>` element.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Logic`] if the element is not an `<input>` or `<button>`, or is a
    /// checkbox or file input.
    pub fn new(doc: Arc<Document>, node: NodeId) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| not_an_element(&doc, node))?;
        if el.name != "input" && el.name != "button" {
            return Err(Error::Logic(format!(
                "An InputFormField can only be created from an input or button tag ({} given).",
                el.name
            )));
        }
        let input_type = el.get_attr("type").unwrap_or("").to_ascii_lowercase();
        if input_type == "checkbox" {
            return Err(Error::Logic(
                "Checkboxes should be instances of ChoiceFormField.".to_owned(),
            ));
        }
        if input_type == "file" {
            return Err(Error::Logic(
                "File inputs should be instances of FileFormField.".to_owned(),
            ));
        }
        let name = el.get_attr("name").unwrap_or("").to_owned();
        let value = el.get_attr("value").unwrap_or("").to_owned();
        Ok(Self {
            doc,
            node,
            name,
            value,
        })
    }

    /// Creates a synthetic coordinate field (e.g. `coord.x` = `"0"`) for `<input type="image">`.
    pub(crate) fn new_image_coordinate(
        doc: Arc<Document>,
        node: NodeId,
        name: String,
        value: String,
    ) -> Self {
        Self {
            doc,
            node,
            name,
            value,
        }
    }

    /// Returns the field's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the field's current string value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Sets the field's value (`None` becomes `""`).
    pub fn set_value(&mut self, value: Option<&str>) {
        self.value = value.unwrap_or("").to_owned();
    }
}

/// `<textarea>` form field.
///
/// Mirrors `Symfony\Component\DomCrawler\Field\TextareaFormField`.
#[derive(Debug, Clone)]
pub struct TextareaFormField {
    doc: Arc<Document>,
    node: NodeId,
    name: String,
    value: String,
}

impl TextareaFormField {
    /// Creates a `TextareaFormField` from a `<textarea>` element.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Logic`] if the element is not a `<textarea>`.
    pub fn new(doc: Arc<Document>, node: NodeId) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| not_an_element(&doc, node))?;
        if el.name != "textarea" {
            return Err(Error::Logic(format!(
                "A TextareaFormField can only be created from a textarea tag ({} given).",
                el.name
            )));
        }
        let name = el.get_attr("name").unwrap_or("").to_owned();
        let value = doc.text_content(node);
        Ok(Self {
            doc,
            node,
            name,
            value,
        })
    }

    /// Returns the field's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the field's current text value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Sets the field's value (`None` becomes `""`).
    pub fn set_value(&mut self, value: Option<&str>) {
        self.value = value.unwrap_or("").to_owned();
    }
}

#[derive(Debug, Clone)]
struct ChoiceOption {
    value: String,
    text: String,
    disabled: bool,
}

/// Choice form field (`<select>`, `<input type="checkbox">`, or `<input type="radio">`).
///
/// Mirrors `Symfony\Component\DomCrawler\Field\ChoiceFormField`.
#[derive(Debug, Clone)]
pub struct ChoiceFormField {
    doc: Arc<Document>,
    node: NodeId,
    name: String,
    choice_type: ChoiceType,
    multiple: bool,
    options: Vec<ChoiceOption>,
    single_value: Option<String>,
    multi_value: Vec<String>,
    selected_option: Option<usize>,
    selected_options: Vec<Option<usize>>,
    checked_radio: Option<usize>,
    validation_disabled: bool,
}

impl ChoiceFormField {
    /// Creates a `ChoiceFormField` from a `<select>`, checkbox, or radio element.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Logic`] if the node is not a supported choice element.
    pub fn new(doc: Arc<Document>, node: NodeId) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| not_an_element(&doc, node))?;
        if el.name != "input" && el.name != "select" {
            return Err(Error::Logic(format!(
                "A ChoiceFormField can only be created from an input or select tag ({} given).",
                el.name
            )));
        }

        let mut name = el.get_attr("name").unwrap_or("").to_owned();
        let mut options = Vec::new();
        let mut multiple = false;
        let mut single_value: Option<String> = None;
        let mut multi_value: Vec<String> = Vec::new();
        let mut selected_option: Option<usize> = None;
        let mut selected_options: Vec<Option<usize>> = Vec::new();
        let mut checked_radio: Option<usize> = None;

        let choice_type = if el.name == "input" {
            let t = el.get_attr("type").unwrap_or("").to_ascii_lowercase();
            let ct = match t.as_str() {
                "checkbox" => ChoiceType::Checkbox,
                "radio" => ChoiceType::Radio,
                _ => {
                    return Err(Error::Logic(format!(
                        "A ChoiceFormField can only be created from an input tag with a type of checkbox or radio (given type is \"{}\").",
                        el.get_attr("type").unwrap_or("")
                    )));
                }
            };
            let opt = build_option_value(&doc, node, false);
            if el.has_attr("checked") {
                single_value = Some(opt.value.clone());
                if ct == ChoiceType::Radio {
                    checked_radio = Some(0);
                }
            }
            options.push(opt);
            ct
        } else {
            if el.has_attr("multiple") {
                multiple = true;
                name = name.replace("[]", "");
            }

            let option_nodes = collect_descendant_options(&doc, node);
            let mut found_selected = false;
            for opt_node in option_nodes {
                let opt = build_option_value(&doc, opt_node, true);
                let idx = options.len();
                let is_sel = doc.element(opt_node).is_some_and(|e| e.has_attr("selected"));
                if is_sel {
                    found_selected = true;
                    if multiple {
                        multi_value.push(opt.value.clone());
                        selected_options.push(Some(idx));
                    } else {
                        single_value = Some(opt.value.clone());
                        selected_option = Some(idx);
                    }
                }
                options.push(opt);
            }

            // If no option is selected on a single select (with size <= 1), pick first enabled
            // option (or first option if all are disabled).
            if !found_selected && !multiple && !options.is_empty() {
                let size_gt_one = el
                    .get_attr("size")
                    .and_then(parse_html_leading_uint)
                    .is_some_and(|n| n > 1);
                if !size_gt_one {
                    let chosen = options.iter().position(|o| !o.disabled).unwrap_or(0);
                    single_value = Some(options[chosen].value.clone());
                    selected_option = Some(chosen);
                }
            }

            ChoiceType::Select
        };

        Ok(Self {
            doc,
            node,
            name,
            choice_type,
            multiple,
            options,
            single_value,
            multi_value,
            selected_option,
            selected_options,
            checked_radio,
            validation_disabled: false,
        })
    }

    /// Returns the choice field's subtype (`select`, `checkbox`, or `radio`).
    ///
    /// Mirrors `ChoiceFormField::getType()`.
    #[must_use]
    pub const fn field_type(&self) -> ChoiceType {
        self.choice_type
    }

    /// Returns whether this field accepts multiple values (`<select multiple>`).
    ///
    /// Mirrors `ChoiceFormField::isMultiple()`.
    #[must_use]
    pub const fn is_multiple(&self) -> bool {
        self.multiple
    }

    /// Returns the available option values in document order.
    ///
    /// Mirrors `ChoiceFormField::availableOptionValues()`.
    #[must_use]
    pub fn available_option_values(&self) -> Vec<String> {
        self.options.iter().map(|o| o.value.clone()).collect()
    }

    /// Disables option value validation on this choice field.
    ///
    /// Mirrors `ChoiceFormField::disableValidation()`.
    pub fn disable_validation(&mut self) -> &mut Self {
        self.validation_disabled = true;
        self
    }

    /// Returns whether this choice field has a value to submit.
    ///
    /// Mirrors `ChoiceFormField::hasValue()`.
    #[must_use]
    pub fn has_value(&self) -> bool {
        if self.multiple {
            true
        } else {
            self.single_value.is_some()
        }
    }

    /// Returns the current field value.
    #[must_use]
    pub fn value(&self) -> FieldValue {
        if self.multiple {
            FieldValue::Multiple(self.multi_value.clone())
        } else {
            match &self.single_value {
                Some(v) => FieldValue::String(v.clone()),
                None => FieldValue::None,
            }
        }
    }

    /// Returns the value to submit, excluding disabled selected options in `<select multiple>`.
    ///
    /// Mirrors `ChoiceFormField::getSubmittedValue()`.
    #[must_use]
    pub fn submitted_value(&self) -> FieldValue {
        if !self.multiple {
            return self.value();
        }
        let mut out = Vec::new();
        for (idx, val) in self.multi_value.iter().enumerate() {
            let disabled = self
                .selected_options
                .get(idx)
                .copied()
                .flatten()
                .and_then(|opt_idx| self.options.get(opt_idx))
                .is_some_and(|o| o.disabled);
            if !disabled {
                out.push(val.clone());
            }
        }
        FieldValue::Multiple(out)
    }

    /// Returns whether the field or its currently selected option is disabled.
    ///
    /// Mirrors `ChoiceFormField::isDisabled()`.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        if self.choice_type == ChoiceType::Checkbox {
            return is_node_disabled(&self.doc, self.node);
        }
        if self.choice_type == ChoiceType::Select && is_node_disabled(&self.doc, self.node) {
            return true;
        }
        if self.choice_type == ChoiceType::Radio {
            return self
                .checked_radio
                .and_then(|i| self.options.get(i))
                .is_some_and(|o| o.disabled);
        }
        if self.choice_type == ChoiceType::Select && !self.multiple {
            return self
                .selected_option
                .and_then(|i| self.options.get(i))
                .is_some_and(|o| o.disabled);
        }
        false
    }

    /// Ticks a checkbox field.
    ///
    /// Mirrors `ChoiceFormField::tick()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if this field is not a checkbox.
    pub fn tick(&mut self) -> Result<()> {
        if self.choice_type != ChoiceType::Checkbox {
            return Err(Error::Logic(format!(
                "You cannot tick \"{}\" as it is not a checkbox ({}).",
                self.name,
                self.choice_type.as_str()
            )));
        }
        self.select(ChoiceInput::Bool(true))
    }

    /// Unticks a checkbox field.
    ///
    /// Mirrors `ChoiceFormField::untick()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if this field is not a checkbox.
    pub fn untick(&mut self) -> Result<()> {
        if self.choice_type != ChoiceType::Checkbox {
            return Err(Error::Logic(format!(
                "You cannot untick \"{}\" as it is not a checkbox ({}).",
                self.name,
                self.choice_type.as_str()
            )));
        }
        self.select(ChoiceInput::Bool(false))
    }

    /// Selects option(s) by value (or checks/unchecks a checkbox).
    ///
    /// Mirrors `ChoiceFormField::select()` / `setValue()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if an array is passed to a single choice field or
    /// a value is not among available options (when validation is enabled).
    pub fn select(&mut self, input: impl Into<ChoiceInput>) -> Result<()> {
        let input = input.into();
        if self.choice_type == ChoiceType::Checkbox {
            match input {
                ChoiceInput::Bool(false) => {
                    self.single_value = None;
                    return Ok(());
                }
                ChoiceInput::Bool(true) => {
                    self.single_value = self.options.first().map(|o| o.value.clone());
                    return Ok(());
                }
                _ => {}
            }
        }

        let vals: Vec<String> = match input {
            ChoiceInput::Multiple(v) => {
                if !self.multiple {
                    return Err(Error::InvalidFieldOperation(format!(
                        "The value for \"{}\" cannot be an array.",
                        self.name
                    )));
                }
                v
            }
            ChoiceInput::String(s) => vec![s],
            ChoiceInput::Bool(b) => vec![if b { "1".to_owned() } else { String::new() }],
        };

        for v in &vals {
            if !self.contains_option(v) {
                return Err(self.value_not_an_option(v));
            }
        }

        if self.multiple {
            self.selected_options.clear();
            let mut used = Vec::new();
            for v in &vals {
                let mut matched = None;
                for (i, opt) in self.options.iter().enumerate() {
                    if php_loose_eq(&opt.value, v) && !used.contains(&i) {
                        used.push(i);
                        matched = Some(i);
                        break;
                    }
                }
                self.selected_options.push(matched);
            }
            self.multi_value = vals;
        } else {
            let v = vals.into_iter().next().unwrap_or_default();
            if self.choice_type == ChoiceType::Radio {
                self.check_radio(&v);
            } else if self.choice_type == ChoiceType::Select {
                self.selected_option = self.options.iter().position(|o| php_loose_eq(&o.value, &v));
            }
            self.single_value = Some(v);
        }

        Ok(())
    }

    /// `ChoiceFormField::setValue()` with the array `FormFieldRegistry::set()` passed for a
    /// choice: one for a field without `multiple` is refused before it is looked at. For a field
    /// with `multiple`, the values count in their order, and the first that is not one of the
    /// options stops it; one that is an array itself stops it the same way, where PHP stops with
    /// a `TypeError` instead. PHP keeps the keys of an array with keys: the port's value for a
    /// field that takes several values is a list, so it refuses a map, but only once its values
    /// have passed the test PHP gives them, so that one PHP refuses is refused as PHP refuses it.
    pub(crate) fn select_values(&mut self, value: FormInputValue) -> Result<()> {
        if !self.multiple {
            return Err(Error::InvalidFieldOperation(format!(
                "The value for \"{}\" cannot be an array.",
                self.name
            )));
        }
        let (items, keyed) = match value {
            FormInputValue::List(items) => (items, false),
            FormInputValue::Map(entries) => (entries.into_values().collect(), true),
            _ => {
                return Err(Error::InvalidFieldOperation(format!(
                    "The value for \"{}\" is a map: a field that takes several values takes a list.",
                    self.name
                )));
            }
        };
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            let value = match item {
                FormInputValue::String(string) => string,
                FormInputValue::Bool(boolean) => {
                    if boolean {
                        "1".to_owned()
                    } else {
                        String::new()
                    }
                }
                FormInputValue::List(_) | FormInputValue::Map(_) => {
                    return Err(self.value_not_an_option("an array"));
                }
            };
            if !self.contains_option(&value) {
                return Err(self.value_not_an_option(&value));
            }
            values.push(value);
        }
        if keyed {
            return Err(Error::InvalidFieldOperation(format!(
                "The value for \"{}\" is a map: a field that takes several values takes a list.",
                self.name
            )));
        }
        self.select(ChoiceInput::Multiple(values))
    }

    /// The `InvalidArgumentException` of a value that is not one of the options.
    fn value_not_an_option(&self, value: &str) -> Error {
        Error::InvalidFieldOperation(format!(
            "Input \"{}\" cannot take \"{value}\" as a value (possible values: \"{}\").",
            self.name,
            self.available_option_values().join("\", \"")
        ))
    }

    /// Selects option(s) on a `<select>` element by visible normalized text content.
    ///
    /// Mirrors `ChoiceFormField::selectByText()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if the field is not a `<select>` or no option
    /// matches the given text.
    pub fn select_by_text(&mut self, text: impl Into<ChoiceInput>) -> Result<()> {
        if self.choice_type != ChoiceType::Select {
            return Err(Error::Logic(format!(
                "You cannot call selectByText() on \"{}\" as it is not a select ({}).",
                self.name,
                self.choice_type.as_str()
            )));
        }

        let (texts, is_array) = match text.into() {
            ChoiceInput::String(s) => (vec![s], false),
            ChoiceInput::Multiple(v) => (v, true),
            ChoiceInput::Bool(b) => (vec![if b { "1".to_owned() } else { String::new() }], false),
        };

        let mut indices = Vec::with_capacity(texts.len());
        let mut values = Vec::with_capacity(texts.len());
        for needle in &texts {
            let norm = normalize_whitespace(needle);
            let idx = self.options.iter().position(|o| o.text == norm).ok_or_else(|| {
                let possible: Vec<&str> = self.options.iter().map(|o| o.text.as_str()).collect();
                Error::InvalidFieldOperation(format!(
                    "Input \"{}\" has no option with text \"{needle}\" (possible texts: \"{}\").",
                    self.name,
                    possible.join("\", \"")
                ))
            })?;
            indices.push(idx);
            values.push(self.options[idx].value.clone());
        }

        if is_array {
            self.select(ChoiceInput::Multiple(values))?;
        } else if let Some(first) = values.into_iter().next() {
            self.select(ChoiceInput::String(first))?;
        }

        if self.multiple {
            self.selected_options = indices.into_iter().map(Some).collect();
        } else {
            self.selected_option = indices.last().copied();
        }

        Ok(())
    }

    /// Adds another radio button or `<option>` element to this choice field.
    ///
    /// Mirrors `ChoiceFormField::addChoice()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if this field cannot accept additional choices or
    /// the node tag does not match.
    pub fn add_choice(&mut self, node: NodeId) -> Result<()> {
        if !self.multiple && !matches!(self.choice_type, ChoiceType::Radio | ChoiceType::Select) {
            return Err(Error::Logic(format!(
                "Unable to add a choice for \"{}\" as it is neither multiple, a radio button nor a select field (type is \"{}\").",
                self.name,
                self.choice_type.as_str()
            )));
        }

        let expected = if self.choice_type == ChoiceType::Select {
            "option"
        } else {
            "input"
        };
        let actual = self.doc.node_name(node);
        if actual != expected {
            return Err(Error::Logic(format!(
                "Unable to add a choice for \"{}\": expected an \"{expected}\" tag, got \"{actual}\".",
                self.name
            )));
        }

        let opt = build_option_value(&self.doc, node, self.choice_type == ChoiceType::Select);
        let idx = self.options.len();
        let selected_attr = if self.choice_type == ChoiceType::Select {
            "selected"
        } else {
            "checked"
        };
        let is_checked = self.doc.element(node).is_some_and(|e| e.has_attr(selected_attr));
        let val = opt.value.clone();
        self.options.push(opt);

        if is_checked {
            if self.multiple {
                self.multi_value.push(val);
                self.selected_options.push(Some(idx));
            } else {
                self.single_value = Some(val);
                if self.choice_type == ChoiceType::Radio {
                    self.checked_radio = Some(idx);
                } else {
                    self.selected_option = Some(idx);
                }
            }
        }
        Ok(())
    }

    /// Whether the option values match `value` as PHP's `==` compares them.
    fn contains_option(&self, val: &str) -> bool {
        self.validation_disabled || self.options.iter().any(|option| php_loose_eq(&option.value, val))
    }

    fn check_radio(&mut self, value: &str) {
        self.checked_radio = None;
        for (i, opt) in self.options.iter().enumerate() {
            if php_loose_eq(&opt.value, value) {
                if self.checked_radio.is_none() {
                    self.checked_radio = Some(i);
                }
                if !opt.disabled {
                    self.checked_radio = Some(i);
                    return;
                }
            }
        }
    }
}

/// Whether two option values are equal as PHP's `==` compares them, which `ChoiceFormField`
/// relies on: `"1"` equals `"1.0"` and `"01"`.
fn php_loose_eq(first: &str, second: &str) -> bool {
    smart_strcmp(first, second) == std::cmp::Ordering::Equal
}

/// `<input type="file">` form field.
///
/// Mirrors `Symfony\Component\DomCrawler\Field\FileFormField`.
#[derive(Debug, Clone)]
pub struct FileFormField {
    doc: Arc<Document>,
    node: NodeId,
    name: String,
    value: FieldValue,
}

impl FileFormField {
    /// Creates a `FileFormField` from an `<input type="file">` element.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Logic`] if the node is not `<input type="file">`.
    pub fn new(doc: Arc<Document>, node: NodeId) -> Result<Self> {
        let el = doc.element(node).ok_or_else(|| not_an_element(&doc, node))?;
        if el.name != "input" {
            return Err(Error::Logic(format!(
                "A FileFormField can only be created from an input tag ({} given).",
                el.name
            )));
        }
        let t = el.get_attr("type").unwrap_or("").to_ascii_lowercase();
        if t != "file" {
            return Err(Error::Logic(format!(
                "A FileFormField can only be created from an input tag with a type of file (given type is \"{}\").",
                el.get_attr("type").unwrap_or("")
            )));
        }
        let name = el.get_attr("name").unwrap_or("").to_owned();
        let mut field = Self {
            doc,
            node,
            name,
            value: FieldValue::None,
        };
        field.upload(None);
        Ok(field)
    }

    /// Returns the current file value (`FieldValue::File` or `FieldValue::String` after
    /// [`set_file_path`](Self::set_file_path)).
    #[must_use]
    pub fn value(&self) -> FieldValue {
        self.value.clone()
    }

    /// Sets a PHP upload error code on this file field (`UPLOAD_ERR_INI_SIZE`, etc.).
    ///
    /// Mirrors `FileFormField::setErrorCode()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidFieldOperation`] if `code` is not a valid PHP upload error code.
    pub fn set_error_code(&mut self, code: i32) -> Result<()> {
        if !matches!(
            code,
            upload_error::INI_SIZE
                | upload_error::FORM_SIZE
                | upload_error::PARTIAL
                | upload_error::NO_FILE
                | upload_error::NO_TMP_DIR
                | upload_error::CANT_WRITE
                | upload_error::EXTENSION
        ) {
            return Err(Error::InvalidFieldOperation(format!(
                "The error code \"{code}\" is not valid."
            )));
        }
        self.value = FieldValue::File(UploadedFile {
            name: String::new(),
            mime_type: String::new(),
            tmp_name: String::new(),
            error: code,
            size: 0,
            _guard: None,
        });
        Ok(())
    }

    /// Simulates uploading a local file by copying it to a managed temporary path.
    ///
    /// Mirrors `FileFormField::upload()` / `setValue()`. When `path` is `None` or unreadable, the
    /// field is populated with `UPLOAD_ERR_NO_FILE`.
    pub fn upload(&mut self, path: Option<&str>) {
        if let Some(p_str) = path {
            let src = Path::new(p_str);
            if let Ok(meta) = std::fs::metadata(src)
                && meta.is_file()
            {
                let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("").to_owned();
                let ext = src.extension().and_then(|s| s.to_str());
                let seq = TEMP_UPLOAD_COUNTER.fetch_add(1, Ordering::Relaxed);
                let pid = std::process::id();
                let tmp_name_file = match ext {
                    Some(e) => format!("dom-crawler-{pid}-{seq}.{e}"),
                    None => format!("dom-crawler-{pid}-{seq}"),
                };
                let dst = std::env::temp_dir().join(tmp_name_file);
                if std::fs::copy(src, &dst).is_ok() {
                    let tmp_str = dst.to_string_lossy().into_owned();
                    self.value = FieldValue::File(UploadedFile {
                        name,
                        mime_type: String::new(),
                        tmp_name: tmp_str,
                        error: upload_error::OK,
                        size: meta.len(),
                        _guard: Some(Arc::new(TempFileGuard(dst))),
                    });
                    return;
                }
            }
        }

        self.value = FieldValue::File(UploadedFile {
            name: String::new(),
            mime_type: String::new(),
            tmp_name: String::new(),
            error: upload_error::NO_FILE,
            size: 0,
            _guard: None,
        });
    }

    /// Sets the raw file path string directly for simulating an HTTP request.
    ///
    /// Mirrors `FileFormField::setFilePath()`.
    pub fn set_file_path(&mut self, path: impl Into<String>) {
        self.value = FieldValue::String(path.into());
    }
}

/// Checks if a node is disabled via its own `disabled` attribute or an ancestor disabled
/// `<fieldset>` (excluding descendants of that fieldset's first `<legend>`).
pub(crate) fn is_node_disabled(doc: &Document, node: NodeId) -> bool {
    if doc.element(node).is_some_and(|e| e.has_attr("disabled")) {
        return true;
    }
    is_in_disabled_fieldset(doc, node)
}

fn is_in_disabled_fieldset(doc: &Document, mut child: NodeId) -> bool {
    while let Some(parent) = doc.parent(child) {
        if let Some(el) = doc.element(parent)
            && el.name == "fieldset"
            && el.has_attr("disabled")
        {
            // The document keeps which `legend` comes first: it is not read for every field.
            if doc.first_legend(parent) != Some(child) {
                return true;
            }
        }
        child = parent;
    }
    false
}

fn find_label(doc: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(id_val) = doc.element(node).and_then(|e| e.get_attr("id")) {
        // First `label[@for=id]` in document order
        let mut stack = vec![doc.root()];
        while let Some(curr) = stack.pop() {
            if let Some(n) = doc.node(curr) {
                if let NodeKind::Element(el) = &n.kind
                    && el.name == "label"
                    && el.get_attr("for") == Some(id_val)
                {
                    return Some(curr);
                }
                for &c in n.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
    }

    // Nearest ancestor `<label>`
    let mut cur = doc.parent(node);
    while let Some(id) = cur {
        if doc.element(id).is_some_and(|e| e.name == "label") {
            return Some(id);
        }
        cur = doc.parent(id);
    }
    None
}

fn collect_descendant_options(doc: &Document, select_node: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(n) = doc.node(select_node) {
        for &c in n.children.iter().rev() {
            stack.push(c);
        }
    }
    while let Some(curr) = stack.pop() {
        if let Some(n) = doc.node(curr) {
            if let NodeKind::Element(el) = &n.kind
                && el.name == "option"
            {
                out.push(curr);
            }
            for &c in n.children.iter().rev() {
                stack.push(c);
            }
        }
    }
    out
}

fn build_option_value(doc: &Document, node: NodeId, is_select_context: bool) -> ChoiceOption {
    let default_default = if is_select_context { "" } else { "on" };
    let el = doc.element(node);
    let is_option = el.is_some_and(|e| e.name == "option");
    let raw_text = if is_option {
        option_text_excluding_scripts(doc, node)
    } else {
        doc.text_content(node)
    };
    let text = normalize_whitespace(&raw_text);
    let default_val = if !text.is_empty() {
        text.as_str()
    } else {
        default_default
    };
    let value = el
        .and_then(|e| e.get_attr("value"))
        .unwrap_or(default_val)
        .to_owned();

    let own_disabled = el.is_some_and(|e| e.has_attr("disabled"));
    let optgroup_disabled = is_option
        && doc
            .parent(node)
            .and_then(|p| doc.element(p))
            .is_some_and(|pe| pe.name == "optgroup" && pe.has_attr("disabled"));
    let input_fieldset_disabled = el.is_some_and(|e| e.name == "input") && is_in_disabled_fieldset(doc, node);

    ChoiceOption {
        value,
        text,
        disabled: own_disabled || optgroup_disabled || input_fieldset_disabled,
    }
}

fn option_text_excluding_scripts(doc: &Document, option_node: NodeId) -> String {
    let mut out = String::new();
    let mut stack: Vec<(NodeId, bool)> = Vec::new();
    if let Some(n) = doc.node(option_node) {
        for &c in n.children.iter().rev() {
            stack.push((c, false));
        }
    }
    while let Some((curr, in_script)) = stack.pop() {
        if let Some(n) = doc.node(curr) {
            match &n.kind {
                NodeKind::Text(t) | NodeKind::CData(t) if !in_script => out.push_str(t),
                NodeKind::Element(el) => {
                    let next_in_script = in_script
                        || (el.local_name == "script"
                            && matches!(
                                el.namespace_uri.as_deref(),
                                None | Some("")
                                    | Some("http://www.w3.org/1999/xhtml")
                                    | Some("http://www.w3.org/2000/svg")
                            ));
                    for &c in n.children.iter().rev() {
                        stack.push((c, next_in_script));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn parse_html_leading_uint(s: &str) -> Option<u32> {
    let trimmed = s.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let trimmed = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::is_node_disabled;
    use crate::dom::arena::{Attr, Document, ElementData, NodeId, NodeKind};
    use crate::limits::Limits;

    /// Whether each of the fields is disabled.
    fn disabled(doc: &Document, fields: [NodeId; 3]) -> [bool; 3] {
        fields.map(|node| is_node_disabled(doc, node))
    }

    fn element(name: &str, attrs: &[(&str, &str)]) -> NodeKind {
        NodeKind::Element(ElementData {
            name: name.to_owned(),
            local_name: name.to_owned(),
            prefix: None,
            namespace_uri: None,
            attrs: attrs
                .iter()
                .map(|(name, value)| Attr {
                    name: (*name).to_owned(),
                    local_name: (*name).to_owned(),
                    prefix: None,
                    namespace_uri: None,
                    value: (*value).to_owned(),
                })
                .collect(),
            ns_decls: Vec::new(),
        })
    }

    /// The `disabled` of a fieldset ends at its first `legend`. Which legend is the first is kept
    /// with the tree as it changes: an element without a document is not one of these.
    #[test]
    fn a_disabled_fieldset_ends_at_its_first_legend() {
        let mut doc = Document::new(true, Limits::default());
        let fieldset = doc.alloc(element("fieldset", &[("disabled", "")]));
        let first = doc.alloc(element("legend", &[]));
        let second = doc.alloc(element("legend", &[]));
        let after = doc.alloc(element("input", &[("name", "after")]));
        let in_first = doc.alloc(element("input", &[("name", "first")]));
        let in_second = doc.alloc(element("input", &[("name", "second")]));
        doc.append_child(fieldset, first);
        doc.append_child(fieldset, second);
        doc.append_child(fieldset, after);
        doc.append_child(first, in_first);
        doc.append_child(second, in_second);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [false, true, true]);

        // Without the first legend the next one is the first, and what it held is in no fieldset.
        doc.detach(first);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [false, false, true]);

        // Appended again it is the last legend, which does not end the fieldset's `disabled`.
        doc.append_child(fieldset, first);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [true, false, true]);

        doc.detach(second);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [false, false, true]);

        // A legend inserted before the first one takes its place.
        let new = doc.alloc(element("legend", &[]));
        doc.insert_before(first, new);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [true, false, true]);

        doc.detach(new);
        assert_eq!(disabled(&doc, [in_first, in_second, after]), [false, false, true]);
    }
}
