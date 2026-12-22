//! URI resolution matching `Symfony\Component\DomCrawler\UriResolver` (v8.2.1, MIT).
//!
//! Ported from `symfony/dom-crawler` v8.2.1 (`UriResolver.php` and `AbstractUriElement.php`). The
//! resolver asks PHP's `parse_url()` two questions: has this string a scheme, and what is the path
//! of this one. PHP answers with rules of its own, which [`php_parse_url`] follows.

use crate::error::{Error, Result};

/// Resolves relative, fragment, query, and protocol-relative URIs against a base URI.
///
/// Mirrors `Symfony\Component\DomCrawler\UriResolver`.
#[derive(Debug, Clone, Copy)]
pub struct UriResolver;

impl UriResolver {
    /// Resolves `uri` according to `base_uri`.
    ///
    /// Mirrors `UriResolver::resolve($uri, $baseUri)`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RelativeUriWithoutBase`] if `uri` is relative and `base_uri` is `None`.
    pub fn resolve(uri: &str, base_uri: Option<&str>) -> Result<String> {
        let uri = trim_php_whitespace(uri);

        // Absolute URL? `null !== parse_url($uri (or $uri.'#'), PHP_URL_SCHEME)`: a scheme before
        // any `?` or `#`, or a string `parse_url()` gives up on, which returns `false`.
        if !matches!(
            php_parse_url(&probe_with_fragment(uri)),
            Some(PhpUrl { scheme: None, .. })
        ) {
            return Ok(uri.to_owned());
        }

        let Some(base_uri) = base_uri else {
            return Err(Error::RelativeUriWithoutBase(
                "The URI is relative, so you must define its base URI passing an absolute URL.".to_owned(),
            ));
        };

        // Empty URI -> base URI without fragment
        if uri.is_empty() {
            return Ok(cleanup_anchor(base_uri).to_owned());
        }

        // Fragment-only URI
        if uri.starts_with('#') {
            return Ok(format!("{}{}", cleanup_anchor(base_uri), uri));
        }

        let base_cleaned = cleanup_uri(base_uri);

        // Query-only URI
        if uri.starts_with('?') {
            return Ok(format!("{base_cleaned}{uri}"));
        }

        // Protocol-relative URI (//host/...). `preg_replace('#^([^/]*)//.*$#', '$1', ...)`: the text
        // before the first `//` that has no `/` before it. `.` matches no newline, so a newline in
        // the rest leaves the base as it is.
        if uri.starts_with("//") {
            let prefix = preg_before_double_slash(base_cleaned);
            return Ok(format!("{prefix}{uri}"));
        }

        // The authority of the base: `preg_replace('#^(.*?//[^/]*)(?:\/.*)?$#', '$1', ...)`, and
        // `substr($baseUri, strlen(...))`: what follows it in the base URI when the pattern matched,
        // otherwise what the cleanup removed from its end.
        let (base_origin, base_tail) = split_authority(base_uri, base_cleaned);

        let split_pos = uri.find(['?', '#']).unwrap_or(uri.len());
        let (uri_path, query_and_fragment) = uri.split_at(split_pos);

        let path = if uri_path.starts_with('/') {
            // absolute path
            canonicalize_path(uri_path)
        } else {
            // relative path: `parse_url(substr($baseUri, strlen($baseUriCleaned)), PHP_URL_PATH) ?? ''`.
            // `false` also serves as no path: the component is not in strict mode, so PHP coerces it.
            let base_path = php_parse_url(base_tail)
                .and_then(|url| url.path)
                .unwrap_or_default();
            let dir = match base_path.rfind('/') {
                Some(idx) => &base_path[..idx],
                None => "",
            };
            canonicalize_path(&format!("{dir}/{uri_path}"))
        };

        let sep = if path.is_empty() || !path.starts_with('/') {
            "/"
        } else {
            ""
        };

        Ok(format!("{base_origin}{sep}{path}{query_and_fragment}"))
    }
}

/// Whether a URI looks absolute to `AbstractUriElement::__construct`: PHP's `parse_url()` finds a
/// scheme before any `?` or `#`. A string PHP cannot parse at all counts as relative there.
pub(crate) fn has_url_scheme(uri: &str) -> bool {
    php_parse_url(&probe_with_fragment(uri)).is_some_and(|url| url.scheme.is_some())
}

/// Symfony's probe for `UriResolver::resolve()` and `AbstractUriElement::__construct()`:
/// `parse_url(str_contains($uri, '?') || str_contains($uri, '#') ? $uri : $uri.'#', ...)`.
fn probe_with_fragment(uri: &str) -> String {
    if uri.find(['?', '#']).is_some() {
        uri.to_owned()
    } else {
        format!("{uri}#")
    }
}

/// What PHP's `parse_url()` reads in a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PhpUrl<'a> {
    /// The scheme, without the colon.
    pub scheme: Option<&'a str>,
    /// The path, with control bytes replaced by `_`; `None` when PHP finds no path.
    pub path: Option<String>,
}

