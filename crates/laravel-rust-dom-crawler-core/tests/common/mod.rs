//! Runs one fixture case the way the PHP generator does, so the conformance tests and the
//! release review's differential runs compare like with like.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use indexmap::IndexMap;
use laravel_rust_dom_crawler_core::{
    ChoiceInput, Crawler, CssSelectorConverter, Error, EvalResult, FieldValue, InputValue, PhpValue,
    ScalarValue, UriResolver, any_selector_text_contains, any_selector_text_same,
    selector_attribute_value_same, selector_count, selector_exists, selector_text_contains,
    selector_text_same,
};
use serde_json::{Map, Value, json};

pub fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/fixtures")
        .join(name)
}

pub fn load_cases(name: &str) -> Vec<Value> {
    let path = fixture_path(name);
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let root: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON in {name}: {e}"));
    root["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("missing cases array in {name}"))
        .clone()
}

/// The class of the PHP exception the port's error stands for.
pub fn php_error_class(error: &Error) -> &'static str {
    match error {
        Error::CssSyntax(_) => "SyntaxErrorException",
        Error::CssExpression(_) => "ExpressionErrorException",
        Error::EmptyNodeList
        | Error::FieldNotFound(_)
        | Error::InvalidFieldOperation(_)
        | Error::UnknownNamespacePrefix(_)
        | Error::RelativeUriWithoutBase(_)
        | Error::NotAnElement(_)
        | Error::NotElementList(_)
        | Error::CrossDocumentNode => "InvalidArgumentException",
        Error::FieldAsArray(_) => "Error",
        Error::UninitializedCrawler | Error::MissingFormAncestor(_) | Error::Logic(_) => "LogicException",
        Error::XPathSyntax(_) => "XPathException",
        Error::XmlParse(_) => "ValueError",
        Error::LimitExceeded { .. } => "LimitExceeded",
        Error::Io(_) => "RuntimeException",
        _ => "RuntimeException",
    }
}

/// Runs one case and returns the generator's result object, or the error the port returns for it.
pub fn run_case(case: &Value) -> Result<Value, Error> {
    match case["op"].as_str().unwrap() {
        "css_to_xpath" => run_css_to_xpath(case),
        "uri_resolve" => run_uri_resolve(case),
        "xpath_literal" => Ok(json!({ "literal": Crawler::xpath_literal(case["value"].as_str().unwrap()) })),
        "crawler" => run_crawler_case(case),
        "form" => run_form_case(case),
        other => panic!("unknown op {other}"),
    }
}

fn run_css_to_xpath(case: &Value) -> Result<Value, Error> {
    let html = case.get("html").and_then(Value::as_bool).unwrap_or(true);
    let prefix = case
        .get("prefix")
        .and_then(Value::as_str)
        .unwrap_or("descendant-or-self::");
    let xpath =
        CssSelectorConverter::new(html).to_xpath_with_prefix(case["selector"].as_str().unwrap(), prefix)?;
    Ok(json!({ "xpath": xpath }))
}

fn run_uri_resolve(case: &Value) -> Result<Value, Error> {
    let uri = UriResolver::resolve(
        case["uri"].as_str().unwrap(),
        case.get("base_uri").and_then(Value::as_str),
    )?;
    Ok(json!({ "uri": uri }))
}

