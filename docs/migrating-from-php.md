# Migrating from PHP

Side-by-side mapping from PHP's `symfony/dom-crawler` and `symfony/css-selector` v8.2.1 to `laravel-rust-dom-crawler`, including API idioms and deliberate Rust differences.

## Side-by-side example

In PHP:

```php
$crawler = new Symfony\Component\DomCrawler\Crawler($html, 'https://example.com/');
$title = $crawler->filter('article > h1')->text();
$link = $crawler->selectLink('Docs')->link()->getUri();

$form = $crawler->selectButton('Save')->form(['username' => 'alice']);
$values = $form->getPhpValues();
```

In Rust:

```rust
use indexmap::IndexMap;
use laravel_rust_dom_crawler::{Crawler, Error, InputValue};

fn run(html: &str) -> Result<(), Error> {
    let crawler = Crawler::from_html(html, Some("https://example.com/"), None)?;
    let title = crawler.filter("article > h1")?.text(true)?;
    let link = crawler.select_link("Docs")?.link("get")?.uri()?;

    let mut initial = IndexMap::new();
    initial.insert("username".to_owned(), InputValue::from("alice"));
    let form = crawler.select_button("Save")?.form(Some(initial), None)?;
    let _values = form.php_values();
    let _ = (title, link);
    Ok(())
}
```

## API mapping

| PHP (`symfony/dom-crawler` & `css-selector`) | Rust (`laravel-rust-dom-crawler`) |
| --- | --- |
| `new CssSelectorConverter($html)` | `CssSelectorConverter::new(html)` / `::html()` / `::xml()` |
| `$converter->toXPath($css, $prefix)` | `converter.to_xpath(css)` / `to_xpath_with_prefix(css, prefix)` |
| `new Crawler($html, $uri, $baseHref)` | `Crawler::from_html(html, uri, base_href)` |
| `$crawler->addContent($content, $type)` | `crawler.add_content(content, content_type)` |
| `$crawler->addXmlContent($xml)` | `crawler.add_xml_content(xml)` / `Crawler::from_xml(...)` |
| `$crawler->filter($css)` / `filterXPath($xp)` | `crawler.filter(css)` / `crawler.filter_xpath(xp)` |
| `$crawler->evaluate($xpath)` | `crawler.evaluate(xpath)` -> `EvalResult::Nodes` or `Scalars` |
| `$crawler->eq($i)` / `first()` / `last()` / `slice()` | `eq(i)` / `first()` / `last()` / `slice(offset, len)` |
| `$crawler->children($sel)` / `siblings()` / `ancestors()` | `children(sel)` / `siblings()` / `ancestors()` |
| `$crawler->nextAll()` / `previousAll()` | `next_all()` / `previous_all()` |
| `$crawler->matches($sel)` / `closest($sel)` | `matches(sel)` / `closest(sel)` |
| `$crawler->text($default, $norm)` / `innerText($norm)` | `text(norm)` / `text_or(default, norm)` / `inner_text(norm)` |
| `$crawler->html($default)` / `outerHtml()` | `html()` / `html_or(default)` / `outer_html()` |
| `$crawler->attr($name, $default)` / `nodeName()` | `attr(name)` / `attr_or(name, default)` / `node_name()` |
| `$crawler->extract($attrs)` | `extract(&attrs)` / `extract_single(attr)` |
| `$crawler->selectLink($v)` / `link()` / `links()` | `select_link(v)` / `link("get")` / `links()` |
| `$crawler->selectImage($v)` / `image()` / `images()` | `select_image(v)` / `image()` / `images()` |
| `$crawler->selectButton($v)` / `form($vals, $method)` | `select_button(v)` / `form(vals, method)` |
| `$form->getValues()` / `getPhpValues()` | `form.values()` / `form.php_values()` |
| `$form->getFiles()` / `getPhpFiles()` | `form.files()` / `form.php_files()` |
| `$field->selectByText($text)` / `tick()` / `untick()` | `choice.select_by_text(text)` / `tick()` / `untick()` |
| `UriResolver::resolve($uri, $baseUri)` | `UriResolver::resolve(uri, base_uri)` |
| `Crawler::xpathLiteral($s)` | `Crawler::xpath_literal(s)` |
| `Test\Constraint\CrawlerSelector*` | `selector_exists`, `selector_count`, `selector_text_same`, etc. (and `TestResponseExt::assert_selector_*`) |

## Idiomatic Rust differences

All 36 abilities in `parity.toml` match PHP's behaviour and pass the 234 shared PHP conformance fixtures. A few API surfaces follow Rust idioms instead of PHP's mutable globals or libxml bindings:

- **Typed errors instead of exceptions:** Every fallible method returns `Result<T, Error>` where `Error` is a `#[non_exhaustive]` enum rather than throwing `InvalidArgumentException` or `LogicException`.
- **Immutable arena DOM instead of `\DOMDocument`:** Nodes are referenced by lightweight `NodeId` handles inside a shared `Arc<Document>`. You can attach nodes from the same `Arc<Document>` with `add_node` / `add_nodes`; cross-document attachment returns `Error::CrossDocumentNode`.
- **Typed `Limits` instead of `LIBXML_*` flags:** `add_xml_content` never exposes raw libxml bitflags. DTDs and external entities are always rejected, and size/node/depth/step bounds live on `Limits`.
- **Per-converter cache capacity:** Instead of mutating a static `CssSelectorConverter::$maxCachedItems`, configure capacity per instance with `CssSelectorConverter::with_cache_capacity`.
- **RAII temporary upload cleanup:** `FileFormField::upload` removes its temporary file copy automatically when the `UploadedFile` drops rather than registering a global process shutdown hook.

## Migration traps

- **`extract` return type:** In PHP, `extract(['href'])` flattens a single attribute to `list<string>` while multi-attribute calls return `list<list<string>>`. In Rust, use `extract_single("href")` for `Vec<String>` and `extract(&["_name", "href"])` for `Vec<Vec<String>>`.
- **Default values on `text()`, `html()`, `attr()`:** Rust splits the fallible methods (`text(true) -> Result<String>`) from the fallback helpers (`text_or("default", true) -> String`).
- **`|item` CSS selector:** As in `symfony/css-selector` v8.2.1, a bare leading `|` without a prefix or `*` is a syntax error (`Error::CssSyntax`).
