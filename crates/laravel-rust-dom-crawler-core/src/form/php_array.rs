//! PHP arrays, for the form methods that pass through PHP's array functions.
//!
//! `Form::getUri()` writes the query string of a GET form with
//! `http_build_query(array_merge(parse_str($oldQuery), $values))`, and `getPhpValues()` and
//! `getPhpFiles()` expand each field name with `parse_str(http_build_query([$name => $value]))`.
//! What a name such as `a[b][]`, `1` or `a.b` turns into is decided by those functions, so this
//! module is their model: keys are integers when PHP makes them so, `[]` appends at the next
//! free index, and the functions behave as in PHP 8.5.

use std::fmt;

use indexmap::IndexMap;

/// A key of a PHP array: a string, or the integer PHP makes of every string that is a decimal
/// integer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PhpKey {
    Int(i64),
    Str(String),
}

impl PhpKey {
    /// The key PHP uses for `name` as an array index: `Int` when `name` is a decimal integer
    /// that fits an `int`, written with no leading zero or plus sign.
    pub(crate) fn new(name: &str) -> Self {
        match php_int_key(name) {
            Some(int) => Self::Int(int),
            None => Self::Str(name.to_owned()),
        }
    }

    /// The name of the key, which for an integer is its decimal form.
    pub(crate) fn to_name(&self) -> String {
        match self {
            Self::Int(int) => int.to_string(),
            Self::Str(string) => string.clone(),
        }
    }
}

impl fmt::Display for PhpKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(int) => write!(f, "{int}"),
            Self::Str(string) => f.write_str(string),
        }
    }
}

/// The integer a PHP array key keeps, or `None` when PHP leaves `name` a string.
fn php_int_key(name: &str) -> Option<i64> {
    let digits = name.strip_prefix('-').unwrap_or(name);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // A leading zero makes the key a string: `-0` stays a string too, only `0` is the integer 0.
    if digits.starts_with('0') && name != "0" {
        return None;
    }
    name.parse().ok()
}

fn php_key(name: &[u8]) -> PhpKey {
    PhpKey::new(&String::from_utf8_lossy(name))
}

/// A value of a PHP array, as the form methods hold them: PHP's `null` never reaches them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PhpValue {
    Bool(bool),
    Int(i64),
    Str(String),
    Array(PhpArray),
}

/// A PHP array: an ordered map from [`PhpKey`] to [`PhpValue`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PhpArray {
    entries: IndexMap<PhpKey, PhpValue>,
    /// Where `[]` appends: one more than the largest integer key ever set, even after that key
    /// is removed.
    next_index: i64,
}

impl PhpArray {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get(&self, key: &PhpKey) -> Option<&PhpValue> {
        self.entries.get(key)
    }

    pub(crate) fn get_mut(&mut self, key: &PhpKey) -> Option<&mut PhpValue> {
        self.entries.get_mut(key)
    }

    /// `$array[$key] = $value`.
    pub(crate) fn set(&mut self, key: PhpKey, value: PhpValue) {
        if let PhpKey::Int(int) = key {
            self.next_index = self.next_index.max(int.saturating_add(1));
        }
        self.entries.insert(key, value);
    }

