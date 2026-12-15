# Threat Model: `laravel-rust-dom-crawler`

This document records the trust boundaries, attacker capabilities, threats, and mitigations for
`laravel-rust-dom-crawler-core` and `laravel-rust-dom-crawler`, a Rust port of `symfony/dom-crawler`
v8.2.1 and `symfony/css-selector` v8.2.1.

## Trust boundaries

1. **Untrusted HTML and XML documents** passed to `Crawler::from_html`, `Crawler::from_xml`,
   `Crawler::from_content`, `add_html_content`, `add_xml_content`, `add_content`, or crawled from
   HTTP responses in the Laravel adapter. Attackers may supply malformed markup, XML External Entity
   (XXE) declarations, Billion Laughs DTD entity expansion payloads, multi-megabyte documents, or
   deeply nested element trees designed to exhaust memory or call stacks.
2. **Untrusted CSS selectors and XPath expressions** passed to `CssSelectorConverter::to_xpath`,
   `Crawler::filter`, `Crawler::filter_xpath`, `Crawler::evaluate`, `Crawler::matches`,
   `Crawler::closest`, or `Crawler::children`. Attackers may supply deeply nested `:is()`/`:where()`/
   `:has()` chains, hundreds of chained combinators, pathological XPath predicates, or inputs aimed
   at catastrophic backtracking (ReDoS).
3. **Untrusted URIs and HTML `<base href>` values** resolved through `UriResolver::resolve`,
   `Link::uri`, `Image::uri`, and `Form::uri`. Attackers may supply `javascript:`/`data:` schemes,
   path-traversal dot segments, or protocol-relative references targeting unexpected origins.
4. **Untrusted form field names and file paths** processed by `Form`, `FormFieldRegistry`, and
   `FileFormField`. Deeply nested bracket paths (`a[b][c]...`) or arbitrary filesystem paths could
   trigger excessive allocation or unintended file disclosure if an application passes user-controlled
   paths into `FileFormField::upload`.

## Threats and mitigations

### T1: XML External Entity (XXE) and DTD expansion ("Billion Laughs")

- **Threat:** An XML payload includes `<!DOCTYPE ...>` with external entity references (`SYSTEM
  "file:///..."`, `SYSTEM "https://..."`) or recursive internal entity expansion.
- **Mitigation:**
  - `roxmltree` parses XML with `ParsingOptions { allow_dtd: false, entity_resolver: None,
    nodes_limit }`. Any `<!DOCTYPE ...>` declaration is rejected before entity resolution can occur.
  - The crate never performs network I/O during parsing or querying.

### T2: Memory and stack exhaustion from untrusted documents

- **Threat:** Adversarially large HTML/XML payloads, documents with millions of nodes, or trees
  nested thousands of levels deep cause OOM or stack overflow (including during `Drop`).
- **Mitigation:**
  - `Limits::max_document_bytes` (default 16 MiB) rejects oversized HTML/XML inputs before parsing.
  - `Limits::max_nodes` (default 200,000) bounds total allocated DOM nodes in both the HTML5
    `TreeSink` and `roxmltree`.
  - `Limits::max_nesting_depth` (default 256) is enforced iteratively on the parsed tree (and during
    XML/HTML tree construction).
  - DOM nodes live in a flat `Vec<NodeData>` arena inside `Arc<Document>`. Dropping a document is
    strictly iterative (`O(N)` with constant stack space) and cannot overflow the stack.

### T3: CSS selector and XPath complexity DoS / ReDoS

- **Threat:** Crafted CSS selectors or XPath expressions trigger exponential backtracking, stack
  overflow, or super-linear DOM scans.
- **Mitigation:**
  - Both the CSS tokenizer/parser and the XPath 1.0 lexer/parser are hand-written linear-time
    scanners with zero backtracking regular expressions.
  - `Limits::max_selector_bytes` (default 16 KiB), `Limits::max_selector_parts` (default 512,
    matching Symfony), and `Limits::max_selector_nesting` (default 16, matching Symfony's `:has()`
    and `:is()`/`:where()` limits) bound selector parsing and translation.
  - `Limits::max_xpath_bytes` (default 64 KiB), `Limits::max_xpath_depth` (default 64), and
    `Limits::max_xpath_steps` (default 1,000,000 node-evaluation steps) bound XPath parsing and
    evaluation so adversarial queries fail cleanly with `Error::LimitExceeded`.
  - The `CssSelectorConverter` LRU cache has a fixed upper bound (default 1,024 entries).

### T4: Form bracket nesting and upload path safety

- **Threat:** Deeply nested form field names (`a[b][c]...`) exhaust stack or memory; passing
  untrusted paths to `FileFormField::upload` reads local files.
- **Mitigation:**
  - `FormFieldRegistry` parses bracket segments iteratively and caps bracket nesting depth (default
    64 levels).
  - `FileFormField::upload` is explicit and never triggered automatically by HTML parsing; `<input
    type="file" value="...">` attributes in HTML are ignored (matching browsers and Symfony).
  - Temporary files created by `FileFormField::upload` use unpredictable names and are cleaned up
    when dropped.

### T5: URI scheme confusion and SSRF when following links/forms

- **Threat:** Untrusted HTML contains `<a href="javascript:...">`, `<base href="http://169.254.169.254/">`,
  or `<form action="file:///etc/passwd">`.
- **Mitigation:**
  - `UriResolver::resolve` is a pure string resolver matching Symfony's RFC 3986 resolution rules
    and never opens network connections.
  - Path canonicalization clamps `..` segments at root so relative traversal cannot climb above `/`.
  - Applications that follow resolved `Link`, `Image`, or `Form` URIs must validate allowed schemes
    (`http`/`https`) and hosts before issuing outbound requests.

### T6: Memory safety

- **Threat:** Undefined behaviour or panics on malformed UTF-8, slice boundaries, or empty node lists.
- **Mitigation:**
  - `#![forbid(unsafe_code)]`, `#![deny(clippy::unwrap_used)]`, and `#![deny(clippy::expect_used)]`
    apply across every crate in the workspace.
  - Fuzz targets under `fuzz/` exercise HTML parsing, XML parsing, CSS selector compilation, XPath
    evaluation, URI resolution, and form extraction with committed corpora.

## Residual responsibilities for applications

- Enforce HTTP body size limits before reading untrusted responses into memory.
- Validate schemes and host allowlists on URLs returned by `Link::uri()`, `Image::uri()`, and
  `Form::uri()` before fetching them with an HTTP client.
- Never pass untrusted user input directly as a filesystem path to `FileFormField::upload`.
