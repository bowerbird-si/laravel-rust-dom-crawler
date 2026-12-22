# Forms and links

Resolve relative URIs against page and `<base href>` URLs, extract `Link` and `Image` elements, and inspect or populate HTML forms with PHP-compatible field values.

## URI resolution and `<base href>`

`UriResolver::resolve(uri, base_uri)` resolves relative paths, parent `..` segments, query-only references (`?page=2`), fragment-only references (`#top`), and protocol-relative URLs (`//cdn.example.com/app.js`) following RFC 3986 rules:

```rust
use laravel_rust_dom_crawler::{Error, UriResolver};

fn resolve_examples() -> Result<(), Error> {
    assert_eq!(
        UriResolver::resolve("../faq.html", Some("https://example.com/docs/v1/page.html"))?,
        "https://example.com/docs/faq.html"
    );
    assert_eq!(
        UriResolver::resolve("//cdn.example.com/app.js", Some("https://example.com/"))?,
        "https://cdn.example.com/app.js"
    );
    Ok(())
}
```

When HTML contains a `<base href="...">` element, `Crawler::add_html_content` resolves it against the crawler's initial URI and stores the result in `base_href()`.

## Selecting links and images

`select_link` matches `<a>` elements by normalized text content or a direct `<img alt>` child. `select_image` matches `<img>` elements by normalized `alt` attribute:

```rust
use laravel_rust_dom_crawler::{Crawler, Error};

fn extract_link_and_image(html: &str) -> Result<(String, String), Error> {
    let crawler = Crawler::from_html(html, Some("https://example.com/docs/"), None)?;
    let link = crawler.select_link("Next Page")?.link("get")?;
    let image = crawler.select_image("Hero Banner")?.image()?;
    Ok((link.uri()?, image.uri()?))
}
```

Use `links()` and `images()` to collect all matched `Link` or `Image` elements from a filtered crawler.

## Selecting and submitting forms

Select a form either by one of its submit buttons (`select_button("Save")?.form(None, None)`) or directly on the `<form>` element (`filter("#login")?.form(None, None)`).

- Clicking a named submit button includes its value in `form.values()`. Clicking an `<input type="image" name="coord">` submits `coord.x = "0"` and `coord.y = "0"`.
- HTML5 `form`, `formaction`, and `formmethod` attributes on buttons and external controls are honored.
- For `GET` forms, `form.uri()` merges form values with existing query parameters on the action URL and preserves any `#fragment`.
- When `<base href>` is present, non-empty relative `action` attributes resolve against `<base href>`, while an empty `action=""` resolves against the page URI.

## Form field types

`Form` discovers controls in document order (ignoring controls inside `<template>` unless nested under `<turbo-stream>`):

| HTML control | Rust type | Key methods |
| --- | --- | --- |
| `<input>` (text, email, hidden, etc.), clicked `<button>` | `InputFormField` | `value()`, `set_value()` |
| `<textarea>` | `TextareaFormField` | `value()`, `set_value()` |
| `<select>`, `<input type="checkbox">`, `<input type="radio">` | `ChoiceFormField` | `select()`, `select_by_text()`, `tick()`, `untick()`, `add_choice()`, `available_option_values()`, `disable_validation()` |
| `<input type="file">` | `FileFormField` | `upload()`, `set_file_path()`, `set_error_code()` |

All fields expose `name()`, `value()`, `has_value()`, `is_disabled()`, `label()`, and `label_text()`. Controls inside a `<fieldset disabled>` are disabled unless they sit inside that fieldset's first `<legend>`.

## Flat values vs PHP bracket expansion

`form.values()` returns flat keys (`"user[name]"`, `"user[roles][0]"`), skipping disabled fields, file inputs, and unset choice fields. `form.php_values()` expands bracket notation into nested `PhpValue::Map` and `PhpValue::List` trees matching PHP's `Form::getPhpValues()`.

`form.files()` and `form.php_files()` return file upload metadata for `POST`, `PUT`, `DELETE`, and `PATCH` forms and an empty map for `GET` forms.

Two things differ from PHP here. A field that takes several values, such as `<select multiple>`, takes a list in `set_values` and `set_field`: a map is refused with `Error::InvalidFieldOperation`, where PHP's `setValues()` keeps the array's keys. And `php_values()` and `php_files()` return a map keyed by name where PHP returns a list when the keys are integers: two fields named `0[]` give PHP's `getPhpValues()` `["", ""]` and the port `{"0": "", "1": ""}`.