/// PHP's `parse_url()`: `None` is its `false`, for a string it refuses as a URL.
///
/// A scheme is a `:` that is not the first byte, whose left side holds only letters, digits, `+`,
/// `-` and `.`, and that is not followed by a port-like rest (`host:8080/x` has a host, not a
/// scheme). What follows decides between no scheme and `false`: an empty host, a port that is not
/// a number up to 65535, or nothing but a colon.
pub(crate) fn php_parse_url(input: &str) -> Option<PhpUrl<'_>> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Step {
        Port(usize),
        Host,
        Path,
    }

    let b = input.as_bytes();
    let ue = b.len();
    let mut s = 0usize;
    let mut scheme = None;
    let strcspn_qh = |from: usize| {
        b[from..]
            .iter()
            .position(|c| *c == b'?' || *c == b'#')
            .map_or(ue, |pos| from + pos)
    };
    let strcspn_slash_qh = |from: usize| {
        b[from..]
            .iter()
            .position(|c| matches!(c, b'/' | b'?' | b'#'))
            .map_or(ue, |pos| from + pos)
    };
    let two_slashes = |at: usize| at + 1 < ue && b[at] == b'/' && b[at + 1] == b'/';

    let mut step = match b.iter().position(|c| *c == b':') {
        Some(e) if e > 0 && !b[..e].iter().all(|c| is_scheme_char(*c)) => {
            if e + 1 < ue && e < strcspn_qh(s) {
                Step::Port(e)
            } else if two_slashes(s) {
                s += 2;
                Step::Host
            } else {
                Step::Path
            }
        }
        Some(e) if e > 0 => {
            if e + 1 == ue {
                // only the scheme is there
                return Some(PhpUrl {
                    scheme: Some(&input[s..e]),
                    path: None,
                });
            }
            let digits = b[e + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            let port_end = e + 1 + digits;
            if b[e + 1] != b'/' && (port_end == ue || b[port_end] == b'/') && port_end - e < 7 {
                // what follows the colon looks like a port, so the left side is a host, not a scheme
                Step::Port(e)
            } else if b[e + 1] == b'/' && e + 2 < ue && b[e + 2] == b'/' {
                scheme = Some(&input[s..e]);
                s = e + 3;
                if scheme.is_some_and(|s| s.eq_ignore_ascii_case("file")) && e + 3 < ue && b[e + 3] == b'/' {
                    // file:///c:/dir/file: a Windows drive letter
                    if e + 5 < ue && b[e + 5] == b':' {
                        s = e + 4;
                    }
                    Step::Path
                } else {
                    Step::Host
                }
            } else {
                scheme = Some(&input[s..e]);
                s = e + 1;
                Step::Path
            }
        }
        Some(0) => Step::Port(0),
        Some(_) => Step::Path,
        None => {
            if two_slashes(s) {
                s += 2;
                Step::Host
            } else {
                Step::Path
            }
        }
    };

    if let Step::Port(e) = step {
        let port_start = e + 1;
        let mut port_end = port_start;
        while port_end < ue && port_end - port_start < 6 && b[port_end].is_ascii_digit() {
            port_end += 1;
        }
        if port_end - port_start > 0 && port_end - port_start < 6 && (port_end == ue || b[port_end] == b'/') {
            if !is_port(&b[port_start..port_end]) {
                return None;
            }
            if two_slashes(s) {
                s += 2;
            }
            step = Step::Host;
        } else if port_start == port_end && port_end == ue {
            return None;
        } else if two_slashes(s) {
            s += 2;
            step = Step::Host;
        } else {
            step = Step::Path;
        }
    }

    if step == Step::Host {
        let e = strcspn_slash_qh(s);
        // A `user@` or `user:password@` part is not the host.
        if let Some(at) = (s..e).rev().find(|&i| b[i] == b'@') {
            s = at + 1;
        }
        // The host ends before its port, except between brackets.
        let bracketed = s < ue && b[s] == b'[' && e > 0 && b[e - 1] == b']';
        let host_end = match if bracketed {
            None
        } else {
            (s..e).rev().find(|&i| b[i] == b':')
        } {
            Some(colon) => {
                let port_start = colon + 1;
                if e - port_start > 5 || (e > port_start && !is_port(&b[port_start..e])) {
                    return None;
                }
                colon
            }
            None => e,
        };
        if host_end < s || host_end - s < 1 {
            return None;
        }
        if e == ue {
            return Some(PhpUrl { scheme, path: None });
        }
        s = e;
    }

    // The path ends before the fragment and the query.
    let mut e = ue;
    if let Some(hash) = b[s..].iter().position(|c| *c == b'#') {
        e = s + hash;
    }
    if let Some(question) = b[s..e].iter().position(|c| *c == b'?') {
        e = s + question;
    }
    let path = (s < e || s == ue).then(|| replace_control_bytes(&input[s..e]));
    Some(PhpUrl { scheme, path })
}

fn is_scheme_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')
}