pub fn run_crawler_case(case: &Value) -> Result<Value, Error> {
    let uri = case.get("uri").and_then(Value::as_str);
    let base_href = case.get("base_href").and_then(Value::as_str);
    let mut crawler = Crawler::new(uri, base_href);

    if let Some(p) = case.get("default_namespace_prefix").and_then(Value::as_str) {
        crawler.set_default_namespace_prefix(p);
    }
    if let Some(ns_map) = case.get("namespaces").and_then(Value::as_object) {
        for (k, v) in ns_map {
            crawler.register_namespace(k, v.as_str().unwrap());
        }
    }

    let mode = case.get("mode").and_then(Value::as_str).unwrap_or("auto");
    // `content_hex` gives the content as bytes, for text that is not UTF-8.
    if let Some(hex) = case.get("content_hex").and_then(Value::as_str) {
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("a hexadecimal byte"))
            .collect::<Vec<u8>>();
        let charset = case.get("charset").and_then(Value::as_str).unwrap_or("UTF-8");
        match mode {
            "html" => crawler.add_html_bytes(&bytes, charset)?,
            "xml" => crawler.add_xml_bytes(&bytes)?,
            "auto" => {
                let ct = case.get("content_type").and_then(Value::as_str);
                crawler.add_content_bytes(&bytes, ct)?;
            }
            other => panic!("unknown mode {other}"),
        }
    } else if let Some(content) = case.get("content").and_then(Value::as_str) {
        let charset = case.get("charset").and_then(Value::as_str).unwrap_or("UTF-8");
        match mode {
            "html" => crawler.add_html_content(content, charset)?,
            "xml" => crawler.add_xml_content(content)?,
            "auto" => {
                let ct = case.get("content_type").and_then(Value::as_str);
                crawler.add_content(content, ct)?;
            }
            other => panic!("unknown mode {other}"),
        }
    }

    if let Some(steps) = case.get("steps").and_then(Value::as_array) {
        for step in steps {
            let op = step["op"].as_str().unwrap();
            match op {
                "clear" => crawler.clear(),
                "filter" => crawler = crawler.filter(step["selector"].as_str().unwrap())?,
                "filter_xpath" => crawler = crawler.filter_xpath(step["xpath"].as_str().unwrap())?,
                // `Crawler::eq()` takes an int: a negative position gives an empty crawler.
                "eq" => {
                    let index = step["index"].as_i64().unwrap();
                    crawler = match usize::try_from(index) {
                        Ok(index) => crawler.eq(index),
                        Err(_) => crawler.slice(0, Some(0)),
                    };
                }
                "first" => crawler = crawler.first(),
                "last" => crawler = crawler.last(),
                "slice" => {
                    let offset = step.get("offset").and_then(Value::as_i64).unwrap_or(0) as isize;
                    let len = step.get("length").and_then(Value::as_i64).map(|n| n as isize);
                    crawler = crawler.slice(offset, len);
                }
                "children" => {
                    let sel = step.get("selector").and_then(Value::as_str);
                    crawler = crawler.children(sel)?;
                }
                "siblings" => crawler = crawler.siblings()?,
                "next_all" => crawler = crawler.next_all()?,
                "previous_all" => crawler = crawler.previous_all()?,
                "ancestors" => crawler = crawler.ancestors()?,
                "closest" => match crawler.closest(step["selector"].as_str().unwrap())? {
                    Some(c) => crawler = c,
                    None => return Ok(json!({ "value": Value::Null })),
                },
                "select_link" => crawler = crawler.select_link(step["value"].as_str().unwrap())?,
                "select_image" => crawler = crawler.select_image(step["value"].as_str().unwrap())?,
                "select_button" => {
                    crawler = crawler.select_button(step["value"].as_str().unwrap())?;
                }
                "reduce_has_attr" => {
                    let attr_name = step["attr"].as_str().unwrap().to_owned();
                    crawler = crawler.reduce(|node, _| node.attr(&attr_name).ok().flatten().is_some());
                }
                "reduce_even_index" => {
                    crawler = crawler.reduce(|_, i| i % 2 == 0);
                }
                other => panic!("unknown step {other}"),
            }
        }
    }

    let inspect = &case["inspect"];
    let op = inspect["op"].as_str().unwrap();
    let val = match op {
        "count" => json!({ "value": crawler.count() }),
        "uri" => json!({ "value": crawler.uri() }),
        "base_href" => json!({ "value": crawler.base_href() }),
        "node_name" => json!({ "value": crawler.node_name()? }),
        "text" => {
            let norm = inspect
                .get("normalize_whitespace")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let txt = match inspect.get("default").and_then(Value::as_str) {
                Some(def) => crawler.text_or(def, norm),
                None => crawler.text(norm)?,
            };
            json!({ "value": txt })
        }
        "inner_text" => {
            let norm = inspect
                .get("normalize_whitespace")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            json!({ "value": crawler.inner_text(norm)? })
        }
        "html" => {
            let h = match inspect.get("default").and_then(Value::as_str) {
                Some(def) => crawler.html_or(def),
                None => crawler.html()?,
            };
            json!({ "value": h })
        }
        "outer_html" => json!({ "value": crawler.outer_html()? }),
        "attr" => {
            let name = inspect["name"].as_str().unwrap();
            let v = match inspect.get("default").and_then(Value::as_str) {
                Some(def) => Some(crawler.attr_or(name, def)),
                None => crawler.attr(name)?,
            };
            json!({ "value": v })
        }
        "extract" => {
            let attrs: Vec<&str> = inspect["attributes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            if attrs.len() == 1 {
                json!({ "value": crawler.extract_single(attrs[0]) })
            } else {
                json!({ "value": crawler.extract(&attrs) })
            }
        }
        "each_text" => {
            let texts: Vec<String> = crawler.each(|node, _| node.text(true).unwrap_or_default());
            json!({ "value": texts })
        }
        "each_node_name" => {
            let names: Vec<String> = crawler.each(|node, _| node.node_name().unwrap_or_default());
            json!({ "value": names })
        }
        "matches" => {
            let sel = inspect["selector"].as_str().unwrap();
            json!({ "value": crawler.matches(sel)? })
        }
        "evaluate" => {
            let xp = inspect["xpath"].as_str().unwrap();
            match crawler.evaluate(xp)? {
                EvalResult::Nodes(sub) => {
                    let names = sub.each(|n, _| n.node_name().unwrap_or_default());
                    let texts = sub.each(|n, _| n.text(true).unwrap_or_default());
                    json!({ "kind": "nodes", "node_names": names, "texts": texts })
                }
                EvalResult::Scalars(vals) => {
                    let json_vals: Vec<Value> = vals.iter().map(scalar_to_json).collect();
                    json!({ "kind": "scalars", "values": json_vals })
                }
                _ => unreachable!(),
            }
        }
        "link" => {
            let method = inspect.get("method").and_then(Value::as_str).unwrap_or("get");
            let l = crawler.link(method)?;
            json!({ "value": { "uri": l.uri()?, "method": l.method(), "node_name": l.node_name() } })
        }
        "links" => {
            let mut out = Vec::new();
            for l in crawler.links()? {
                out.push(json!({ "uri": l.uri()?, "method": l.method(), "node_name": l.node_name() }));
            }
            json!({ "value": out })
        }
        "image" => {
            let img = crawler.image()?;
            json!({ "value": { "uri": img.uri()?, "method": img.method(), "node_name": img.node_name() } })
        }
        "images" => {
            let mut out = Vec::new();
            for img in crawler.images()? {
                out.push(json!({ "uri": img.uri()?, "method": img.method(), "node_name": img.node_name() }));
            }
            json!({ "value": out })
        }
        "constraint" => {
            let kind = inspect["kind"].as_str().unwrap();
            let sel = inspect["selector"].as_str().unwrap();
            let check = match kind {
                "exists" => selector_exists(&crawler, sel)?,
                "count" => selector_count(&crawler, inspect["count"].as_u64().unwrap() as usize, sel)?,
                "text_same" => selector_text_same(&crawler, sel, inspect["expected"].as_str().unwrap())?,
                "text_contains" => {
                    selector_text_contains(&crawler, sel, inspect["expected"].as_str().unwrap())?
                }
                "any_text_same" => {
                    any_selector_text_same(&crawler, sel, inspect["expected"].as_str().unwrap())?
                }
                "any_text_contains" => {
                    any_selector_text_contains(&crawler, sel, inspect["expected"].as_str().unwrap())?
                }
                "attr_same" => selector_attribute_value_same(
                    &crawler,
                    sel,
                    inspect["attribute"].as_str().unwrap(),
                    inspect["expected"].as_str().unwrap(),
                )?,
                other => panic!("unknown constraint kind {other}"),
            };
            json!({ "value": check.matched })
        }
        other => panic!("unknown inspect op {other}"),
    };

    Ok(val)
}

