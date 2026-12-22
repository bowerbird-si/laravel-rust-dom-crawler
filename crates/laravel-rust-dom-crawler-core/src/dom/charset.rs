//! Reading bytes as text the way PHP's crawler does: the charsets `Crawler::addContent()` and
//! `addHtmlContent()` give their HTML parser, and the ones `DOMDocument::loadXML()` gives libxml2.

use std::borrow::Cow;
use std::ops::Range;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};

use crate::error::{Error, Result};

const UTF_8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const UTF_16LE_BOM: [u8; 2] = [0xFF, 0xFE];
const UTF_16BE_BOM: [u8; 2] = [0xFE, 0xFF];
/// How far the HTML encoding sniffing algorithm looks for a `<meta charset>`.
const PRESCAN_BYTES: usize = 1024;

/// The encoding a charset name names; blanks around it do not count.
fn encoding_of(charset: &str) -> Option<&'static Encoding> {
    Encoding::for_label(charset.trim().as_bytes())
}

fn is_utf_16(encoding: &'static Encoding) -> bool {
    matches!(encoding.name(), "UTF-16LE" | "UTF-16BE")
}

/// What `Crawler::addContent()` makes of these bytes: the charset it settles on, and the bytes
/// with the label of the first `<meta … charset=…>` replaced by that charset, as its
/// `preg_replace_callback()` leaves them.
///
/// The charset is `UTF-8` when the bytes are valid UTF-8 and `ISO-8859-1` otherwise, and the
/// label of the first `<meta … charset=…>` in its place when PHP keeps that label.
pub(crate) fn content_charset(bytes: &[u8]) -> (Cow<'static, str>, Cow<'_, [u8]>) {
    let charset = if std::str::from_utf8(bytes).is_ok() {
        Cow::Borrowed("UTF-8")
    } else {
        Cow::Borrowed("ISO-8859-1")
    };
    let Some(label_range) = meta_charset_range(bytes) else {
        return (charset, Cow::Borrowed(bytes));
    };
    // The label is ASCII, so it is always valid UTF-8.
    let label = String::from_utf8_lossy(&bytes[label_range.clone()]).into_owned();
    // PHP keeps a label once writing the ASCII text `charset=` through its encoding changes
    // nothing in it, which never holds for UTF-16, nor for an encoding that does not keep
    // ASCII. A label no decoder here knows makes [`decode_html`] sniff, as PHP's parser does
    // once it refuses the label.
    if matches!(encoding_of(&label), Some(encoding) if is_utf_16(encoding)) || !keeps_ascii(&label) {
        let mut content = bytes.to_vec();
        content.splice(label_range, charset.bytes());
        return (charset, Cow::Owned(content));
    }
    (Cow::Owned(label), Cow::Borrowed(bytes))
}

/// Whether the name of an encoding no decoder here knows keeps ASCII bytes as they are, as far as
/// the name tells. PHP's encodings that do not are UTF-16, UTF-32, UTF-7, UCS-2 and UCS-4, the
/// EBCDIC code pages, and a few of mbstring's that are not character encodings at all.
fn keeps_ascii(label: &str) -> bool {
    let name: String = label
        .bytes()
        .filter(|byte| !matches!(byte, b'-' | b'_'))
        .map(|byte| char::from(byte.to_ascii_lowercase()))
        .collect();
    const NOT_KEEPING_ASCII: [&str; 23] = [
        "utf7",
        "utf16",
        "utf32",
        "ucs2",
        "ucs4",
        "ebcdic",
        "cp037",
        "cp500",
        "cp1026",
        "cp1047",
        "cp1140",
        "ibm037",
        "ibm500",
        "ibm1026",
        "ibm1047",
        "ibm1140",
        "base64",
        "quotedprintable",
        "uuencode",
        "byte2be",
        "byte2le",
        "byte4be",
        "byte4le",
    ];
    !NOT_KEEPING_ASCII.iter().any(|prefix| name.starts_with(prefix))
}

/// Decodes HTML bytes for `addHtmlContent($content, $charset)`: an encoding the parser knows
/// decodes the bytes as they are, a byte order mark included, and any other name makes the parser
/// sniff the bytes.
pub(crate) fn decode_html<'a>(bytes: &'a [u8], charset: &str) -> Cow<'a, str> {
    match encoding_of(charset) {
        Some(encoding) => decode_lossy(encoding, bytes),
        None => sniff_html(bytes),
    }
}

