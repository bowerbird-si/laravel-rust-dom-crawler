# Selectors and XPath

Compile CSS3/4 selectors to XPath 1.0 strings, filter HTML and XML trees, evaluate scalar XPath expressions, and resolve XML namespaces.

## Compiling CSS selectors to XPath

`CssSelectorConverter` compiles CSS selectors to the same XPath 1.0 strings produced by `symfony/css-selector` v8.2.1. Create an HTML converter (`CssSelectorConverter::html()`) for case-insensitive HTML tag and attribute names plus HTML pseudo-classes (`:checked`, `:disabled`, `:enabled`, `:link`, `:selected`, `:lang()`), or an XML converter (`CssSelectorConverter::xml()`) for case-sensitive XML names:

```rust
use laravel_rust_dom_crawler::{CssSelectorConverter, Error};

fn compile_examples() -> Result<(), Error> {
    let html = CssSelectorConverter::html();
    assert_eq!(
        html.to_xpath("ul.nav > li:nth-child(2n)")?,
        "descendant-or-self::ul[@class and contains(concat(' ', normalize-space(@class), ' '), ' nav ')]/*[(name() = 'li') and (position() >= 0 and (position()) mod 2 = 0)]"
    );
    assert_eq!(
        html.to_xpath_with_prefix("section:has(> h2)", "")?,
        "section[./h2[1]]"
    );

    let xml = CssSelectorConverter::xml();
    assert_eq!(xml.to_xpath("Item")?, "descendant-or-self::Item");
    Ok(())
}
```

Supported selectors include:

- Type, universal (`*`), class (`.card`), ID (`#main`), selector lists (`,`), namespaces (`ns|item`, `*|item`), comments, and CSS/Unicode escapes.
- Combinators: descendant (` `), child (`>`), direct adjacent (`+`), and general sibling (`~`).
- Attribute matchers: `[attr]`, `=`, `~=`, `|=`, `^=`, `$=`, `*=`, `!=`, and namespaced attributes.
- Structural pseudo-classes: `:root`, `:scope`, `:first-child`, `:last-child`, `:first-of-type`, `:last-of-type`, `:only-child`, `:only-of-type`, `:empty`.
- Functional and selector-list pseudo-classes: `:nth-child()`, `:nth-last-child()`, `:nth-of-type()`, `:nth-last-of-type()`, `:contains()`, `:lang()`, `:not()`, `:is()`, `:where()`, and `:has()` with relative combinators.

Each converter caches up to 1,024 compiled selectors in an internal LRU cache. Configure the capacity with `with_cache_capacity(n)` (or `0` to disable caching).

## Filtering with CSS and XPath

`Crawler::filter` compiles a CSS selector (in HTML or XML mode, matching how the document was loaded) and runs it against each selected node:

```rust
use laravel_rust_dom_crawler::{Crawler, Error};

fn filter_cards(html: &str) -> Result<Vec<String>, Error> {
    let crawler = Crawler::from_html(html, None, None)?;
    let titles = crawler
        .filter(".card")?
        .filter("p.title")?
        .each(|node, _| node.text(true).unwrap_or_default());
    Ok(titles)
}
```

`Crawler::filter_xpath` applies Symfony's fake-root relativization before evaluating the XPath expression. A child step such as `"p"` matches only `<p>` nodes already in the current selection, while `"//span"` or `".//span"` searches descendants of the current selection. Axes that escape the current selection (`parent::`, `ancestor::`, `following-sibling::`, `preceding-sibling::`) return an empty crawler.

HTML comes from `html5ever` and PHP's crawler from lexbor. The two trees differ where lexbor departs from the WHATWG algorithm: lexbor drops everything that follows `<area>`, `<base>`, `<basefont>`, `<col>`, `<frame>`, `<input>`, `<link>` or `<param>` inside SVG or MathML, and everything that follows `<isindex>`; and it rebuilds an open formatting element, such as an unclosed `<b>`, inside a `<textarea>` that follows it:

```html
<div><b>x</div><textarea>x</textarea>
```

PHP's crawler serializes this as `<div><b>x</b></div><textarea><b>x</b></textarea>`, the port as `<div><b>x</b></div><textarea>x</textarea>`.

## Evaluating scalar XPath expressions

Use `Crawler::evaluate` when an XPath expression returns numbers, strings, booleans, or raw node-sets without fake-root relativization:

```rust
use laravel_rust_dom_crawler::{Crawler, Error, EvalResult, ScalarValue};

fn count_items(html: &str) -> Result<f64, Error> {
    let crawler = Crawler::from_html(html, None, None)?;
    match crawler.evaluate("count(//li)")? {
        EvalResult::Scalars(values) => match values.first() {
            Some(ScalarValue::Number(n)) => Ok(*n),
            _ => Ok(0.0),
        },
        EvalResult::Nodes(_) => Ok(0.0),
        _ => Ok(0.0),
    }
}
```

Calling `evaluate` on an uninitialized crawler (no document loaded) returns `Err(Error::UninitializedCrawler)`.

### Where libxml2 departs from XPath 1.0

PHP evaluates XPath with libxml2, the port with its own XPath 1.0 engine. Both answer an expression that cannot be evaluated with an error: PHP warns and answers `false` or an empty crawler, the port returns `Error::XPathSyntax`. Three behaviours of libxml2 2.9.14 differ from the standard, and the port follows the standard:

- It reads a malformed expression silently: a function call without its `)` at the end is the call with no arguments (`string(` gives the document's text), a trailing `|` is ignored, and a step without a node test is empty (`///p` finds the `p`s). The port refuses the three with `Error::XPathSyntax`.
- It refuses an absolute path that starts with a non-ASCII name once that path is part of a larger expression: for a root `<é>`, `count(/é)` and `count(//p[/é])` answer `false`. The port evaluates them.
- It lists namespace nodes out of document order after a predicate on the context nodes: for `<div xmlns="urn:d"><p>t</p></div><p>u</p>`, `name(//p[1]/namespace::*[last()])` gives `xml`. The port gives the first node in document order, the default namespace.

## Traversing and extracting content

- Positional access: `eq(index)`, `first()`, `last()`, `slice(offset, length)` (supports negative offsets and lengths).
- Iteration and filtering: `each(|node, i| ...)`, `reduce(|node, i| ...)`.
- Tree navigation: `children(None)`, `children(Some(selector))`, `siblings()`, `next_all()`, `previous_all()`, `ancestors()`, `matches(selector)`, and `closest(selector)`.
- Content extraction: `text(normalize_ws)`, `text_or(default, normalize_ws)`, `inner_text(normalize_ws)`, `html()`, `html_or(default)`, `outer_html()`, `attr(name)`, `attr_or(name, default)`, `node_name()`, `extract(&["_name", "_text", "href"])`, and `extract_single("href")`.

## XML namespaces

When an XML document declares only a default namespace (`xmlns="..."` with no `xmlns:prefix`), `add_xml_content` strips the default namespace so unqualified XPath expressions like `//entry/title` match directly, matching `symfony/dom-crawler`.

When multiple namespaces are declared, default-namespaced elements can be queried using the default prefix (`default:` by default, customizable via `set_default_namespace_prefix`), or you can bind any prefix with `register_namespace`:

```rust
use laravel_rust_dom_crawler::{Crawler, Error};

fn read_feed_creator(xml: &str) -> Result<String, Error> {
    let mut crawler = Crawler::from_xml(xml, None, None)?;
    crawler.register_namespace("meta", "https://example.com/ns/dc");
    crawler.filter_xpath("//default:entry/meta:creator")?.text(true)
}
```

Querying an unregistered prefix returns `Err(Error::UnknownNamespacePrefix(prefix))`.