/// A scalar as PHP's `json_encode()` writes it: integral floats are written with `.0`.
fn scalar_to_json(sv: &ScalarValue) -> Value {
    match sv {
        ScalarValue::String(s) => Value::String(s.clone()),
        ScalarValue::Boolean(b) => Value::Bool(*b),
        ScalarValue::Number(n) => serde_json::to_value(*n).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

pub fn json_to_input_value(v: &Value) -> InputValue {
    match v {
        Value::String(s) => InputValue::String(s.clone()),
        Value::Bool(b) => InputValue::Bool(*b),
        Value::Number(n) => InputValue::String(n.to_string()),
        Value::Array(arr) => InputValue::List(arr.iter().map(json_to_input_value).collect()),
        Value::Object(obj) => {
            let mut map = IndexMap::new();
            for (k, val) in obj {
                map.insert(k.clone(), json_to_input_value(val));
            }
            InputValue::Map(map)
        }
        Value::Null => InputValue::String(String::new()),
    }
}

fn json_to_choice_input(v: &Value) -> ChoiceInput {
    match v {
        Value::String(s) => ChoiceInput::String(s.clone()),
        Value::Bool(b) => ChoiceInput::Bool(*b),
        Value::Array(arr) => {
            ChoiceInput::Multiple(arr.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
        }
        other => panic!("unexpected choice input {other}"),
    }
}

fn field_value_to_json(v: &FieldValue) -> Value {
    match v {
        FieldValue::String(s) => Value::String(s.clone()),
        FieldValue::Multiple(items) => json!(items),
        FieldValue::File(f) => json!({
            "name": f.name,
            "type": f.mime_type,
            "tmp_name": f.tmp_name,
            "error": f.error,
            "size": f.size,
        }),
        FieldValue::None => Value::Null,
        _ => Value::Null,
    }
}

fn php_value_to_json(v: &PhpValue) -> Value {
    match v {
        PhpValue::String(s) => Value::String(s.clone()),
        PhpValue::Int(i) => json!(i),
        PhpValue::Bool(b) => Value::Bool(*b),
        PhpValue::List(items) => Value::Array(items.iter().map(php_value_to_json).collect()),
        PhpValue::Map(map) => {
            let mut obj = Map::new();
            for (k, val) in map {
                obj.insert(k.clone(), php_value_to_json(val));
            }
            Value::Object(obj)
        }
        _ => Value::Null,
    }
}

pub fn run_form_case(case: &Value) -> Result<Value, Error> {
    let uri = case.get("uri").and_then(Value::as_str);
    let base_href = case.get("base_href").and_then(Value::as_str);
    let html = case["html"].as_str().unwrap();
    // `action_query_pairs` fills `%QUERY%` with `k1=1&k2=1&…`, as the PHP generator does.
    let expanded;
    let html = match case.get("action_query_pairs").and_then(Value::as_u64) {
        Some(pairs) => {
            let query = (1..=pairs)
                .map(|index| format!("k{index}=1"))
                .collect::<Vec<_>>()
                .join("&");
            expanded = html.replace("%QUERY%", &query);
            expanded.as_str()
        }
        None => html,
    };
    let crawler = Crawler::from_html(html, uri, base_href)?;

    let sel = &case["select"];
    let target = match sel["by"].as_str().unwrap() {
        "button" => crawler.select_button(sel["value"].as_str().unwrap())?,
        "css" => crawler.filter(sel["selector"].as_str().unwrap())?,
        other => panic!("unknown form select by {other}"),
    };

    let initial_values = case.get("initial_values").and_then(Value::as_object).map(|obj| {
        let mut map = IndexMap::new();
        for (k, v) in obj {
            map.insert(k.clone(), json_to_input_value(v));
        }
        map
    });
    let method_override = case.get("method").and_then(Value::as_str);
    let mut form = target.form(initial_values, method_override)?;

    if let Some(actions) = case.get("actions").and_then(Value::as_array) {
        for action in actions {
            let op = action["op"].as_str().unwrap();
            match op {
                "disable_validation" => {
                    form.disable_validation();
                }
                "set_values" => {
                    let mut map = IndexMap::new();
                    for (k, v) in action["values"].as_object().unwrap() {
                        map.insert(k.clone(), json_to_input_value(v));
                    }
                    form.set_values(map)?;
                }
                "set_field" => {
                    let name = action["name"].as_str().unwrap();
                    form.set_field(name, json_to_input_value(&action["value"]))?;
                }
                "select" => {
                    choice_field_mut(&mut form, action["name"].as_str().unwrap())?
                        .select(json_to_choice_input(&action["value"]))?;
                }
                "select_by_text" => {
                    choice_field_mut(&mut form, action["name"].as_str().unwrap())?
                        .select_by_text(json_to_choice_input(&action["text"]))?;
                }
                "tick" => choice_field_mut(&mut form, action["name"].as_str().unwrap())?.tick()?,
                "untick" => choice_field_mut(&mut form, action["name"].as_str().unwrap())?.untick()?,
                "remove" => form.remove(action["name"].as_str().unwrap())?,
                "set_file_path" => {
                    file_field_mut(&mut form, action["name"].as_str().unwrap())?
                        .set_file_path(action["path"].as_str().unwrap());
                }
                "set_file_error" => {
                    file_field_mut(&mut form, action["name"].as_str().unwrap())?
                        .set_error_code(action["code"].as_i64().unwrap() as i32)?;
                }
                "upload_missing" => {
                    file_field_mut(&mut form, action["name"].as_str().unwrap())?
                        .upload(Some(action["path"].as_str().unwrap()));
                }
                other => panic!("unknown form action {other}"),
            }
        }
    }

    form_result(case, &mut form)
}

/// The error the generator's `getSingleField()`, `getChoiceField()` and `getFileField()` throw for
/// a field of another kind.
fn generator_field_error(name: &str, problem: &str) -> Error {
    Error::InvalidFieldOperation(format!("Field '{name}' {problem}"))
}

/// The generator's `getSingleField()`: the field itself, or its message for a compound field.
fn single_field_mut<'a>(
    form: &'a mut laravel_rust_dom_crawler_core::Form,
    name: &str,
) -> Result<&'a mut laravel_rust_dom_crawler_core::FormField, Error> {
    form.get_field_mut(name).map_err(|error| match error {
        Error::InvalidFieldOperation(_) => {
            generator_field_error(name, "is compound, not a single FormField.")
        }
        other => other,
    })
}

/// The generator's `getChoiceField()` for the form actions.
fn choice_field_mut<'a>(
    form: &'a mut laravel_rust_dom_crawler_core::Form,
    name: &str,
) -> Result<&'a mut laravel_rust_dom_crawler_core::ChoiceFormField, Error> {
    single_field_mut(form, name)?
        .as_choice_mut()
        .ok_or_else(|| generator_field_error(name, "is not a ChoiceFormField."))
}