    /// `$array[] = $value`; returns the index it got.
    pub(crate) fn push(&mut self, value: PhpValue) -> i64 {
        let index = self.next_index;
        self.set(PhpKey::Int(index), value);
        index
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&PhpKey, &PhpValue)> {
        self.entries.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (&PhpKey, &mut PhpValue)> {
        self.entries.iter_mut()
    }

    /// The first key, as PHP's `key()` gives it; `None` for an empty array, where PHP gives
    /// `null`.
    pub(crate) fn first_key(&self) -> Option<String> {
        self.entries.first().map(|(key, _)| key.to_name())
    }

    /// The first value, as PHP's `current()` gives it; `None` for an empty array, where PHP
    /// gives `false`.
    pub(crate) fn first(&self) -> Option<&PhpValue> {
        self.entries.first().map(|(_, value)| value)
    }

    /// Whether the keys are 0 to n-1 in order: what PHP's `array_is_list()` says.
    pub(crate) fn is_list(&self) -> bool {
        self.entries
            .keys()
            .enumerate()
            .all(|(position, key)| *key == PhpKey::Int(position as i64))
    }
}

/// PHP's `http_build_query($array, '', '&')` with the default `PHP_QUERY_RFC1738`.
///
/// Empty arrays are left out.
pub(crate) fn http_build_query(array: &PhpArray) -> String {
    let mut out = String::new();
    let mut name = String::new();
    write_query(array, false, &mut name, &mut out);
    out
}

/// Writes the entries of `array`. `name` holds the encoded name of the enclosing array and ends
/// after the entries; a key of the top level is a whole name, and any other joins that name
/// between encoded brackets.
fn write_query(array: &PhpArray, nested: bool, name: &mut String, out: &mut String) {
    let base = name.len();
    for (key, value) in array.iter() {
        name.truncate(base);
        if nested {
            name.push_str("%5B");
        }
        match key {
            PhpKey::Int(int) => name.push_str(&int.to_string()),
            PhpKey::Str(string) => form_url_encode(string, name),
        }
        if nested {
            name.push_str("%5D");
        }
        match value {
            PhpValue::Array(inner) if inner.is_empty() => {}
            PhpValue::Array(inner) => write_query(inner, true, name, out),
            scalar => {
                if !out.is_empty() {
                    out.push('&');
                }
                out.push_str(name);
                out.push('=');
                match scalar {
                    PhpValue::Str(string) => form_url_encode(string, out),
                    PhpValue::Int(int) => out.push_str(&int.to_string()),
                    PhpValue::Bool(boolean) => out.push(if *boolean { '1' } else { '0' }),
                    PhpValue::Array(_) => unreachable!("empty arrays are left out"),
                }
            }
        }
    }
}

/// PHP's `parse_str($query, $result)`: the variables of an `application/x-www-form-urlencoded`
/// string, in the order of the string. As `max_input_vars` has PHP, it reads at most `max_vars`
/// pairs and drops the rest.
pub(crate) fn parse_str(query: &str, max_vars: usize) -> PhpArray {
    let mut result = PhpArray::new();
    let mut read = 0;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if read >= max_vars {
            break;
        }
        read += 1;
        register_variable(&mut result, pair.as_bytes());
    }
    result
}

/// PHP's `php_register_variable_ex()` for one `name=value` of the string, before decoding.
fn register_variable(result: &mut PhpArray, pair: &[u8]) {
    let (name, value) = match pair.iter().position(|&b| b == b'=') {
        Some(position) => (&pair[..position], &pair[position + 1..]),
        None => (pair, &pair[pair.len()..]),
    };
    let value = PhpValue::Str(String::from_utf8_lossy(&form_url_decode(value)).into_owned());

    // The name is a C string from here on, and leading spaces are not part of it.
    let mut name = form_url_decode(name);
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    name.truncate(end);
    let start = name.iter().position(|&b| b != b' ').unwrap_or(name.len());
    name.drain(..start);

    // A space or a dot is an underscore in the variable name, which ends at the first bracket.
    let Some(open) = name.iter().position(|&b| b == b'[') else {
        underscore(&mut name);
        if !name.is_empty() {
            result.set(php_key(&name), value);
        }
        return;
    };
    // A name that starts with a bracket names nothing.
    if open == 0 {
        return;
    }
    underscore(&mut name[..open]);
    let Some(close) = name[open + 1..].iter().position(|&b| b == b']') else {
        // Nothing closes the bracket: it is part of the name too, where it is an underscore.
        underscore(&mut name);
        result.set(php_key(&name), value);
        return;
    };

    // The first index runs from after the first bracket to the next close. Each further one
    // follows a `[` and ends at its `]`; what follows an unclosed `[` is ignored.
    let mut indexes = vec![index_name(&name[open + 1..open + 1 + close])];
    let mut rest = &name[open + 2 + close..];
    while let Some(after_open) = rest.strip_prefix(b"[") {
        match after_open.iter().position(|&b| b == b']') {
            Some(close) => {
                indexes.push(index_name(&after_open[..close]));
                rest = &after_open[close + 1..];
            }
            None => break,
        }
    }
    insert_indexed(result, php_key(&name[..open]), &indexes, value);
}

/// Replaces each space, dot and bracket with an underscore.
fn underscore(name: &mut [u8]) {
    for byte in name {
        if matches!(byte, b' ' | b'.' | b'[') {
            *byte = b'_';
        }
    }
}

/// The index between brackets of the decoded name; `None` for `[]`.
///
/// A single whitespace character between the brackets is an empty index too.
fn index_name(raw: &[u8]) -> Option<Vec<u8>> {
    let blank = raw.len() == 1 && raw[0].is_ascii_whitespace();
    (!raw.is_empty() && !blank).then(|| raw.to_vec())
}

