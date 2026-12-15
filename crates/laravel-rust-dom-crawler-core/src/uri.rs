//! URI resolution matching `Symfony\Component\DomCrawler\UriResolver` (v8.2.1, MIT).
//!
//! Ported from `symfony/dom-crawler` v8.2.1 (`UriResolver.php` and `AbstractUriElement.php`).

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

        // Absolute URL? Check for scheme before any `?` or `#`.
        if has_url_scheme(uri) {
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

        // Protocol-relative URI (//host/...)
        if uri.starts_with("//") {
            let scheme_prefix = if let Some(pos) = base_cleaned.find("//") {
                if !base_cleaned[..pos].contains('/') {
                    &base_cleaned[..pos]
                } else {
                    base_cleaned
                }
            } else {
                base_cleaned
            };
            return Ok(format!("{scheme_prefix}{uri}"));
        }

        // Extract origin (`scheme://authority`) from base_cleaned
        let base_origin = extract_origin(base_cleaned);

        let split_pos = uri.find(['?', '#']).unwrap_or(uri.len());
        let (uri_path, query_and_fragment) = uri.split_at(split_pos);

        let path = if uri_path.starts_with('/') {
            canonicalize_path(uri_path)
        } else {
            let base_tail = base_uri.get(base_origin.len()..).unwrap_or("");
            let base_path = extract_path(base_tail);
            let dir = match base_path.rfind('/') {
                Some(idx) => &base_path[..idx],
                None => "",
            };
            let combined = format!("{dir}/{uri_path}");
            canonicalize_path(&combined)
        };

        let sep = if path.is_empty() || !path.starts_with('/') {
            "/"
        } else {
            ""
        };

        Ok(format!("{base_origin}{sep}{path}{query_and_fragment}"))
    }
}

/// Checks whether a URI has a valid RFC 3986 scheme before any `?` or `#`, matching PHP's
/// `parse_url(str_contains($uri, '?') || str_contains($uri, '#') ? $uri : $uri.'#', PHP_URL_SCHEME)`.
pub(crate) fn has_url_scheme(uri: &str) -> bool {
    let before_qf = match uri.find(['?', '#']) {
        Some(pos) => &uri[..pos],
        None => uri,
    };
    let Some(colon) = before_qf.find(':') else {
        return false;
    };
    if colon == 0 {
        return false;
    }
    let scheme = &before_qf[..colon];
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Checks whether a base URI is considered absolute by `AbstractUriElement::__construct`
/// (`http` or `file` prefix, case-insensitive).
pub(crate) fn is_absolute_base_uri(base_uri: Option<&str>) -> bool {
    let Some(base) = base_uri else {
        return false;
    };
    let prefix: String = base.chars().take(4).collect::<String>().to_ascii_lowercase();
    prefix == "http" || prefix == "file"
}

/// Validates that a relative URI element has an absolute base URI, mirroring `AbstractUriElement`.
pub(crate) fn validate_element_base_uri(
    raw_uri: &str,
    current_uri: Option<&str>,
    element_kind: &str,
) -> Result<()> {
    let element_uri_is_relative = !has_url_scheme(trim_php_whitespace(raw_uri));
    if element_uri_is_relative && !is_absolute_base_uri(current_uri) {
        return Err(Error::RelativeUriWithoutBase(format!(
            "The URL of the element is relative, so you must define its base URI passing an absolute URL to the constructor of the \"{element_kind}\" class (\"{}\" was passed).",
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

/// Mirrors `preg_replace('#^(.*?//[^/]*)(?:\/.*)?$#', '$1', $baseUriCleaned)`.
fn extract_origin(base_cleaned: &str) -> &str {
    let Some(ss) = base_cleaned.find("//") else {
        return base_cleaned;
    };
    let after_ss = ss + 2;
    match base_cleaned[after_ss..].find('/') {
        Some(rel) => &base_cleaned[..after_ss + rel],
        None => base_cleaned,
    }
}

/// Extracts the path portion from a URI tail (after origin), stopping at `?` or `#`.
fn extract_path(tail: &str) -> &str {
    let end = tail.find(['?', '#']).unwrap_or(tail.len());
    &tail[..end]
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
