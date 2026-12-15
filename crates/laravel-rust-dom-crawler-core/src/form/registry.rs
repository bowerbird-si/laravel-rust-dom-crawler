//! Bracket-aware form field registry matching `Symfony\Component\DomCrawler\FormFieldRegistry`
//! (v8.2.1, MIT).

use indexmap::IndexMap;

use crate::error::{Error, Result};
use crate::form::field::{ChoiceInput, FormField};

/// An entry in a [`crate::Form`]'s field registry: either a leaf [`FormField`] or a nested group
/// of fields.
#[derive(Debug, Clone)]
pub enum FormFieldEntry {
    /// Single leaf form field.
    Field(FormField),
    /// Nested compound field group (e.g. `user[meta][...]`).
    Group(IndexMap<String, FormFieldEntry>),
}

/// Nested input value passed to `Form::set_values` or `Form::set_field`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FormInputValue {
    /// Single string value.
    String(String),
    /// Boolean value (for checkboxes).
    Bool(bool),
    /// List of values (for `<select multiple>` or positional `foo[]` inputs).
    List(Vec<FormInputValue>),
    /// Nested map of values (for compound `user[name]` fields).
    Map(IndexMap<String, FormInputValue>),
}

impl From<&str> for FormInputValue {
    fn from(s: &str) -> Self {
        Self::String(s.to_owned())
    }
}

impl From<String> for FormInputValue {
    fn from(s: String) -> Self {
        Self::String(s)
    }
}

impl From<bool> for FormInputValue {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<Vec<String>> for FormInputValue {
    fn from(v: Vec<String>) -> Self {
        Self::List(v.into_iter().map(FormInputValue::String).collect())
    }
}

impl From<Vec<&str>> for FormInputValue {
    fn from(v: Vec<&str>) -> Self {
        Self::List(
            v.into_iter()
                .map(|s| FormInputValue::String(s.to_owned()))
                .collect(),
        )
    }
}

/// Registry storing form fields indexed by browser bracket notation (`foo[bar][0]`).
#[derive(Debug, Clone)]
pub(crate) struct FormFieldRegistry {
    fields: IndexMap<String, FormFieldEntry>,
    max_depth: usize,
}

impl FormFieldRegistry {
    pub fn new(max_depth: usize) -> Self {
        Self {
            fields: IndexMap::new(),
            max_depth,
        }
    }

    pub fn add(&mut self, field: FormField) -> Result<()> {
        let segments = split_segments(field.name(), self.max_depth)?;
        insert_segments(&mut self.fields, &segments, field);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        let Ok(segments) = split_segments(name, self.max_depth) else {
            return;
        };
        remove_segments(&mut self.fields, &segments);
    }

    pub fn has(&self, name: &str) -> bool {
        self.get_entry(name).is_ok()
    }

    pub fn get_entry(&self, name: &str) -> Result<&FormFieldEntry> {
        let segments = split_segments(name, self.max_depth)?;
        let mut current: Option<&FormFieldEntry> = None;
        let mut map = &self.fields;

        for (i, seg) in segments.iter().enumerate() {
            let entry = map.get(seg).ok_or_else(|| Error::FieldNotFound(seg.clone()))?;
            if i + 1 == segments.len() {
                current = Some(entry);
            } else {
                match entry {
                    FormFieldEntry::Group(next_map) => map = next_map,
                    FormFieldEntry::Field(_) => {
                        let next_seg = segments.get(i + 1).cloned().unwrap_or_default();
                        return Err(Error::FieldNotFound(next_seg));
                    }
                }
            }
        }

        current.ok_or_else(|| Error::FieldNotFound(name.to_owned()))
    }

    pub fn get_entry_mut(&mut self, name: &str) -> Result<&mut FormFieldEntry> {
        let segments = split_segments(name, self.max_depth)?;
        get_mut_segments(&mut self.fields, &segments)
    }

    pub fn set(&mut self, name: &str, value: FormInputValue) -> Result<()> {
        let is_choice = matches!(self.get_entry(name)?, FormFieldEntry::Field(FormField::Choice(_)));
        let is_leaf = matches!(self.get_entry(name)?, FormFieldEntry::Field(_));

        match value {
            FormInputValue::String(s) if is_leaf => {
                if let FormFieldEntry::Field(field) = self.get_entry_mut(name)? {
                    field.set_string_value(Some(&s))?;
                }
                Ok(())
            }
            FormInputValue::Bool(b) if is_leaf => {
                if let FormFieldEntry::Field(field) = self.get_entry_mut(name)? {
                    match field {
                        FormField::Choice(c) => c.select(ChoiceInput::Bool(b))?,
                        other => {
                            let s = if b { "1" } else { "" };
                            other.set_string_value(Some(s))?;
                        }
                    }
                }
                Ok(())
            }
            FormInputValue::List(items) if is_choice => {
                let strings = items
                    .into_iter()
                    .map(|v| match v {
                        FormInputValue::String(s) => Ok(s),
                        FormInputValue::Bool(b) => Ok(if b { "1".to_owned() } else { String::new() }),
                        _ => Err(Error::InvalidFieldOperation(format!(
                            "Invalid nested value for choice field \"{name}\"."
                        ))),
                    })
                    .collect::<Result<Vec<_>>>()?;
                if let FormFieldEntry::Field(FormField::Choice(c)) = self.get_entry_mut(name)? {
                    c.select(ChoiceInput::Multiple(strings))?;
                }
                Ok(())
            }
            FormInputValue::List(items) => {
                for (i, item) in items.into_iter().enumerate() {
                    let child_name = format!("{name}[{i}]");
                    self.set(&child_name, item)?;
                }
                Ok(())
            }
            FormInputValue::Map(entries) => {
                for (k, v) in entries {
                    let child_name = format!("{name}[{k}]");
                    self.set(&child_name, v)?;
                }
                Ok(())
            }
            _ => Err(Error::InvalidFieldOperation(format!(
                "Cannot set value on a compound field \"{name}\"."
            ))),
        }
    }