/// `$result[$var]` is an array from here, a scalar there replaced by an empty one. The indexes
/// walk into it through arrays, and the last one gets the value. `[]` takes the next free
/// index.
fn insert_indexed(result: &mut PhpArray, var: PhpKey, indexes: &[Option<Vec<u8>>], value: PhpValue) {
    if !matches!(result.get(&var), Some(PhpValue::Array(_))) {
        result.set(var.clone(), PhpValue::Array(PhpArray::new()));
    }
    let mut current = match result.get_mut(&var) {
        Some(PhpValue::Array(array)) => array,
        _ => unreachable!("set to an array above"),
    };
    let last = indexes.len() - 1;
    for (position, index) in indexes.iter().enumerate() {
        let key = match index {
            // `[]` appends. Is an index left after it, the appended element is an array.
            None if position < last => PhpKey::Int(current.push(PhpValue::Array(PhpArray::new()))),
            None => {
                current.push(value);
                return;
            }
            Some(name) => php_key(name),
        };
        if position == last {
            current.set(key, value);
            return;
        }
        if !matches!(current.get(&key), Some(PhpValue::Array(_))) {
            current.set(key.clone(), PhpValue::Array(PhpArray::new()));
        }
        current = match current.get_mut(&key) {
            Some(PhpValue::Array(array)) => array,
            _ => unreachable!("set to an array above"),
        };
    }
}

/// PHP's `array_merge($first, $second)`: integer keys are numbered again from 0, string keys
/// keep their place and take the second value.
pub(crate) fn array_merge(first: &PhpArray, second: &PhpArray) -> PhpArray {
    let mut merged = PhpArray::new();
    for array in [first, second] {
        for (key, value) in array.iter() {
            if let PhpKey::Str(_) = key {
                merged.set(key.clone(), value.clone());
            } else {
                merged.push(value.clone());
            }
        }
    }
    merged
}

/// PHP's `array_replace_recursive($array, $replacement)`: each element of `replacement` replaces
/// the element with the same key, except that two arrays are merged the same way.
pub(crate) fn array_replace_recursive(array: &PhpArray, replacement: &PhpArray) -> PhpArray {
    let mut result = array.clone();
    for (key, value) in replacement.iter() {
        let merged = match (result.get(key), value) {
            (Some(PhpValue::Array(base)), PhpValue::Array(extra)) => {
                PhpValue::Array(array_replace_recursive(base, extra))
            }
            _ => value.clone(),
        };
        result.set(key.clone(), merged);
    }
    result
}

/// PHP's `urlencode()`, which `http_build_query()` uses with `PHP_QUERY_RFC1738`: letters,
/// digits, `-`, `_` and `.` stay, a space is `+`, anything else is `%XX`.
pub(crate) fn form_url_encode(value: &str, out: &mut String) {
    const HEX: [char; 16] = [
        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'A', 'B', 'C', 'D', 'E', 'F',
    ];
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            other => {
                out.push('%');
                out.push(HEX[usize::from(other >> 4)]);
                out.push(HEX[usize::from(other & 0xF)]);
            }
        }
    }
}