/// The generator's `getSingleField()` for the form checks.
fn single_field<'a>(
    form: &'a laravel_rust_dom_crawler_core::Form,
    name: &str,
) -> Result<&'a laravel_rust_dom_crawler_core::FormField, Error> {
    form.get_field(name).map_err(|error| match error {
        Error::InvalidFieldOperation(_) => {
            generator_field_error(name, "is compound, not a single FormField.")
        }
        other => other,
    })
}

/// The generator's `getChoiceField()` for the form checks.
fn choice_field<'a>(
    form: &'a laravel_rust_dom_crawler_core::Form,
    name: &str,
) -> Result<&'a laravel_rust_dom_crawler_core::ChoiceFormField, Error> {
    single_field(form, name)?
        .as_choice()
        .ok_or_else(|| generator_field_error(name, "is not a ChoiceFormField."))
}

/// The generator's `getFileField()`.
fn file_field_mut<'a>(
    form: &'a mut laravel_rust_dom_crawler_core::Form,
    name: &str,
) -> Result<&'a mut laravel_rust_dom_crawler_core::FileFormField, Error> {
    single_field_mut(form, name)?
        .as_file_mut()
        .ok_or_else(|| generator_field_error(name, "is not a FileFormField."))
}

/// The generator's `runForm()` output: the case's `checks`, then the URI, method, name and values.
fn form_result(case: &Value, form: &mut laravel_rust_dom_crawler_core::Form) -> Result<Value, Error> {
    let mut checks_obj = Map::new();
    if let Some(checks) = case.get("checks").and_then(Value::as_array) {
        for check in checks {
            let key = check["key"].as_str().unwrap().to_owned();
            let op = check["op"].as_str().unwrap();
            let name = check["name"].as_str().unwrap();
            let v = match op {
                "has" => json!(form.has(name)),
                "is_disabled" => json!(single_field(form, name)?.is_disabled()),
                "has_value" => json!(single_field(form, name)?.has_value()),
                "get_value" => field_value_to_json(&single_field(form, name)?.value()),
                "label_text" => json!(single_field(form, name)?.label_text()),
                "field_type" => json!(choice_field(form, name)?.field_type().as_str()),
                "is_multiple" => json!(choice_field(form, name)?.is_multiple()),
                "available_options" => json!(choice_field(form, name)?.available_option_values()),
                other => panic!("unknown check op {other}"),
            };
            checks_obj.insert(key, v);
        }
    }

    let uri = form.uri()?;
    let method = form.method();
    let name = form.name().to_owned();

    let mut values_obj = Map::new();
    for (k, v) in form.values() {
        values_obj.insert(k, field_value_to_json(&v));
    }

    let mut php_values_obj = Map::new();
    for (k, v) in form.php_values() {
        php_values_obj.insert(k, php_value_to_json(&v));
    }

    let mut files_obj = Map::new();
    for (k, v) in form.files() {
        files_obj.insert(k, field_value_to_json(&v));
    }

    let mut php_files_obj = Map::new();
    for (k, v) in form.php_files() {
        php_files_obj.insert(k, php_value_to_json(&v));
    }

    let mut out = Map::new();
    out.insert("uri".to_owned(), Value::String(uri));
    out.insert("method".to_owned(), Value::String(method));
    out.insert("name".to_owned(), Value::String(name));
    out.insert("values".to_owned(), Value::Object(values_obj));
    out.insert("php_values".to_owned(), Value::Object(php_values_obj));
    out.insert("files".to_owned(), Value::Object(files_obj));
    out.insert("php_files".to_owned(), Value::Object(php_files_obj));
    if !checks_obj.is_empty() {
        out.insert("checks".to_owned(), Value::Object(checks_obj));
    }

    Ok(Value::Object(out))
}

