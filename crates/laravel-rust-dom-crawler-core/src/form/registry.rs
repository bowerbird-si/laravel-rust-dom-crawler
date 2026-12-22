//! Bracket-aware form field registry matching `Symfony\Component\DomCrawler\FormFieldRegistry`
//! (v8.2.1, MIT).

use indexmap::IndexMap;

use crate::error::{Error, Result};
use crate::form::field::{ChoiceInput, FormField};
use crate::form::php_array::PhpKey;

/// An entry in a [`crate::Form`]'s field registry: either a leaf [`FormField`] or a nested group
/// of fields.
#[derive(Debug, Clone)]
pub enum FormFieldEntry {
    /// Single leaf form field.
    Field(FormField),
    /// Nested compound field group (e.g. `user[meta][...]`).
    Group(IndexMap<String, FormFieldEntry>),
}

/// Nested input value passed to [`Form::set_values`](crate::Form::set_values) or
/// [`Form::set_field`](crate::Form::set_field).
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
    /// Where `$target[]` appends in each group, by path: one more than the largest integer key
    /// the group ever had, also after a removal.
    next_indexes: IndexMap<Vec<String>, i64>,
    max_depth: usize,
}

impl FormFieldRegistry {
    pub fn new(max_depth: usize) -> Self {
        Self {
            fields: IndexMap::new(),
            next_indexes: IndexMap::new(),
            max_depth,
        }
    }

    /// Mirrors `FormFieldRegistry::add()`.
    pub fn add(&mut self, field: FormField) -> Result<()> {
        let segments = split_segments(field.name(), self.max_depth)?;
        insert(&mut self.fields, &[], &segments, field, &mut self.next_indexes);
        Ok(())
    }

    /// Mirrors `FormFieldRegistry::remove()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldAsArray`] where PHP stops with a fatal `Error`, and
    /// [`Error::LimitExceeded`] for a name deeper than the limit.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        let segments = split_segments(name, self.max_depth)?;
        remove_segments(&mut self.fields, &segments)
    }

    pub fn has(&self, name: &str) -> bool {
        self.get_entry(name).is_ok()
    }

    /// Mirrors `FormFieldRegistry::get()`.
    pub fn get_entry(&self, name: &str) -> Result<&FormFieldEntry> {
        let segments = split_segments(name, self.max_depth)?;
        get_segments(&self.fields, &segments)
    }

    pub fn get_entry_mut(&mut self, name: &str) -> Result<&mut FormFieldEntry> {
        let segments = split_segments(name, self.max_depth)?;
        get_mut_segments(&mut self.fields, &segments)
    }

    /// Mirrors `FormFieldRegistry::set()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FieldNotFound`] for an unreachable field, and
    /// [`Error::InvalidFieldOperation`] for a value the field cannot take.
    pub fn set(&mut self, name: &str, value: FormInputValue) -> Result<()> {
        let is_array = matches!(value, FormInputValue::List(_) | FormInputValue::Map(_));

        // A choice takes an array itself. Any other field has the leaves of an array set by
        // their paths, which fails where the field is not a group.
        let choice = match (self.get_entry(name)?, is_array) {
            (FormFieldEntry::Field(FormField::Choice(choice)), true) => Some(choice.is_multiple()),
            _ => None,
        };
        if choice.is_some() {
            let FormFieldEntry::Field(FormField::Choice(choice)) = self.get_entry_mut(name)? else {
                unreachable!("the entry was a choice");
            };
            return choice.select_values(value);
        }

        // An array has its leaves set by their paths, whatever the entry is: under a group they
        // are fields, and under any other field the first path is unreachable. A group takes no
        // other value. As in PHP's `walk()`, the leaves are all listed first, so it is the first
        // of them that is unreachable which fails: `[a][b]` given `[k => [v]]` fails on
        // `[a][b][k][0]`, a name that is one segment, not on the `[a][b][k]` in between.
        match value {
            FormInputValue::List(_) | FormInputValue::Map(_) => {
                let mut leaves = Vec::new();
                walk_input(name, value, &mut leaves);
                for (path, leaf) in leaves {
                    self.set(&path, leaf)?;
                }
                Ok(())
            }
            string_or_bool => {
                let FormFieldEntry::Field(field) = self.get_entry_mut(name)? else {
                    return Err(Error::InvalidFieldOperation(format!(
                        "Cannot set value on a compound field \"{name}\"."
                    )));
                };
                match (&string_or_bool, &mut *field) {
                    (FormInputValue::Bool(boolean), FormField::Choice(choice)) => {
                        choice.select(ChoiceInput::Bool(*boolean))
                    }
                    _ => field.set_string_value(match &string_or_bool {
                        FormInputValue::String(string) => Some(string.as_str()),
                        // PHP changes `true` to "1" and `false` to "" for a `?string` argument.
                        FormInputValue::Bool(boolean) => Some(if *boolean { "1" } else { "" }),
                        FormInputValue::List(_) | FormInputValue::Map(_) => {
                            unreachable!("an array was handled above")
                        }
                    }),
                }
            }
        }
    }

    /// Walks all leaf fields, producing `(fully_qualified_name, &FormField)` in insertion order,
    /// as `FormFieldRegistry::all()` fills its array: a field listed under the name of an earlier
    /// one replaces it in its place. Only a name under the falsy top-level key `0` can bring that
    /// about: `0[a]` is listed as `a`, where it replaces the field `a` that came before it.
    pub fn all(&self) -> Vec<(String, &FormField)> {
        let mut listed = Vec::new();
        walk_entries(&self.fields, "", &mut listed);
        let mut places: IndexMap<String, usize> = IndexMap::with_capacity(listed.len());
        let mut out: Vec<(String, &FormField)> = Vec::with_capacity(listed.len());
        for (name, field) in listed {
            if let Some(&place) = places.get(&name) {
                out[place].1 = field;
            } else {
                places.insert(name.clone(), out.len());
                out.push((name, field));
            }
        }
        out
    }

    /// Calls `f` on every leaf field mutably.
    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut FormField)) {
        walk_entries_mut(&mut self.fields, &mut f);
    }
}