fn decode_lossy<'a>(encoding: &'static Encoding, bytes: &'a [u8]) -> Cow<'a, str> {
    encoding.decode_without_bom_handling(bytes).0
}

/// The HTML encoding sniffing algorithm as PHP's parser runs it once it is given no charset it
/// knows: a byte order mark, else the first `<meta charset>` among the first [`PRESCAN_BYTES`]
/// bytes, else UTF-8.
fn sniff_html<'a>(bytes: &'a [u8]) -> Cow<'a, str> {
    if let Some(rest) = bytes.strip_prefix(UTF_8_BOM.as_slice()) {
        return String::from_utf8_lossy(rest);
    }
    if let Some(rest) = bytes.strip_prefix(UTF_16LE_BOM.as_slice()) {
        return decode_lossy(UTF_16LE, rest);
    }
    if let Some(rest) = bytes.strip_prefix(UTF_16BE_BOM.as_slice()) {
        return decode_lossy(UTF_16BE, rest);
    }
    let head = &bytes[..bytes.len().min(PRESCAN_BYTES)];
    match prescan_meta_charset(head).as_deref().and_then(encoding_of) {
        Some(encoding) => decode_lossy(encoding, bytes),
        None => String::from_utf8_lossy(bytes),
    }
}

/// Where the first `<meta … charset=…>` in `content` has its label: what PHP finds with
/// `/(<meta[^>]+charset *= *["\']?)([a-zA-Z\-0-9_:.]+)/i`, wherever it stands, also inside a tag
/// the HTML parser would not treat as `<meta>`.
fn meta_charset_range(bytes: &[u8]) -> Option<Range<usize>> {
    let mut from = 0;
    while let Some(start) = find_ci(bytes, from, b"<meta") {
        if let Some(label) = meta_charset(bytes, start + "<meta".len()) {
            return Some(label);
        }
        from = start + 1;
    }
    None
}

/// The charset of the first `<meta … charset=…>` in `head`, past its comments: what the HTML
/// encoding sniffing algorithm finds.
fn prescan_meta_charset(head: &[u8]) -> Option<String> {
    let mut from = 0;
    while let Some(tag) = (from..head.len()).find(|&i| head[i] == b'<') {
        let after = &head[tag + 1..];
        if after.len() >= 4 && after[..3].eq_ignore_ascii_case(b"!--") {
            let end = find(head, tag + 4, b"-->")?;
            from = end + "-->".len();
        } else if after.len() >= 4 && after[..4].eq_ignore_ascii_case(b"meta") {
            let end = head[tag..]
                .iter()
                .position(|&byte| byte == b'>')
                .map_or(head.len(), |offset| tag + offset);
            // A `<meta>` without a `charset` is passed over; the first one with it counts, its
            // label known or not.
            if find_ci(head, tag + "<meta".len(), b"charset").is_some_and(|at| at < end) {
                return meta_charset(head, tag + "<meta".len())
                    .map(|label| String::from_utf8_lossy(&head[label]).into_owned());
            }
            from = tag + 1;
        } else {
            from = tag + 1;
        }
    }
    None
}

/// Where the pattern finds its label in the `<meta` tag whose name ends at `body`, if the tag
/// has one.
fn meta_charset(bytes: &[u8], body: usize) -> Option<Range<usize>> {
    let end = bytes[body..]
        .iter()
        .position(|&b| b == b'>')
        .map_or(bytes.len(), |offset| body + offset);
    let mut candidates = Vec::new();
    let mut at = body + 1;
    while let Some(found) = find_ci(bytes, at, b"charset").filter(|&found| found < end) {
        candidates.push(found);
        at = found + 1;
    }
    // `[^>]+` is greedy, so the last `charset` that the rest of the pattern follows wins.
    for &found in candidates.iter().rev() {
        let mut i = found + "charset".len();
        i = skip_spaces(bytes, i, end);
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i = skip_spaces(bytes, i + 1, end);
        if matches!(bytes.get(i), Some(b'"' | b'\'')) {
            i += 1;
        }
        let token_start = i;
        while i < end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':' | b'.')) {
            i += 1;
        }
        if i > token_start {
            return Some(token_start..i);
        }
    }
    None
}