/// PHP's `urldecode()`: `+` is a space and `%XX` the byte `0xXX`; anything else stays.
pub(crate) fn form_url_decode(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        match value[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < value.len()
                && value[i + 1].is_ascii_hexdigit()
                && value[i + 2].is_ascii_hexdigit() =>
            {
                out.push((hex(value[i + 1]) << 4) | hex(value[i + 2]));
                i += 3;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    out
}

fn hex(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => byte - b'A' + 10,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value as PHP's `json_encode()` writes it without escaping: a list whose keys are 0
    /// to n-1, the empty array included, in brackets, anything else in braces.
    fn php_json(value: &PhpValue) -> String {
        let mut out = String::new();
        write_json(value, &mut out);
        out
    }

    fn write_json(value: &PhpValue, out: &mut String) {
        match value {
            PhpValue::Str(string) => {
                out.push('"');
                for c in string.chars() {
                    if matches!(c, '"' | '\\') {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out.push('"');
            }
            PhpValue::Int(int) => out.push_str(&int.to_string()),
            PhpValue::Bool(boolean) => out.push_str(if *boolean { "true" } else { "false" }),
            PhpValue::Array(array) if array.is_list() => {
                out.push('[');
                for (position, (_, value)) in array.iter().enumerate() {
                    if position > 0 {
                        out.push(',');
                    }
                    write_json(value, out);
                }
                out.push(']');
            }
            PhpValue::Array(array) => {
                out.push('{');
                for (position, (key, value)) in array.iter().enumerate() {
                    if position > 0 {
                        out.push(',');
                    }
                    write_json(&PhpValue::Str(key.to_name()), out);
                    out.push(':');
                    write_json(value, out);
                }
                out.push('}');
            }
        }
    }

    fn string(value: &str) -> PhpValue {
        PhpValue::Str(value.to_owned())
    }

    fn int(value: i64) -> PhpValue {
        PhpValue::Int(value)
    }

    /// A PHP array literal: integer keys for the values, the given keys for the entries.
    fn array(entries: &[(&str, PhpValue)]) -> PhpArray {
        let mut array = PhpArray::new();
        for (key, value) in entries {
            array.set(PhpKey::new(key), value.clone());
        }
        array
    }

    fn list(values: &[PhpValue]) -> PhpArray {
        let mut array = PhpArray::new();
        for value in values {
            array.push(value.clone());
        }
        array
    }

    /// What PHP 8.5's `parse_str()` made of each query string.
    #[test]
    fn parse_str_as_php() {
        let cases = [
            (r#""#, r#"[]"#),
            (r#"a"#, r#"{"a":""}"#),
            (r#"a="#, r#"{"a":""}"#),
            (r#"=1"#, r#"[]"#),
            (r#"a[]=1"#, r#"{"a":["1"]}"#),
            (r#"a[][]=1"#, r#"{"a":[["1"]]}"#),
            (r#"a[][b]=1"#, r#"{"a":[{"b":"1"}]}"#),
            (r#"a[b][]=1&a[b][]=2"#, r#"{"a":{"b":["1","2"]}}"#),
            (r#"a[b]=1&a=2"#, r#"{"a":"2"}"#),
            (r#"a=1&a[b]=2"#, r#"{"a":{"b":"2"}}"#),
            (r#"a=1&a=2"#, r#"{"a":"2"}"#),
            (r#"[a]=1"#, r#"[]"#),
            (r#"[]=1"#, r#"[]"#),
            (r#"[=1"#, r#"[]"#),
            (r#"a[b=1"#, r#"{"a_b":"1"}"#),
            (r#"a[b]c=1"#, r#"{"a":{"b":"1"}}"#),
            (r#"a]=1"#, r#"{"a]":"1"}"#),
            (r#"0=1"#, r#"["1"]"#),
            (r#"-1=1"#, r#"{"-1":"1"}"#),
            (r#"-0=1"#, r#"{"-0":"1"}"#),
            (r#"01=1"#, r#"{"01":"1"}"#),
            (r#"00=1"#, r#"{"00":"1"}"#),
            (r#"1.5=1"#, r#"{"1_5":"1"}"#),
            (r#"9223372036854775807=1"#, r#"{"9223372036854775807":"1"}"#),
            (r#"9223372036854775808=1"#, r#"{"9223372036854775808":"1"}"#),
            (r#"a[%2B]=1"#, r#"{"a":{"+":"1"}}"#),
            (r#"a[b][+]=1"#, r#"{"a":{"b":["1"]}}"#),
            (r#"a[b%5Dc]=1"#, r#"{"a":{"b":"1"}}"#),
            (r#"a%5B%5D=1"#, r#"{"a":["1"]}"#),
            (r#"a%5B%5B%5D=1"#, r#"{"a":{"[":"1"}}"#),
            (r#"a[][%5B]=1"#, r#"{"a":[{"[":"1"}]}"#),
            (r#"a[0][1]=1&a[0][]=2"#, r#"{"a":[{"1":"1","2":"2"}]}"#),
            (
                r#"a[x][y]=1&a[x][]=2&a[x][y][]=3"#,
                r#"{"a":{"x":{"y":["3"],"0":"2"}}}"#,
            ),
            (r#"a[b]=1&a[b]=2&a[b][c]=3&a[b]=4"#, r#"{"a":{"b":"4"}}"#),
            (r#"a[%00]=1"#, r#"{"a_":"1"}"#),
            (r#"a[b%00c][d]=1"#, r#"{"a_b":"1"}"#),
            (r#"%20a=1"#, r#"{"a":"1"}"#),
            (r#"+a=1"#, r#"{"a":"1"}"#),
            (
                r#"a.b=1&a+b=2&a[b.c]=3&a[ ]=4&a[%20]=5"#,
                r#"{"a_b":"2","a":{"b.c":"3","0":"4","1":"5"}}"#,
            ),
            (r#"a%5B%5D%5B%5D=1"#, r#"{"a":[["1"]]}"#),
            (
                r#"a[ ]=1&a[  ]=1&b[]=1&b[][%20]=2"#,
                r#"{"a":{"0":"1","  ":"1"},"b":["1",["2"]]}"#,
            ),
            (
                r#"a=hello+world&b=a%26b&c=%C3%A9&d=%ZZ&e=%2"#,
                r#"{"a":"hello world","b":"a&b","c":"é","d":"%ZZ","e":"%2"}"#,
            ),
            (r#"a[]=1&a=2&a[]=3&a[x]=4"#, r#"{"a":{"0":"3","x":"4"}}"#),
            (
                r#"k[k][k][k][k][k][]=1"#,
                r#"{"k":{"k":{"k":{"k":{"k":{"k":["1"]}}}}}}"#,
            ),
            (
                r#"a[99999999999999999999]=1&a[9223372036854775808]=2&a[-9223372036854775809]=3"#,
                r#"{"a":{"99999999999999999999":"1","9223372036854775808":"2","-9223372036854775809":"3"}}"#,
            ),
        ];
        for (query, expected) in cases {
            assert_eq!(
                php_json(&PhpValue::Array(parse_str(query, 1000))),
                expected,
                "{query:?}"
            );
        }
    }

    /// PHP 8.5 with `-d max_input_vars=3`: three pairs are read, and an empty one is none.
    #[test]
    fn parse_str_stops_at_max_input_vars() {
        let cases = [
            ("a=1&b=2&a[x]=3&c=4&d=5", 3, r#"{"a":{"x":"3"},"b":"2"}"#),
            ("a=1&=2&[b]=3&b=2&c=3&d=4", 3, r#"{"a":"1"}"#),
            ("a=1&&&b=2&&c=3&d=4", 3, r#"{"a":"1","b":"2","c":"3"}"#),
            ("a=1&b=2", 0, r#"[]"#),
            ("a=1&b=2", usize::MAX, r#"{"a":"1","b":"2"}"#),
        ];
        for (query, max_vars, expected) in cases {
            assert_eq!(
                php_json(&PhpValue::Array(parse_str(query, max_vars))),
                expected,
                "{query:?}"
            );
        }
    }

    /// PHP 8.5's `array_merge()`, `array_replace_recursive()` and `http_build_query()` for
    /// each pair of arrays, given as `array_merge` sees them in JSON.
    #[test]
    fn array_functions_as_php() {
        let pairs = [
            (
                array(&[("a", PhpValue::Array(list(&[])))]),
                array(&[("b", int(2))]),
                r#"{"a":[],"b":2}"#,
                r#"{"a":[],"b":2}"#,
                r#""#,
                r#"b=2"#,
            ),
            (
                array(&[("a", PhpValue::Array(list(&[int(1)])))]),
                array(&[("", int(2))]),
                r#"{"a":[1],"":2}"#,
                r#"{"a":[1],"":2}"#,
                r#"a%5B0%5D=1"#,
                r#"=2"#,
            ),
            (
                array(&[("", string("x"))]),
                array(&[("a", PhpValue::Array(list(&[int(1)])))]),
                r#"{"":"x","a":[1]}"#,
                r#"{"":"x","a":[1]}"#,
                r#"=x"#,
                r#"a%5B0%5D=1"#,
            ),
            (
                list(&[]),
                array(&[("x", PhpValue::Array(list(&[])))]),
                r#"{"x":[]}"#,
                r#"{"x":[]}"#,
                r#""#,
                r#""#,
            ),
            (
                array(&[("a", PhpValue::Array(list(&[int(1)]))), ("", int(2))]),
                list(&[]),
                r#"{"a":[1],"":2}"#,
                r#"{"a":[1],"":2}"#,
                r#"a%5B0%5D=1&=2"#,
                r#""#,
            ),
            (
                array(&[("a", PhpValue::Array(list(&[])))]),
                array(&[("b", int(2))]),
                r#"{"a":[],"b":2}"#,
                r#"{"a":[],"b":2}"#,
                r#""#,
                r#"b=2"#,
            ),
            (
                array(&[(
                    "a",
                    PhpValue::Array(list(&[PhpValue::Bool(false), PhpValue::Bool(true)])),
                )]),
                array(&[("b", int(-1))]),
                r#"{"a":[false,true],"b":-1}"#,
                r#"{"a":[false,true],"b":-1}"#,
                r#"a%5B0%5D=0&a%5B1%5D=1"#,
                r#"b=-1"#,
            ),
            (
                array(&[(
                    "a",
                    PhpValue::Array(list(&[PhpValue::Array(list(&[])), string("x")])),
                )]),
                list(&[]),
                r#"{"a":[[],"x"]}"#,
                r#"{"a":[[],"x"]}"#,
                r#"a%5B1%5D=x"#,
                r#""#,
            ),
            (
                list(&[]),
                list(&[string("z")]),
                r#"["z"]"#,
                r#"["z"]"#,
                r#""#,
                r#"0=z"#,
            ),
            (
                list(&[string("")]),
                list(&[string("")]),
                r#"["",""]"#,
                r#"[""]"#,
                r#"0="#,
                r#"0="#,
            ),
            (list(&[]), list(&[]), r#"[]"#, r#"[]"#, r#""#, r#""#),
            (
                array(&[("a", string("x"))]),
                array(&[("a", PhpValue::Array(array(&[("b", string("y"))])))]),
                r#"{"a":{"b":"y"}}"#,
                r#"{"a":{"b":"y"}}"#,
                r#"a=x"#,
                r#"a%5Bb%5D=y"#,
            ),
            (
                array(&[("a", PhpValue::Array(array(&[("b", string("x"))])))]),
                array(&[("a", string("y"))]),
                r#"{"a":"y"}"#,
                r#"{"a":"y"}"#,
                r#"a%5Bb%5D=x"#,
                r#"a=y"#,
            ),
            (
                array(&[("5", string("a"))]),
                array(&[("0", string("b")), ("c", string("d")), ("2", string("e"))]),
                r#"{"0":"a","1":"b","c":"d","2":"e"}"#,
                r#"{"5":"a","0":"b","c":"d","2":"e"}"#,
                r#"5=a"#,
                r#"0=b&c=d&2=e"#,
            ),
            (
                array(&[("a", int(0))]),
                array(&[("a", string("0"))]),
                r#"{"a":"0"}"#,
                r#"{"a":"0"}"#,
                r#"a=0"#,
                r#"a=0"#,
            ),
            (
                array(&[("1", string("x")), ("01", string("y"))]),
                array(&[("1", string("z"))]),
                r#"{"0":"x","01":"y","1":"z"}"#,
                r#"{"1":"z","01":"y"}"#,
                r#"1=x&01=y"#,
                r#"1=z"#,
            ),
            (
                array(&[("1", string("y")), ("01", string("z"))]),
                list(&[]),
                r#"{"0":"y","01":"z"}"#,
                r#"{"1":"y","01":"z"}"#,
                r#"1=y&01=z"#,
                r#""#,
            ),
            (
                array(&[("", PhpValue::Array(array(&[("c", PhpValue::Bool(false))])))]),
                list(&[]),
                r#"{"":{"c":false}}"#,
                r#"{"":{"c":false}}"#,
                r#"%5Bc%5D=0"#,
                r#""#,
            ),
            (
                array(&[(
                    "a",
                    PhpValue::Array(array(&[("3", string("x")), ("b", string("y"))])),
                )]),
                array(&[(
                    "a",
                    PhpValue::Array(array(&[("3", string("z")), ("0", string("w"))])),
                )]),
                r#"{"a":{"3":"z","0":"w"}}"#,
                r#"{"a":{"3":"z","b":"y","0":"w"}}"#,
                r#"a%5B3%5D=x&a%5Bb%5D=y"#,
                r#"a%5B3%5D=z&a%5B0%5D=w"#,
            ),
            (
                array(&[(
                    "x",
                    PhpValue::Array(array(&[("y", PhpValue::Array(array(&[("z", string("1"))])))])),
                )]),
                array(&[("x", PhpValue::Array(array(&[("y", string("2"))])))]),
                r#"{"x":{"y":"2"}}"#,
                r#"{"x":{"y":"2"}}"#,
                r#"x%5By%5D%5Bz%5D=1"#,
                r#"x%5By%5D=2"#,
            ),
        ];
        for (first, second, merged, replaced, first_query, second_query) in pairs {
            assert_eq!(php_json(&PhpValue::Array(array_merge(&first, &second))), merged);
            assert_eq!(
                php_json(&PhpValue::Array(array_replace_recursive(&first, &second))),
                replaced
            );
            assert_eq!(http_build_query(&first), first_query);
            assert_eq!(http_build_query(&second), second_query);
        }
    }
}