/// Canonical text of a result: object keys sorted, every number as a float, so `3`, `3.0` and
/// `3e0` compare equal across encoders.
pub fn canon(v: &Value) -> String {
    match v {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format!("{:?}", n.as_f64().unwrap() + 0.0),
        Value::String(s) => serde_json::to_string(s).unwrap(),
        Value::Array(a) => format!("[{}]", a.iter().map(canon).collect::<Vec<_>>().join(",")),
        Value::Object(o) => {
            let sorted: std::collections::BTreeMap<&String, &Value> = o.iter().collect();
            format!(
                "{{{}}}",
                sorted
                    .iter()
                    .map(|(k, val)| format!("{}:{}", serde_json::to_string(k).unwrap(), canon(val)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

/// The port's result for a case, in the fixture's `out` shape.
pub fn case_outcome(case: &Value) -> Value {
    match run_case(case) {
        Ok(v) => {
            let mut m = v.as_object().expect("object").clone();
            m.insert("ok".to_owned(), Value::Bool(true));
            Value::Object(m)
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "error_class": php_error_class(&e),
            "message": e.to_string(),
        }),
    }
}

/// What differs between the port's outcome and PHP's `out`, or `None` when they agree.
pub fn outcome_difference(expected: &Value, actual: &Value) -> Option<String> {
    if canon(expected) == canon(actual) {
        return None;
    }
    Some(match (expected["ok"].as_bool(), actual["ok"].as_bool()) {
        (Some(true), Some(true)) => format!(
            "PHP: {}\n   port: {}",
            serde_json::to_string(expected).unwrap(),
            serde_json::to_string(actual).unwrap()
        ),
        (Some(false), Some(false)) => format!(
            "PHP: {} \"{}\"\n   port: {} \"{}\"",
            expected["error_class"],
            expected["message"].as_str().unwrap_or(""),
            actual["error_class"],
            actual["message"].as_str().unwrap_or("")
        ),
        _ => format!(
            "PHP: {}\n   port: {}",
            serde_json::to_string(expected).unwrap(),
            serde_json::to_string(actual).unwrap()
        ),
    })
}