    /// Walks all leaf fields in insertion order, producing `(fully_qualified_name, &FormField)`.
    pub fn all(&self) -> Vec<(String, &FormField)> {
        let mut out = Vec::new();
        walk_entries(&self.fields, "", &mut out);
        out
    }

    /// Calls `f` on every leaf field mutably.
    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut FormField)) {
        walk_entries_mut(&mut self.fields, &mut f);
    }
}

fn insert_segments(map: &mut IndexMap<String, FormFieldEntry>, segments: &[String], field: FormField) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };

    let key = if first.is_empty() {
        next_numeric_key(map)
    } else {
        first.clone()
    };

    if rest.is_empty() {
        map.insert(key, FormFieldEntry::Field(field));
        return;
    }

    let entry = map
        .entry(key)
        .or_insert_with(|| FormFieldEntry::Group(IndexMap::new()));
    if !matches!(entry, FormFieldEntry::Group(_)) {
        *entry = FormFieldEntry::Group(IndexMap::new());
    }
    if let FormFieldEntry::Group(child_map) = entry {
        insert_segments(child_map, rest, field);
    }
}

fn next_numeric_key(map: &IndexMap<String, FormFieldEntry>) -> String {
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

fn remove_segments(map: &mut IndexMap<String, FormFieldEntry>, segments: &[String]) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.shift_remove(first);
        return;
    }
    if let Some(FormFieldEntry::Group(child_map)) = map.get_mut(first) {
        remove_segments(child_map, rest);
    }
}

fn get_mut_segments<'a>(
    map: &'a mut IndexMap<String, FormFieldEntry>,
    segments: &[String],
) -> Result<&'a mut FormFieldEntry> {
    let Some((first, rest)) = segments.split_first() else {
        return Err(Error::FieldNotFound(String::new()));
    };
    let entry = map
        .get_mut(first)
        .ok_or_else(|| Error::FieldNotFound(first.clone()))?;
    if rest.is_empty() {
        return Ok(entry);
    }
    match entry {
        FormFieldEntry::Group(child_map) => get_mut_segments(child_map, rest),
        FormFieldEntry::Field(_) => Err(Error::FieldNotFound(rest.first().cloned().unwrap_or_default())),
    }
}

fn walk_entries<'a>(
    map: &'a IndexMap<String, FormFieldEntry>,
    base: &str,
    out: &mut Vec<(String, &'a FormField)>,
) {
    for (k, v) in map {
        let path = if base.is_empty() {
            k.clone()
        } else {
            format!("{base}[{k}]")
        };
        match v {
            FormFieldEntry::Field(field) => out.push((path, field)),
            FormFieldEntry::Group(children) => walk_entries(children, &path, out),
        }
    }
}

fn walk_entries_mut(map: &mut IndexMap<String, FormFieldEntry>, f: &mut impl FnMut(&mut FormField)) {
    for v in map.values_mut() {
        match v {
            FormFieldEntry::Field(field) => f(field),
            FormFieldEntry::Group(children) => walk_entries_mut(children, f),
        }
    }
}

/// Splits a field name into bracket segments matching `FormFieldRegistry::getSegments()`.
///
/// For example: `"base[foo][3][]"` -> `["base", "foo", "3", ""]`.
pub(crate) fn split_segments(name: &str, max_depth: usize) -> Result<Vec<String>> {
    let Some(first_bracket) = name.find('[') else {
        return Ok(vec![name.to_owned()]);
    };
    if first_bracket == 0 {
        return Ok(vec![name.to_owned()]);
    }

    let mut segments = vec![name[..first_bracket].to_owned()];
    let mut extra = &name[first_bracket..];

    while !extra.is_empty() {
        if segments.len() >= max_depth {
            return Err(Error::LimitExceeded {
                limit: "max_form_field_depth",
                max: max_depth,
            });
        }
        if let Some(after_open) = extra.strip_prefix('[')
            && let Some(close) = after_open.find(']')
        {
            segments.push(after_open[..close].to_owned());
            extra = &after_open[close + 1..];
        } else {
            segments.push(extra.to_owned());
            break;
        }
    }

    Ok(segments)
}
