# Security

Trust boundaries, XML DTD rejection, configurable resource limits, and application responsibilities when crawling untrusted HTML, XML, and selectors.

## Threat model and vulnerability reporting

See the detailed threat analysis in [the threat model](../design/threat-model.md). To report a security issue privately, follow [the security policy](../SECURITY.md).

## What the package enforces

- **No XML external entities or DTDs:** XML documents are parsed with `roxmltree` using `allow_dtd = false` and `entity_resolver = None`. Every `<!DOCTYPE ...>` declaration (including internal entity definitions such as Billion Laughs) is rejected with `Error::XmlParse`.
- **No network I/O:** Parsing HTML/XML, resolving URIs, and evaluating selectors never open network sockets or fetch external resources.
- **Iterative arena DOM:** Nodes live in a flat `Vec` inside `Arc<Document>`, so dropping deeply nested documents runs iteratively with constant stack usage and cannot overflow the stack.
- **Linear-time lexers:** Both the CSS selector tokenizer/parser and the XPath 1.0 lexer/parser are hand-written scanners without backtracking regular expressions.
- **Memory safety:** Both crates enforce `#![forbid(unsafe_code)]`, `#![deny(clippy::unwrap_used)]`, and `#![deny(clippy::expect_used)]`. Five fuzz targets under `fuzz/` cover CSS compilation, HTML crawling, XML crawling, XPath evaluation, and URI resolution.

## Resource limits (`Limits`)

Every parser and evaluator enforces the bounds in `Limits`:

| Field | Default | Protects against |
| --- | --- | --- |
| `max_document_bytes` | 16 MiB | Unbounded HTML/XML memory allocation |
| `max_nodes` | 200,000 | Node-explosion documents |
| `max_nesting_depth` | 256 | Deeply nested HTML/XML trees |
| `max_selector_bytes` | 16 KiB | Oversized CSS selector inputs |
| `max_selector_parts` | 512 | Long selector chains (matches Symfony) |
| `max_selector_nesting` | 16 | Deeply nested `:is()`, `:where()`, `:has()` (matches Symfony) |
| `max_xpath_bytes` | 64 KiB | Oversized XPath expressions |
| `max_xpath_depth` | 64 | Deeply nested XPath predicates/parentheses |
| `max_xpath_steps` | 1,000,000 | Quadratic or adversarial XPath scans |
| `max_form_field_depth` | 64 | Deeply nested bracket paths (`a[b][c]...`) |

## What your application must still do

- **Bound HTTP response bodies:** Cap response body sizes at the HTTP client or server layer before buffering untrusted markup into memory.
- **Validate resolved URLs before fetching:** `UriResolver::resolve`, `Link::uri()`, `Image::uri()`, and `Form::uri()` resolve whatever scheme or host appears in the HTML (including `<base href>`, `javascript:`, `file:`, or private-network hosts). Always validate the scheme (`http`/`https`) and host allowlist before sending outbound requests.
- **Guard `FileFormField::upload` paths:** Never pass untrusted user input directly as a filesystem path to `FileFormField::upload`.