/// `FormFieldRegistry::walk()` of an array set on `base`: each leaf with its path, in the order
/// the array has it.
fn walk_input(base: &str, value: FormInputValue, out: &mut Vec<(String, FormInputValue)>) {
    match value {
        FormInputValue::List(items) => {
            for (index, item) in items.into_iter().enumerate() {
                walk_input(&child_path(base, &index.to_string()), item, out);
            }
        }
        FormInputValue::Map(entries) => {
            for (key, item) in entries {
                walk_input(&child_path(base, &key), item, out);
            }
        }
        leaf => out.push((base.to_owned(), leaf)),
    }
}

/// The path `walk()` lists an entry of the array set on `base`: `[key]` joins a base, except
/// that PHP takes `""` and `"0"` for no base and lists the entry under its own key.
fn child_path(base: &str, key: &str) -> String {
    if matches!(base, "" | "0") {
        key.to_owned()
    } else {
        format!("{base}[{key}]")
    }
}

/// Mirrors `FormFieldRegistry::add()` from the group at `group`: an empty segment appends, and
/// the path of each group tells where that appends.
fn insert(
    map: &mut IndexMap<String, FormFieldEntry>,
    group: &[String],
    segments: &[String],
    field: FormField,
    next_indexes: &mut IndexMap<Vec<String>, i64>,
) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };

    let next = next_indexes.get(group).copied().unwrap_or(0);
    let key = if first.is_empty() {
        next_indexes.insert(group.to_vec(), next + 1);
        next.to_string()
    } else {
        if let PhpKey::Int(int) = PhpKey::new(first) {
            next_indexes.insert(group.to_vec(), next.max(int.saturating_add(1)));
        }
        first.clone()
    };

    if rest.is_empty() {
        map.insert(key, FormFieldEntry::Field(field));
        return;
    }

    let mut path = group.to_vec();
    path.push(key.clone());
    if !matches!(map.get(&key), Some(FormFieldEntry::Group(_))) {
        // A new array, which starts counting at 0 whatever the group held before.
        map.insert(key.clone(), FormFieldEntry::Group(IndexMap::new()));
        next_indexes.insert(path.clone(), 0);
    }
    let Some(FormFieldEntry::Group(children)) = map.get_mut(&key) else {
        unreachable!("the group was just made")
    };
    insert(children, &path, rest, field, next_indexes);
}

/// Mirrors `FormFieldRegistry::remove()`: a path that stops early, at what is not a group,
/// removes nothing, except that PHP stops with an error when a field is the parent of the last
/// segment.
fn remove_segments(map: &mut IndexMap<String, FormFieldEntry>, segments: &[String]) -> Result<()> {
    let Some((first, rest)) = segments.split_first() else {
        return Ok(());
    };
    if rest.is_empty() {
        map.shift_remove(first);
        return Ok(());
    }
    match map.get_mut(first) {
        Some(FormFieldEntry::Group(child_map)) => remove_segments(child_map, rest),
        // `unset($target[array_shift($segments)])` on the field.
        Some(FormFieldEntry::Field(field)) if rest.len() == 1 => {
            let class = match field {
                FormField::Input(_) => "InputFormField",
                FormField::Textarea(_) => "TextareaFormField",
                FormField::Choice(_) => "ChoiceFormField",
                FormField::File(_) => "FileFormField",
            };
            Err(Error::FieldAsArray(format!(
                "Cannot use object of type Symfony\\Component\\DomCrawler\\Field\\{class} as array"
            )))
        }
        _ => Ok(()),
    }
}