/// Whether PHP's `strtol()` reads a port of `0..=65535` in `bytes`.
fn is_port(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r') {
        i += 1;
    }
    let negative = i < bytes.len() && bytes[i] == b'-';
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let digits_start = i;
    let mut value: u64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        value = value * 10 + u64::from(bytes[i] - b'0');
        i += 1;
    }
    i > digits_start && value <= 65_535 && (!negative || value == 0)
}

/// PHP's `php_replace_controlchars()`: every ASCII control byte becomes `_`.
fn replace_control_bytes(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii_control() { '_' } else { c })
        .collect()
}

/// Checks whether a base URI is considered absolute by `AbstractUriElement::__construct`
/// (`http` or `file` prefix, case-insensitive).
pub(crate) fn is_absolute_base_uri(base_uri: Option<&str>) -> bool {
    let Some(base) = base_uri else {
        return false;
    };
    let prefix = base.as_bytes().chunks(4).next().unwrap_or_default();
    prefix.eq_ignore_ascii_case(b"http") || prefix.eq_ignore_ascii_case(b"file")
}

/// Validates that a relative URI element has an absolute base URI, mirroring the
/// `AbstractUriElement` constructor, whose name the message carries whatever the element is.
pub(crate) fn validate_element_base_uri(raw_uri: &str, current_uri: Option<&str>) -> Result<()> {
    if !has_url_scheme(trim_php_whitespace(raw_uri)) && !is_absolute_base_uri(current_uri) {
        return Err(Error::RelativeUriWithoutBase(format!(
            "The URL of the element is relative, so you must define its base URI passing an absolute URL to the constructor of the \"Symfony\\Component\\DomCrawler\\AbstractUriElement\" class (\"{}\" was passed).",
            current_uri.unwrap_or("")
        )));
    }
    Ok(())
}

/// PHP `trim()` strips ASCII space, tab, LF, CR, NUL, and vertical tab (`\x0B`).
pub(crate) fn trim_php_whitespace(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'))
}

fn cleanup_anchor(uri: &str) -> &str {
    match uri.find('#') {
        Some(pos) => &uri[..pos],
        None => uri,
    }
}

fn cleanup_query(uri: &str) -> &str {
    match uri.find('?') {
        Some(pos) => &uri[..pos],
        None => uri,
    }
}

fn cleanup_uri(uri: &str) -> &str {
    cleanup_query(cleanup_anchor(uri))
}

/// `preg_replace('#^([^/]*)//.*$#', '$1', $base)`: the text before the first `//` that has no `/`
/// before it. `.` matches no newline, so a newline in the rest leaves the base as it is. A final
/// newline is outside the match (`$` also matches in front of it) and stays.
fn preg_before_double_slash(base: &str) -> String {
    let bytes = base.as_bytes();
    let Some(pos) = base.find("//").filter(|pos| !base[..*pos].contains('/')) else {
        return base.to_owned();
    };
    let last = bytes.len().saturating_sub(1);
    if pos + 2 <= last && bytes[pos + 2..last].contains(&b'\n') {
        return base.to_owned();
    }
    let mut prefix = base[..pos].to_owned();
    if pos + 2 < bytes.len() && bytes[last] == b'\n' {
        prefix.push('\n');
    }
    prefix
}

/// `preg_replace('#^(.*?//[^/]*)(?:\/.*)?$#', '$1', $base)` on a base URI: its authority, up to and
/// including the first `//` and the host after it. `.*?` crosses no newline, so a newline before the
/// `//` leaves the base as it is; `(?:\/.*)?` is a `/…` tail without a newline, a final one excepted.
/// That final newline is outside the match and stays. Returns the replacement and the rest of
/// `base_uri` after it, which is `substr($baseUri, strlen($replacement))` when nothing was left over.
fn split_authority<'a>(base_uri: &'a str, base_cleaned: &str) -> (String, &'a str) {
    let bytes = base_cleaned.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = base_cleaned[from..].find("//") {
        let slashes = from + rel;
        if base_cleaned[..slashes].contains('\n') {
            break;
        }
        let authority_end = base_cleaned[slashes + 2..]
            .find('/')
            .map_or(base_cleaned.len(), |rel| slashes + 2 + rel);
        let tail = &bytes[authority_end..];
        if tail.is_empty() || (tail[0] == b'/' && !tail[..tail.len() - 1].contains(&b'\n')) {
            let mut authority = base_cleaned[..authority_end].to_owned();
            if authority_end < bytes.len() && bytes[bytes.len() - 1] == b'\n' {
                authority.push('\n');
            }
            return (authority, &base_uri[authority_end..]);
        }
        from = slashes + 2;
    }
    (base_cleaned.to_owned(), &base_uri[base_cleaned.len()..])
}

/// Canonicalizes a URI path according to RFC 3986 section 5.2.4, matching `UriResolver::canonicalizePath`.
fn canonicalize_path(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return path.to_owned();
    }

    let owned;
    let path = if path.ends_with("/.") || path.ends_with("/..") {
        owned = format!("{path}/");
        owned.as_str()
    } else {
        path
    };

    let mut output: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment == ".." {
            if output.len() > 1 {
                output.pop();
            }
        } else if segment != "." {
            output.push(segment);
        }
    }

    output.join("/")
}
