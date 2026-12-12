//! Scalars: what a plain one is in YAML 1.2's core schema (null, a bool, a number or text), what a tag makes of one,
//! and double-quoted escapes.

use crate::Value;

/// A plain scalar's value, as the core schema reads it.
pub fn resolve(text: &str) -> Value {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => return Value::Float(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => return Value::Float(f64::NEG_INFINITY),
        ".nan" | ".NaN" | ".NAN" => return Value::Float(f64::NAN),
        _ => {}
    }
    if let Some(int) = integer(text) {
        return Value::Int(int);
    }
    if is_float(text)
        && let Ok(f) = text.parse::<f64>()
    {
        return Value::Float(f);
    }
    Value::Str(text.to_string())
}

/// A whole number written as the core schema writes one: decimal (signed), `0o` octal or `0x` hex.
fn integer(text: &str) -> Option<i64> {
    if let Some(hex) = text.strip_prefix("0x") {
        return (!hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| i64::from_str_radix(hex, 16).ok()).flatten();
    }
    if let Some(oct) = text.strip_prefix("0o") {
        return (!oct.is_empty() && oct.chars().all(|c| ('0'..='7').contains(&c))).then(|| i64::from_str_radix(oct, 8).ok()).flatten();
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Whether text is a float as the core schema writes one: `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`.
fn is_float(text: &str) -> bool {
    let rest = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (mantissa, None),
    };
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    let mantissa_ok = match fraction {
        Some(f) => digits(whole) && digits(f) && (!whole.is_empty() || !f.is_empty()),
        None => !whole.is_empty() && digits(whole),
    };
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['-', '+']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    mantissa_ok && exponent_ok && (fraction.is_some() || exponent.is_some())
}

/// A scalar's value given its tag (`!!str`, `!!int` and the core schema's others; any other tag is read as if it had
/// none), or None when the text isn't what the tag says.
pub fn tagged(tag: &str, text: &str, plain: bool) -> Option<Value> {
    let core = tag.strip_prefix("tag:yaml.org,2002:").map(|t| format!("!!{t}"));
    Some(match core.as_deref().unwrap_or(tag) {
        "!!str" | "!" => Value::Str(text.to_string()),
        "!!null" => Value::Null,
        "!!bool" => match resolve(text) {
            v @ Value::Bool(_) => v,
            _ => return None,
        },
        "!!int" => Value::Int(integer(text)?),
        "!!float" => match resolve(text) {
            Value::Float(f) => Value::Float(f),
            Value::Int(i) => Value::Float(i as f64),
            _ => return None,
        },
        _ if plain => resolve(text),
        _ => Value::Str(text.to_string()),
    })
}

/// A float as text, as YAML writes one.
pub fn float_text(f: f64) -> String {
    if f.is_nan() {
        String::from(".nan")
    } else if f.is_infinite() {
        String::from(if f > 0.0 { ".inf" } else { "-.inf" })
    } else {
        f.to_string()
    }
}

/// The char a double-quoted escape `\c` stands for, reading its hex digits from `more` (None when it isn't one).
pub fn escape(c: char, more: &mut impl Iterator<Item = char>) -> Option<char> {
    let hex = |n: usize, more: &mut dyn Iterator<Item = char>| -> Option<char> {
        let digits: String = more.take(n).collect();
        if digits.chars().count() != n {
            return None;
        }
        char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
    };
    Some(match c {
        '0' => '\0',
        'a' => '\x07',
        'b' => '\x08',
        't' | '\t' => '\t',
        'n' => '\n',
        'v' => '\x0B',
        'f' => '\x0C',
        'r' => '\r',
        'e' => '\x1B',
        ' ' => ' ',
        '"' => '"',
        '/' => '/',
        '\\' => '\\',
        'N' => '\u{85}',
        '_' => '\u{A0}',
        'L' => '\u{2028}',
        'P' => '\u{2029}',
        'x' => hex(2, more)?,
        'u' => hex(4, more)?,
        'U' => hex(8, more)?,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_scalars_are_read_by_the_core_schema() {
        assert_eq!(resolve("~"), Value::Null);
        assert_eq!(resolve(""), Value::Null);
        assert_eq!(resolve("True"), Value::Bool(true));
        assert_eq!(resolve("yes"), Value::Str(String::from("yes")), "YAML 1.2 has no yes/no bools");
        assert_eq!(resolve("-42"), Value::Int(-42));
        assert_eq!(resolve("0x1F"), Value::Int(31));
        assert_eq!(resolve("0o17"), Value::Int(15));
        assert_eq!(resolve("1.5e3"), Value::Float(1500.0));
        assert_eq!(resolve(".5"), Value::Float(0.5));
        assert_eq!(resolve("1e5"), Value::Float(100000.0));
        assert!(matches!(resolve(".nan"), Value::Float(f) if f.is_nan()));
        assert_eq!(resolve("-.inf"), Value::Float(f64::NEG_INFINITY));
        assert_eq!(resolve("1.2.3"), Value::Str(String::from("1.2.3")));
        assert_eq!(resolve("99999999999999999999"), Value::Str(String::from("99999999999999999999")));
        assert_eq!(resolve("e5"), Value::Str(String::from("e5")));
    }

    #[test]
    fn tags_set_what_a_scalar_is() {
        assert_eq!(tagged("!!str", "42", true), Some(Value::Str(String::from("42"))));
        assert_eq!(tagged("!!int", "42", true), Some(Value::Int(42)));
        assert_eq!(tagged("!!float", "2", true), Some(Value::Float(2.0)));
        assert_eq!(tagged("tag:yaml.org,2002:bool", "false", true), Some(Value::Bool(false)));
        assert_eq!(tagged("!!int", "x", true), None);
        assert_eq!(tagged("!custom", "7", true), Some(Value::Int(7)));
        assert_eq!(tagged("!custom", "7", false), Some(Value::Str(String::from("7"))));
    }

    #[test]
    fn escapes_are_the_chars_they_stand_for() {
        let one = |c: char, rest: &str| escape(c, &mut rest.chars());
        assert_eq!(one('n', ""), Some('\n'));
        assert_eq!(one('x', "41"), Some('A'));
        assert_eq!(one('u', "00e9"), Some('é'));
        assert_eq!(one('U', "0001F600"), Some('😀'));
        assert_eq!(one('u', "12"), None);
        assert_eq!(one('q', ""), None);
        assert_eq!(float_text(f64::INFINITY), ".inf");
    }
}
