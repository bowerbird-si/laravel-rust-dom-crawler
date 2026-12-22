//! PHP's `==` between two strings: `zendi_smart_strcmp()` of PHP 8.5 (`Zend/zend_operators.c`),
//! with which `ChoiceFormField` matches option values.
//!
//! Two numeric strings compare as numbers, so `"1" == "1.0"` and `"01" == "1"`, and two other
//! strings as bytes. PHP reads the numbers with care where a double could lose what tells two
//! long integers apart, which the [`smart_strcmp`] rules follow one by one.

use std::cmp::Ordering;

/// What `_is_numeric_string_ex()` read in a string: an integer, or a double that `oflow` says
/// came from an integer with too many digits for a `zend_long` (`1`, or `-1` below zero), or
/// else from a fraction or an exponent (`0`).
#[derive(Debug, Clone, Copy)]
struct NumericString {
    is_double: bool,
    int: i64,
    double: f64,
    oflow: i8,
}

/// PHP's whitespace in and around a number.
const WHITESPACE: &[u8] = b" \t\n\r\x0B\x0C";

/// PHP's `zendi_smart_strcmp()`: the order of `<`, `==` and `>` between two strings.
pub(crate) fn smart_strcmp(first: &str, second: &str) -> Ordering {
    let as_bytes = || first.as_bytes().cmp(second.as_bytes());
    let (Some(mut a), Some(mut b)) = (
        is_numeric_string(first.as_bytes()),
        is_numeric_string(second.as_bytes()),
    ) else {
        return as_bytes();
    };

    // Two integers with too many digits on the same side, and the doubles may have lost what
    // tells them apart.
    if a.oflow != 0 && a.oflow == b.oflow && a.double - b.double == 0.0 {
        return as_bytes();
    }
    if a.is_double || b.is_double {
        if !a.is_double {
            // An integer against an integer with too many digits: the side of that one counts.
            if b.oflow != 0 {
                return if b.oflow > 0 {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            a.double = a.int as f64;
        } else if !b.is_double {
            if a.oflow != 0 {
                return if a.oflow > 0 {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
            }
            b.double = b.int as f64;
        } else if a.double == b.double && !a.double.is_finite() {
            // Two that overflowed with the same sign: a numeric comparison would be inaccurate.
            return as_bytes();
        }
        return match a.double - b.double {
            difference if difference > 0.0 => Ordering::Greater,
            difference if difference < 0.0 => Ordering::Less,
            _ => Ordering::Equal,
        };
    }
    a.int.cmp(&b.int)
}

/// PHP's `_is_numeric_string_ex()` with no error allowed: whitespace, a sign, digits, a fraction
/// or an exponent, and whitespace again make a number; anything else gives `None`.
fn is_numeric_string(text: &[u8]) -> Option<NumericString> {
    let whitespace = |byte: &u8| WHITESPACE.contains(byte);
    if text.is_empty() {
        return None;
    }
    let start = text.iter().position(|byte| !whitespace(byte))?;
    let mut at = start;
    let negative = text[at] == b'-';
    if matches!(text[at], b'-' | b'+') {
        at += 1;
    }

    let mut digits = 0usize;
    let mut value = 0u64;
    let mut oflow = 0i8;
    let mut double = None;
    if text.get(at).is_some_and(u8::is_ascii_digit) {
        while text.get(at) == Some(&b'0') {
            at += 1;
        }

        // Up to 20 digits make an integer (`MAX_LENGTH_OF_LONG`); a fraction, an exponent or one
        // digit more makes a double.
        let mut is_double = false;
        while digits < 20 {
            match text.get(at) {
                Some(digit) if digit.is_ascii_digit() => {
                    value = value.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'));
                    digits += 1;
                    at += 1;
                }
                Some(b'.') => {
                    is_double = true;
                    break;
                }
                Some(b'e' | b'E') => {
                    let mut exponent = at + 1;
                    if matches!(text.get(exponent), Some(b'-' | b'+')) {
                        exponent += 1;
                    }
                    is_double = text.get(exponent).is_some_and(u8::is_ascii_digit);
                    break;
                }
                _ => break,
            }
        }
        if digits >= 20 {
            is_double = true;
            oflow = if negative { -1 } else { 1 };
        }
        if is_double {
            let (end, number) = strtod(&text[start..]);
            at = start + end;
            double = Some(number);
        }
    } else if text.get(at) == Some(&b'.') && text.get(at + 1).is_some_and(u8::is_ascii_digit) {
        let (end, number) = strtod(&text[start..]);
        at = start + end;
        double = Some(number);
    } else {
        return None;
    }

    let digits_end = at;

    // Whitespace may follow; anything else does not make the string a number.
    while text.get(at).is_some_and(whitespace) {
        at += 1;
    }
    if at != text.len() {
        return None;
    }
    if let Some(double) = double {
        return Some(NumericString {
            is_double: true,
            int: 0,
            double,
            oflow,
        });
    }

    // 19 digits overflow unless they come before `zend_long`'s smallest, or are that very one.
    if digits == 19 {
        let mut comparison = Ordering::Equal;
        for (digit, smallest) in text[digits_end - 19..digits_end]
            .iter()
            .zip(b"9223372036854775808")
        {
            comparison = digit.cmp(smallest);
            if comparison != Ordering::Equal {
                break;
            }
        }
        if comparison == Ordering::Equal {
            comparison = text.get(digits_end).copied().unwrap_or(0).cmp(&0);
        }
        if comparison != Ordering::Less && !(comparison == Ordering::Equal && negative) {
            return Some(NumericString {
                is_double: true,
                int: 0,
                double: strtod(&text[start..]).1,
                oflow: if negative { -1 } else { 1 },
            });
        }
    }

    Some(NumericString {
        is_double: false,
        int: if negative {
            (value as i64).wrapping_neg()
        } else {
            value as i64
        },
        double: 0.0,
        oflow,
    })
}

/// `zend_strtod()` on the number at the start of `text`, which is its sign or first digit: how
/// many bytes it took, and the double. Its grammar is that of `strtod()`: digits, a fraction, and
/// an exponent that has digits.
fn strtod(text: &[u8]) -> (usize, f64) {
    let digits = |from: usize| {
        from + text[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let mut end = usize::from(matches!(text.first(), Some(b'-' | b'+')));
    end = digits(end);
    if text.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    if matches!(text.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        if matches!(text.get(exponent), Some(b'-' | b'+')) {
            exponent += 1;
        }
        let after = digits(exponent);
        if after > exponent {
            end = after;
        }
    }
    let number = std::str::from_utf8(&text[..end])
        .ok()
        .and_then(|number| number.parse::<f64>().ok())
        .unwrap_or(0.0);
    (end, number)
}

#[cfg(test)]
mod tests {
    use super::smart_strcmp;
    use std::cmp::Ordering;

    /// The pairs on which PHP 8.5's `==` said yes, and those with a near miss where it said no.
    #[test]
    fn smart_strcmp_as_php() {
        let equal = [
            ("1", "1.0"),
            ("01", "1"),
            (" 1", "1.0"),
            ("2", " 2"),
            ("2 ", " 2"),
            ("10", "1e1"),
            ("1E1", "1e1"),
            ("", ""),
            ("abc", "abc"),
            ("-0", "0"),
            ("-0.0", "0"),
            (".5", "0.5"),
            ("1.", "1"),
            ("1e999", "1e999"),
            ("0.1e1", "1"),
            ("\t\n1", "1"),
            ("1", "\t1"),
            ("+1", "1"),
            ("-1", "-1.0"),
            ("1e-3", "0.001"),
            ("00", "0"),
            ("0", "-0"),
            ("1e1", "1E+1"),
            ("1.", "1.0"),
            ("10000000000000000000", "1e19"),
            ("10000000000000000001", "1e19"),
            ("1e19", "1.0e19"),
            ("1e-999", "1e-1000"),
            ("1e-999", "0"),
            ("9223372036854775808", "9223372036854775808.1"),
            ("-9223372036854775809", "-9223372036854775809.0"),
            ("1e18", "1000000000000000001"),
            ("1e17", "100000000000000001"),
            ("1.0000000000000000000000000000000001", "1"),
            ("1.0000000000000002", "1.0000000000000003"),
            ("10000000000000000000", "100000000000000000.0e2"),
            ("10000000000000000000", "0.1e20"),
            ("1234567890123456789", "1234567890123456789.5"),
            ("9999999999999999999.5", "9999999999999999999.9"),
            ("-1e999", "-1e999"),
            ("9223372036854775807 ", "9223372036854775807"),
            (" -9223372036854775808", "-9223372036854775808"),
            ("-09223372036854775808", "-9223372036854775808"),
            ("-9223372036854775808.0", "-9223372036854775808"),
            ("+9223372036854775808", "0.9223372036854775808e19"),
            ("9223372036854775807 ", "9223372036854775807.0"),
        ];
        for (first, second) in equal {
            assert_eq!(
                smart_strcmp(first, second),
                Ordering::Equal,
                "{first:?} == {second:?}"
            );
            assert_eq!(
                smart_strcmp(second, first),
                Ordering::Equal,
                "{second:?} == {first:?}"
            );
        }

        let different = [
            ("0", "1.0"),
            ("abc", "0"),
            ("1", "1abc"),
            ("2 ", "3 "),
            ("1e999", "1e1000"),
            ("1e999", "1.0e999"),
            ("1e999", "-1e999"),
            ("1e999", " 1e999"),
            ("1e999", "1e999 "),
            (" ", ""),
            (" ", "0"),
            (" ", "00"),
            ("9223372036854775807", "9223372036854775808"),
            ("9223372036854775807", "9223372036854775806"),
            ("9007199254740993", "9007199254740992"),
            ("10000000000000000000", "10000000000000000001"),
            ("10000000000000000000", "10000000000000000000.0"),
            ("10000000000000000000", "10000000000000000000.5"),
            ("10000000000000000000", "10000000000000000000e0"),
            ("10000000000000000000", "10000000000000000000 "),
            ("10000000000000000000", "1000000000000000000000e-2"),
            ("10000000000000000000", "1000000000000000e1"),
            ("10000000000000000000", "0000000000000000000001"),
            ("10000000000000000001", "10000000000000000001.0"),
            ("10000000000000000001", "010000000000000000001"),
            ("10000000000000000001", " 10000000000000000001"),
            ("10000000000000000001", "10000000000000000001 "),
            ("10000000000000000001", "99999999999999999999"),
            ("100000000000000000001e0", "100000000000000000000"),
            ("-10000000000000000000", "-10000000000000000001"),
            ("-10000000000000000000", "-10000000000000000000.0"),
            ("18446744073709551616", "18446744073709551624"),
            ("99999999999999999999", "99999999999999999999.0"),
            ("999999999999999999999", "9999999999999999999999"),
            ("12345678901234567890", "123456789012345678901"),
            ("12345678901234567890", "12345678901234567890.5"),
            ("99999999999999999999.5", "99999999999999999999.9"),
            ("1.7976931348623157e308", "1.7976931348623159e308"),
            ("1", "10000000000000000000"),
            ("9375560103779206273 ", "1"),
            ("9223372036854775808 ", "9223372036854775807"),
            ("\t-9223372036854775808\n", "-9223372036854775808"),
            ("-92233720368547758080", "-1e19"),
        ];
        for (first, second) in different {
            assert_ne!(
                smart_strcmp(first, second),
                Ordering::Equal,
                "{first:?} == {second:?}"
            );
            assert_ne!(
                smart_strcmp(second, first),
                Ordering::Equal,
                "{second:?} == {first:?}"
            );
        }
    }
}
