# Troubleshooting

Common errors returned by `laravel-rust-dom-crawler`, why they happen, and how to fix or recover from them.

## `Error::EmptyNodeList`

- **Symptom:** Calling `text()`, `html()`, `outer_html()`, `attr()`, `node_name()`, `children()`, `siblings()`, `ancestors()`, `closest()`, `link()`, `image()`, or `form()` returns `Err(Error::EmptyNodeList)`.
- **Cause:** A preceding `filter()`, `filter_xpath()`, `select_link()`, or `select_button()` matched zero nodes.
- **Fix:** Check `crawler.is_empty()` or `crawler.count()` before extracting, or use the non-fallible fallback helpers `text_or(default, true)`, `html_or(default)`, and `attr_or(name, default)`.

## `Error::RelativeUriWithoutBase`

- **Symptom:** `link()`, `image()`, `form()`, or `UriResolver::resolve()` fails with `RelativeUriWithoutBase`.
- **Cause:** The element's `href`, `src`, or `action` is relative (for example `/docs` or `page.html`), and the `Crawler` was constructed with `uri = None` (or a non-`http`/`file` base URI).
- **Fix:** Pass an absolute page URI when creating the crawler (`Crawler::from_html(html, Some("https://example.com/page"), None)`), or use `response.crawler_with_uri("https://example.com/page")` on a Laravel `TestResponse`.

## `Error::XmlParse` on XML with `<!DOCTYPE ...>`

- **Symptom:** `Crawler::from_xml` or `add_xml_content` returns `Err(Error::XmlParse(...))` on a document that PHP accepted.
- **Cause:** To block XXE and entity expansion attacks, `roxmltree` parses XML with `allow_dtd = false` and rejects any `<!DOCTYPE ...>` declaration.
- **Fix:** Strip or reject untrusted DTD declarations upstream, or parse HTML documents via `Crawler::from_html` (HTML5 `<!doctype html>` is accepted by `html5ever`).

## `Error::UnknownNamespacePrefix`

- **Symptom:** `filter_xpath("//dc:creator")` or `evaluate("//atom:title")` returns `Err(Error::UnknownNamespacePrefix("dc"))`.
- **Cause:** The prefix is not declared in the XML document (or only a default `xmlns="..."` exists without an `xmlns:prefix`, which Symfony strips to plain local names).
- **Fix:** Register the namespace explicitly with `crawler.register_namespace("dc", "https://example.com/ns/dc")`, or for single-default-namespace XML omit the prefix (`//entry/title`).

## `Error::InvalidFieldOperation` when setting a choice field

- **Symptom:** `form.set_field("role", "custom")` or `choice.select("custom")` fails with `Input "role" cannot take "custom" as a value`.
- **Cause:** `ChoiceFormField` validates assigned values against the `<option>` or radio values present in the HTML.
- **Fix:** Pass one of the values returned by `choice.available_option_values()`, use `choice.select_by_text("Label")` to match by visible text, or call `form.disable_validation()` to allow arbitrary values.

## `Error::LimitExceeded`

- **Symptom:** Parsing a large page or evaluating an expensive XPath query returns `Err(Error::LimitExceeded { limit, max })`.
- **Cause:** One of the default safety limits in `Limits` (`max_document_bytes`, `max_nodes`, `max_nesting_depth`, `max_selector_bytes`, `max_xpath_bytes`, `max_xpath_depth`, `max_xpath_steps`, or `max_form_field_depth`) was reached.
- **Fix:** Inspect the `limit` field. For legitimately large trusted documents, raise only the specific limit via `Crawler::new(uri, None).with_limits(Limits::new().with_max_nodes(500_000))`.