/// Where `needle` (ASCII) next occurs in `bytes[from..]`, ignoring case.
fn find_ci(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    (from..bytes.len().saturating_sub(needle.len() - 1))
        .find(|&i| bytes[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// Where `needle` (ASCII) next occurs in `bytes[from..]`.
fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    (from..bytes.len().saturating_sub(needle.len() - 1)).find(|&i| &bytes[i..i + needle.len()] == needle)
}

/// The first position from `i` that is not a space and lies before `end`.
fn skip_spaces(bytes: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && bytes[i] == b' ' {
        i += 1;
    }
    i
}

/// Decodes XML bytes as `DOMDocument::loadXML()` has libxml2 decode them: from a UTF-16 byte order
/// mark or from the look of the first bytes, else with the encoding the declaration names, else as
/// UTF-8.
///
/// # Errors
///
/// Returns [`Error::XmlParse`] for an encoding libxml2 has no handler for and for a byte that is
/// not in its encoding; either makes `loadXML()` fail.
pub(crate) fn decode_xml(bytes: &[u8]) -> Result<String> {
    let (utf16, rest) = match bytes.get(..4) {
        // UTF-32: libxml2 reads it in no document.
        Some([0xFF, 0xFE, 0x00, 0x00] | [0x00, 0x00, 0xFE, 0xFF]) => {
            return Err(unsupported_encoding("UTF-32"));
        }
        Some([0xFF, 0xFE, ..]) => (Some(UTF_16LE), &bytes[2..]),
        Some([0xFE, 0xFF, ..]) => (Some(UTF_16BE), &bytes[2..]),
        // `<` and `?` in UTF-16 without a byte order mark.
        Some([0x3C, 0x00, 0x3F, 0x00]) => (Some(UTF_16LE), bytes),
        Some([0x00, 0x3C, 0x00, 0x3F]) => (Some(UTF_16BE), bytes),
        _ => (None, bytes.strip_prefix(UTF_8_BOM.as_slice()).unwrap_or(bytes)),
    };
    if let Some(encoding) = utf16 {
        let text = decode_strict(encoding, rest)?;
        // The declaration may name UTF-16 again; another encoding in it makes libxml2 fail.
        return match declared_encoding(text.as_bytes()) {
            Some(label) if !matches!(encoding_of(label), Some(encoding) if is_utf_16(encoding)) => {
                Err(unsupported_encoding(label))
            }
            _ => Ok(text),
        };
    }
    let Some(label) = declared_encoding(rest) else {
        return decode_strict(UTF_8, rest);
    };
    let name: String = label
        .bytes()
        .filter(|byte| !matches!(byte, b'-' | b'_'))
        .map(|byte| char::from(byte.to_ascii_lowercase()))
        .collect();
    match encoding_of(label) {
        // libxml2 reads ISO-8859-1, ASCII and windows-1252 as they are; the Encoding Standard
        // knows only the last and lists the other two among its labels, with a name or two it
        // does not know.
        Some(encoding) if encoding == WINDOWS_1252 && name == "xcp1252" => Err(unsupported_encoding(label)),
        Some(encoding) if encoding == WINDOWS_1252 && !name.contains("1252") && !name.contains(':') => {
            if matches!(name.as_str(), "ascii" | "usascii" | "ansix341968") {
                rest.iter()
                    .all(u8::is_ascii)
                    .then(|| String::from_utf8_lossy(rest).into_owned())
                    .ok_or_else(|| not_in_encoding("US-ASCII"))
            } else {
                Ok(rest.iter().map(|&byte| byte as char).collect())
            }
        }
        // UTF-16 in a declaration over bytes that are not UTF-16, and the encodings libxml2 has
        // no handler for.
        Some(encoding)
            if is_utf_16(encoding)
                || matches!(
                    encoding.name(),
                    "replacement" | "x-user-defined" | "x-mac-cyrillic"
                )
                || matches!(name.as_str(), "iso88598i" | "csiso88598i" | "logical") =>
        {
            Err(unsupported_encoding(label))
        }
        Some(encoding) => decode_strict(encoding, rest),
        None => Err(unsupported_encoding(label)),
    }
}

/// The encoding the XML declaration at the start of `content` names, where libxml2 finds it: a
/// lowercase `encoding` that starts a pseudo-attribute, after a `version` pseudo-attribute. The
/// label may be empty (`encoding=""`), which libxml2 refuses too.
pub(crate) fn declared_encoding(content: &[u8]) -> Option<&str> {
    let declaration = content.strip_prefix(b"<?xml")?;
    let end = find(declaration, 0, b"?>")?;
    let mut from = 0;
    while let Some(at) = find(declaration, from, b"encoding").filter(|&at| at < end) {
        from = at + 1;
        let mut i = at + "encoding".len();
        let starts_name = at == 0 || is_xml_blank(declaration[at - 1]);
        while declaration.get(i).is_some_and(|byte| is_xml_blank(*byte)) {
            i += 1;
        }
        if !starts_name || declaration.get(i) != Some(&b'=') || i > end {
            continue;
        }
        i = skip_blanks(declaration, i + 1, end);
        let Some(&quote) = declaration.get(i).filter(|byte| matches!(byte, b'"' | b'\'')) else {
            continue;
        };
        let start = i + 1;
        let close = (start..end).find(|&i| declaration[i] == quote)?;
        // The label is what libxml2 reads, empty or not; ASCII in a declaration, so always valid UTF-8.
        return std::str::from_utf8(&declaration[start..close]).ok();
    }
    None
}

fn is_xml_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// The first position from `i` that is not an XML blank and lies before `end`.
fn skip_blanks(bytes: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && is_xml_blank(bytes[i]) {
        i += 1;
    }
    i
}

/// Decodes with every byte in `encoding`, as libxml2 reads a document: a byte that is not in
/// the encoding, or one its tables refuse, fails it.
fn decode_strict(encoding: &'static Encoding, bytes: &[u8]) -> Result<String> {
    if encoding.is_single_byte() {
        // The single-byte tables of the Encoding Standard read a character where the ones of
        // libxml2 leave a byte without one.
        return match bytes.iter().any(|byte| refused_in(encoding).contains(byte)) {
            true => Err(not_in_encoding(encoding.name())),
            false => Ok(encoding.decode_without_bom_handling(bytes).0.into_owned()),
        };
    }
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map_or_else(
            || Err(not_in_encoding(encoding.name())),
            |text| Ok(text.into_owned()),
        )
}

/// The bytes libxml2 refuses in a single-byte encoding, since its tables leave them without a
/// character where the Encoding Standard reads one.
fn refused_in(encoding: &'static Encoding) -> &'static [u8] {
    match encoding.name() {
        "ISO-8859-3" => &[0xA5, 0xAE, 0xBE, 0xC3, 0xD0, 0xE3, 0xF0],
        "ISO-8859-6" => &[
            0xA1, 0xA2, 0xA3, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAE, 0xAF, 0xB0, 0xB1, 0xB2, 0xB3,
            0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBC, 0xBD, 0xBE, 0xC0, 0xDB, 0xDC, 0xDD, 0xDE, 0xDF,
            0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, 0xFF,
        ],
        "ISO-8859-7" => &[0xAE, 0xD2, 0xFF],
        "ISO-8859-8" => &[
            0xA1, 0xBF, 0xC0, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xCB, 0xCC, 0xCD,
            0xCE, 0xCF, 0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xDB, 0xDC, 0xDD,
            0xDE, 0xFB, 0xFC, 0xFF,
        ],
        "windows-874" => &[
            0x81, 0x82, 0x83, 0x84, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x98,
            0x99, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E, 0x9F, 0xDB, 0xDC, 0xDD, 0xDE, 0xFC, 0xFD, 0xFE, 0xFF,
        ],
        "windows-1250" => &[0x81, 0x83, 0x88, 0x90, 0x98],
        "windows-1251" => &[0x98],
        "windows-1252" => &[0x81, 0x8D, 0x8F, 0x90, 0x9D],
        "windows-1253" => &[
            0x81, 0x88, 0x8A, 0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x98, 0x9A, 0x9C, 0x9D, 0x9E, 0x9F, 0xAA, 0xD2,
            0xFF,
        ],
        "windows-1254" => &[0x81, 0x8D, 0x8E, 0x8F, 0x90, 0x9D, 0x9E],
        "windows-1255" => &[
            0x81, 0x8A, 0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x9A, 0x9C, 0x9D, 0x9E, 0x9F, 0xCA, 0xD9, 0xDA, 0xDB,
            0xDC, 0xDD, 0xDE, 0xDF, 0xFB, 0xFC, 0xFF,
        ],
        "windows-1257" => &[
            0x81, 0x83, 0x88, 0x8A, 0x8C, 0x90, 0x98, 0x9A, 0x9C, 0x9F, 0xA1, 0xA5,
        ],
        "windows-1258" => &[0x81, 0x8A, 0x8D, 0x8E, 0x8F, 0x90, 0x9A, 0x9D, 0x9E],
        _ => &[],
    }
}

fn unsupported_encoding(label: &str) -> Error {
    Error::XmlParse(format!("Unsupported encoding '{label}'."))
}

fn not_in_encoding(name: &str) -> Error {
    Error::XmlParse(format!("Input is not proper {name}."))
}

#[cfg(test)]
mod tests {
    use super::{content_charset, decode_html, decode_xml};

    fn cps(text: &str) -> Vec<u32> {
        text.chars().map(u32::from).collect()
    }

    /// `Crawler::addContent()` keeps the label of a `<meta charset>` only when writing ASCII
    /// through its encoding leaves the ASCII as it is: never for UTF-16, nor for UTF-32, UTF-7 and
    /// the like, whose label it replaces by the charset that wins.
    #[test]
    fn add_content_keeps_a_meta_label_as_php_does() {
        let (charset, content) = content_charset(b"<p>x</p>");
        assert_eq!(
            (charset.as_ref(), content.as_ref()),
            ("UTF-8", b"<p>x</p>".as_slice())
        );
        let (charset, content) = content_charset(b"<p>\xe9</p>");
        assert_eq!(
            (charset.as_ref(), content.as_ref()),
            ("ISO-8859-1", b"<p>\xe9</p>".as_slice())
        );
        for label in ["windows-1251", "SHIFT_JIS", "x-user-defined", "cp437", "bogus"] {
            let bytes: Vec<u8> = [b"<meta charset=\"".as_slice(), label.as_bytes(), b"\"><p>x</p>"].concat();
            let (charset, content) = content_charset(&bytes);
            assert_eq!(charset, label);
            assert_eq!(content.as_ref(), bytes.as_slice());
        }
        for label in [
            "UTF-16",
            "utf-16le",
            "UTF-16BE",
            "UCS-2",
            "unicodefeff",
            "utf-32",
            "UTF-7",
            "cp037",
        ] {
            let bytes: Vec<u8> = [
                b"<meta charset=\"".as_slice(),
                label.as_bytes(),
                b"\"><p>\xe9</p>",
            ]
            .concat();
            let (charset, content) = content_charset(&bytes);
            assert_eq!(charset, "ISO-8859-1", "{label}");
            assert_eq!(
                content.as_ref(),
                b"<meta charset=\"ISO-8859-1\"><p>\xe9</p>".as_slice(),
                "{label}"
            );
            let bytes: Vec<u8> = [
                b"<meta charset=\"".as_slice(),
                label.as_bytes(),
                b"\"><p>\xc3\xa9</p>",
            ]
            .concat();
            let (charset, content) = content_charset(&bytes);
            assert_eq!(charset, "UTF-8", "{label}");
            assert_eq!(
                content.as_ref(),
                b"<meta charset=\"UTF-8\"><p>\xc3\xa9</p>".as_slice(),
                "{label}"
            );
        }
        // The first `<meta` that has a `charset`, wherever it stands, with whatever blanks and
        // quotes around the label, is the one that counts.
        let (charset, content) = content_charset(b"<META CONTENT=\"x\"></meta><p>\xc3\xa9</p><meta http-equiv='Content-Type' content='text/html; charset = UTF-16'>");
        assert_eq!(charset, "UTF-8");
        assert_eq!(content.as_ref(), b"<META CONTENT=\"x\"></meta><p>\xc3\xa9</p><meta http-equiv='Content-Type' content='text/html; charset = UTF-8'>".as_slice());
    }

    /// A charset the parser knows decodes the bytes as they are, byte order mark included, and
    /// any other makes it sniff: a byte order mark, then the first `<meta charset>` among the
    /// first 1024 bytes that is not in a comment, then UTF-8.
    #[test]
    fn html_bytes_follow_the_charset_or_are_sniffed() {
        assert_eq!(decode_html(b"<p>\xe9</p>", "windows-1251"), "<p>й</p>");
        assert_eq!(decode_html(b"<p>\xe9</p>", " ISO-8859-1 "), "<p>é</p>");
        let utf16 = b"\xff\xfe<\x00p\x00>\x00x\x00<\x00/\x00p\x00>\x00";
        assert!(decode_html(utf16, "ISO-8859-1").starts_with("ÿþ<\0p"));
        assert_eq!(decode_html(utf16, "utf-16le"), "\u{feff}<p>x</p>");
        assert_eq!(
            cps(&decode_html(utf16, "utf-16be"))[..3],
            [0xFFFE, 0x3C00, 0x7000]
        );
        assert_eq!(decode_html(utf16, "bogus"), "<p>x</p>");
        assert_eq!(decode_html(b"\xfe\xff\x00<\x00>\x00x", ""), "<>x");
        assert_eq!(decode_html(b"\xef\xbb\xbf<p>x</p>", "bogus"), "<p>x</p>");
        assert_eq!(
            cps(&decode_html(b"\xef\xbb\xbf<p>x</p>", "UTF-8")),
            cps("\u{feff}<p>x</p>")
        );
        assert_eq!(decode_html(b"\xef\xbb\xbfp", " UTF-8 "), "\u{feff}p");
        let sjis = encoding_rs::SHIFT_JIS
            .encode("<meta charset='shift_jis'><p>日本語 ①</p>")
            .0;
        assert_eq!(
            decode_html(&sjis, "bogus"),
            "<meta charset='shift_jis'><p>日本語 ①</p>"
        );
        let commented = b"<!-- <meta charset='windows-1251'> --><p>\xe9</p>";
        assert_eq!(
            decode_html(commented, "bogus"),
            "<!-- <meta charset='windows-1251'> --><p>\u{fffd}</p>"
        );
        // A `<meta charset>` that lies beyond the first 1024 bytes is not found.
        let far = format!("<meta{} charset='windows-1251'><p>", " ".repeat(1030));
        let bytes = format!("{far}\u{e9}</p>");
        assert_eq!(decode_html(bytes.as_bytes(), "bogus"), bytes);
        let mut bytes = far.into_bytes();
        bytes.extend_from_slice(b"\xe9</p>");
        assert_eq!(
            decode_html(&bytes, "bogus"),
            format!("<meta{} charset='windows-1251'><p>\u{fffd}</p>", " ".repeat(1030))
        );
    }

    /// `DOMDocument::loadXML()` reads XML from a UTF-16 byte order mark or from the look of its
    /// first bytes, else with the encoding the declaration names, else as UTF-8; a byte outside
    /// the encoding, and an encoding libxml2 has no handler for, fail the load.
    #[test]
    fn xml_bytes_follow_the_declaration() {
        assert_eq!(decode_xml(b"<r>x</r>").as_deref(), Ok("<r>x</r>"));
        assert!(decode_xml(b"<r>\xe9</r>").is_err());
        assert_eq!(
            decode_xml("\u{feff}<r>x</r>".as_bytes()).as_deref(),
            Ok("<r>x</r>")
        );
        for (label, character, expected) in [
            ("UTF-8", &b"\xc3\xa9"[..], 'é'),
            ("utf8", b"\xc3\xa9", 'é'),
            ("ISO-8859-1", b"\x80", '\u{80}'),
            ("latin1", b"\xe9", 'é'),
            ("l1", b"\xa4", '\u{a4}'),
            ("windows-1252", b"\x80", '€'),
            ("cp1252", b"\x93", '“'),
            ("KOI8-R", b"\xe9", 'И'),
        ] {
            let mut bytes = format!("<?xml version=\"1.0\" encoding=\"{label}\"?><r>").into_bytes();
            bytes.extend_from_slice(character);
            bytes.extend_from_slice(b"</r>");
            let text = decode_xml(&bytes).unwrap_or_else(|error| panic!("{label}: {error}"));
            let expected = format!("<?xml version=\"1.0\" encoding=\"{label}\"?><r>{expected}</r>");
            assert_eq!(text, expected, "{label}");
        }
        let sjis = encoding_rs::SHIFT_JIS
            .encode("<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><r>日本語</r>")
            .0;
        assert_eq!(
            decode_xml(&sjis).as_deref(),
            Ok("<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><r>日本語</r>")
        );
        let iso2022 = encoding_rs::ISO_2022_JP.encode("<r>日本語</r>").0;
        let mut bytes = b"<?xml version=\"1.0\" encoding=\"ISO-2022-JP\"?>".to_vec();
        bytes.extend_from_slice(&iso2022);
        assert_eq!(
            decode_xml(&bytes).as_deref(),
            Ok("<?xml version=\"1.0\" encoding=\"ISO-2022-JP\"?><r>日本語</r>")
        );
        for (bytes, message) in [
            (b"<r>\xe9</r>".to_vec(), "Input is not proper UTF-8."),
            (
                b"<?xml version=\"1.0\" encoding=\"US-ASCII\"?><r>\xe9</r>".to_vec(),
                "Input is not proper US-ASCII.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><r>\xe9</r>".to_vec(),
                "Input is not proper UTF-8.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><r>\x82</r>".to_vec(),
                "Input is not proper Shift_JIS.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><r>\x98</r>".to_vec(),
                "Input is not proper windows-1251.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"ISO-8859-7\"?><r>a\xAEb</r>".to_vec(),
                "Input is not proper ISO-8859-7.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"cp1252\"?><r>a\x81b</r>".to_vec(),
                "Input is not proper windows-1252.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"ISO-8859-8-I\"?><r/>".to_vec(),
                "Unsupported encoding 'ISO-8859-8-I'.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"\"?><r/>".to_vec(),
                "Unsupported encoding ''.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"bogus\"?><r/>".to_vec(),
                "Unsupported encoding 'bogus'.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"UTF-16LE\"?><r/>".to_vec(),
                "Unsupported encoding 'UTF-16LE'.",
            ),
            (
                b"<?xml version=\"1.0\" encoding=\"UTF-7\"?><r/>".to_vec(),
                "Unsupported encoding 'UTF-7'.",
            ),
            (b"\xff\xfe\x00\x00<".to_vec(), "Unsupported encoding 'UTF-32'."),
        ] {
            assert_eq!(
                decode_xml(&bytes).unwrap_err().to_string(),
                format!("XML parse error: {message}"),
                "{message}"
            );
        }
        let utf16 = |text: &str| -> Vec<u8> {
            let mut bytes = vec![0xFF, 0xFE];
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            bytes
        };
        assert_eq!(decode_xml(&utf16("<r>é €</r>")).as_deref(), Ok("<r>é €</r>"));
        assert_eq!(
            decode_xml(&utf16("<?xml version=\"1.0\" encoding=\"UTF-16\"?><r>x</r>")).as_deref(),
            Ok("<?xml version=\"1.0\" encoding=\"UTF-16\"?><r>x</r>")
        );
        let wrong = decode_xml(&utf16("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r/>")).unwrap_err();
        assert_eq!(
            wrong.to_string(),
            "XML parse error: Unsupported encoding 'ISO-8859-1'."
        );
        // Without a byte order mark, `<` and `?` in UTF-16 give the byte order away.
        let bare = utf16("<?xml version=\"1.0\"?><r>x</r>")[2..].to_vec();
        assert_eq!(
            decode_xml(&bare).as_deref(),
            Ok("<?xml version=\"1.0\"?><r>x</r>")
        );
        // Nothing gives the byte order away here, so the NUL bytes are left for the XML parser to refuse.
        assert_eq!(
            decode_xml(&utf16("<r>x</r>")[2..]).as_deref(),
            Ok("<\0r\0>\0x\0<\0/\0r\0>\0")
        );
        let mut big = vec![0xFE, 0xFF];
        big.extend("<r>x</r>".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_xml(&big).as_deref(), Ok("<r>x</r>"));
        // A byte order mark with a code unit missing its second half.
        assert_eq!(
            decode_xml(&utf16("<r>x")[..7]).unwrap_err().to_string(),
            "XML parse error: Input is not proper UTF-16LE."
        );
    }
}
