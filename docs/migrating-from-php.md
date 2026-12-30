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
| `$crawler->addContent($content, $type)` with bytes that are not UTF-8 | `crawler.add_content_bytes(bytes, content_type)` / `Crawler::from_bytes(bytes, content_type, uri, base_href)` |
| `$crawler->addHtmlContent($content, $charset)` | `crawler.add_html_content(content, charset)` / `add_html_bytes(bytes, charset)` |
| `$crawler->addXmlContent($xml)` | `crawler.add_xml_content(xml)` / `Crawler::from_xml(...)`, and `add_xml_bytes(bytes)` for bytes in another encoding |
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

## Deliberate differences

31 of the 36 abilities in `parity.toml` match PHP's behaviour across the 342 shared PHP conformance fixtures. Five differ on purpose, each with the reason in `parity.toml` and a test that shows the port's answer:

- **HTML:** PHP's parser (lexbor) drops what follows some void tags inside SVG or MathML, and rebuilds an open formatting element inside a following `<textarea>`. The port keeps the WHATWG result. See [Selectors and XPath](selectors-and-xpath.md#filtering-with-css-and-xpath). The charsets are found as PHP finds them, but the bytes are decoded with the encodings of the Encoding Standard: PHP's parser has no characters for the second half of Shift_JIS (lead bytes `E1` to `FB`: the rarer kanji and the vendor rows) and answers `U+FFFD` for them, and reads the `replacement` encoding as an empty document where the port keeps its single `U+FFFD`.
- **XML:** malformed XML, a DTD and an undeclared namespace prefix are `Error::XmlParse`, where PHP answers with an empty crawler, reads the DTD, or keeps the name without a namespace. XML bytes are decoded from a byte order mark or from the encoding the declaration names; an encoding that only libxml2 knows, such as `UTF-7`, is `Error::XmlParse` too, and the CJK encodings are read with the tables of the Encoding Standard, where PHP refuses some byte sequences and reads others. See [Troubleshooting](troubleshooting.md).
- **XPath:** an expression libxml2 cannot evaluate is `Error::XPathSyntax` where PHP warns and answers `false`. libxml2 also reads some malformed expressions silently and refuses some well-formed ones; the port follows XPath 1.0 in both directions. See [Selectors and XPath](selectors-and-xpath.md#where-libxml2-departs-from-xpath-10).
- **`extract`:** an attribute of a text node gives an empty string, where PHP stops with a fatal error.
- **Forms:** `set_values` takes a list for a field with several values, and `php_values`/`php_files` return a map keyed by name where PHP returns a list. See [Forms and links](forms-and-links.md#flat-values-vs-php-bracket-expansion).

## Idiomatic Rust differences

A few API surfaces follow Rust idioms instead of PHP's mutable globals or libxml bindings:

- **Typed errors instead of exceptions:** Every fallible method returns `Result<T, Error>` where `Error` is a `#[non_exhaustive]` enum rather than throwing `InvalidArgumentException` or `LogicException`.
- **Immutable arena DOM instead of `\DOMDocument`:** Nodes are referenced by lightweight `NodeId` handles inside a shared `Arc<Document>`. You can attach nodes from the same `Arc<Document>` with `add_node` / `add_nodes`; cross-document attachment returns `Error::CrossDocumentNode`.
- **Typed `Limits` instead of `LIBXML_*` flags:** `add_xml_content` never exposes raw libxml bitflags. DTDs and external entities are always rejected, and size/node/depth/step bounds live on `Limits`.
- **Per-converter cache capacity:** Instead of mutating a static `CssSelectorConverter::$maxCachedItems`, configure capacity per instance with `CssSelectorConverter::with_cache_capacity`.
- **RAII temporary upload cleanup:** `FileFormField::upload` removes its temporary file copy automatically when the `UploadedFile` drops rather than registering a global process shutdown hook.

## Migration traps

- **`extract` return type:** In PHP, `extract(['href'])` flattens a single attribute to `list<string>` while multi-attribute calls return `list<list<string>>`. In Rust, use `extract_single("href")` for `Vec<String>` and `extract(&["_name", "href"])` for `Vec<Vec<String>>`.
- **Default values on `text()`, `html()`, `attr()`:** Rust splits the fallible methods (`text(true) -> Result<String>`) from the fallback helpers (`text_or("default", true) -> String`).
- **`|item` CSS selector:** As in `symfony/css-selector` v8.2.1, a bare leading `|` without a prefix or `*` is a syntax error (`Error::CssSyntax`).

## XML diagnostics in 0.3

Namespace errors and duplicate XML attributes now use the same wording in Go and Rust.
For example, `<a b="1" b="2"/>` gives `XML parse error: duplicate attribute 'b' at 1:10`.
Match `Error::XmlParse` instead of comparing the message.