fn get_segments<'a>(
    map: &'a IndexMap<String, FormFieldEntry>,
    segments: &[String],
) -> Result<&'a FormFieldEntry> {
    let Some((first, rest)) = segments.split_first() else {
        return Err(Error::FieldNotFound(String::new()));
    };
    let entry = map
        .get(first)
        .ok_or_else(|| Error::FieldNotFound(first.clone()))?;
    match rest.first() {
        None => Ok(entry),
        Some(_) => match entry {
            FormFieldEntry::Group(child_map) => get_segments(child_map, rest),
            FormFieldEntry::Field(_) => Err(Error::FieldNotFound(rest[0].clone())),
        },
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
    for (key, value) in map {
        // `$path = $base ? sprintf('%s[%s]', $base, $k) : $k`: the top-level key `0` is a
        // falsy base, so what lies under it is listed by its own key.
        let path = if matches!(base, "" | "0") {
            key.clone()
        } else {
            format!("{base}[{key}]")
        };
        match value {
            FormFieldEntry::Field(field) => out.push((path, field)),
            FormFieldEntry::Group(children) => walk_entries(children, &path, out),
        }
    }
}

fn walk_entries_mut(map: &mut IndexMap<String, FormFieldEntry>, f: &mut impl FnMut(&mut FormField)) {
    for value in map.values_mut() {
        match value {
            FormFieldEntry::Field(field) => f(field),
            FormFieldEntry::Group(children) => walk_entries_mut(children, f),
        }
    }
}

/// Splits a field name into bracket segments matching `FormFieldRegistry::getSegments()`.
///
/// For example: `"base[foo][3][]"` -> `["base", "foo", "3", ""]`. A name that starts with a
/// bracket is one segment. PHP's pattern stops at a newline: what follows one in the name is
/// dropped, and the rest of the bracket part, or all of it without a closing bracket, is the
/// last segment.
pub(crate) fn split_segments(name: &str, max_depth: usize) -> Result<Vec<String>> {
    let Some(first_bracket) = name.find('[') else {
        return Ok(vec![name.to_owned()]);
    };
    if first_bracket == 0 {
        return Ok(vec![name.to_owned()]);
    }

    let stop = name[first_bracket..]
        .find('\n')
        .map_or(name.len(), |at| first_bracket + at);
    let mut segments = vec![name[..first_bracket].to_owned()];
    let mut extra = &name[first_bracket..stop];
    while !extra.is_empty() {
        if segments.len() >= max_depth {
            return Err(Error::LimitExceeded {
                limit: "max_form_field_depth",
                max: max_depth,
            });
        }
        // `^\[(?P<segment>.*?)\]`: the text up to the first closing bracket.
        let segment = extra.strip_prefix('[').and_then(|after| {
            after
                .find(']')
                .map(|close| (&after[..close], &after[close + 1..]))
        });
        match segment {
            Some((segment, following)) => {
                segments.push(segment.to_owned());
                extra = following;
            }
            None => {
                segments.push(extra.to_owned());
                break;
            }
        }
    }

    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::split_segments;

    /// What PHP 8.5's `getSegments()` returned for each name.
    #[test]
    fn split_segments_as_php() {
        let cases = [
            ("base[foo][3][]", vec!["base", "foo", "3", ""]),
            ("a", vec!["a"]),
            ("", vec![""]),
            ("[foo]", vec!["[foo]"]),
            ("a[[b]]", vec!["a", "[b", "]"]),
            ("a[b][]c", vec!["a", "b", "", "c"]),
            ("a[b", vec!["a", "[b"]),
            ("a\n[b]", vec!["a\n", "b"]),
            ("a[b\nc]", vec!["a", "[b"]),
            ("a[b\nc].x", vec!["a", "[b"]),
            ("a[b\nc]d", vec!["a", "[b"]),
            ("a[\n]", vec!["a", "["]),
            ("a[b]\n", vec!["a", "b"]),
            ("a[b]\n\n", vec!["a", "b"]),
            ("a[b\n", vec!["a", "[b"]),
            ("a[\n", vec!["a", "["]),
            ("a[b][\n]", vec!["a", "b", "["]),
            ("a[]\n", vec!["a", ""]),
            ("a\n", vec!["a\n"]),
            ("a[b]c\nd", vec!["a", "b", "c"]),
            ("a[b]\r\n", vec!["a", "b", "\r"]),
            ("a[b]x\n", vec!["a", "b", "x"]),
            ("a[]b[]", vec!["a", "", "b[]"]),
            ("a[b]]c", vec!["a", "b", "]c"]),
            ("a\n\n[b]", vec!["a\n\n", "b"]),
            ("a]]", vec!["a]]"]),
            ("a]", vec!["a]"]),
            (" a[b]", vec![" a", "b"]),
            ("a[ b ][c]", vec!["a", " b ", "c"]),
        ];
        for (name, expected) in cases {
            let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
            assert_eq!(split_segments(name, 64).unwrap(), expected, "{name:?}");
        }
    }

    #[test]
    fn split_segments_depth_limit() {
        assert_eq!(
            split_segments("a[b][c][d]", 3),
            Err(crate::error::Error::LimitExceeded {
                limit: "max_form_field_depth",
                max: 3
            })
        );
    }
}
