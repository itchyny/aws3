//! The values of the arguments parsed in the shorthand syntax or the JSON
//! syntax, and of the responses of the api commands, which are not only
//! strings but also lists and maps.

use std::fmt::Write;

/// The value of an argument.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Bytes(Vec<u8>),
    /// The integer, which is kept in the digits not to lose the precision.
    Int(String),
    Float(f64),
    Bool(bool),
    Null,
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    /// Returns the type name of the value in the validation errors.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Str(_) => "string",
            Self::Bytes(_) => "bytes",
            Self::Int(_) => "integer",
            Self::Float(_) => "float",
            Self::Bool(_) => "boolean",
            Self::Null => "null",
            Self::List(_) => "list",
            Self::Map(_) => "map",
        }
    }

    /// Returns the value of the key of the map.
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Map(pairs) => get(pairs, key),
            _ => None,
        }
    }

    /// Returns whether the value is a list or a map.
    pub fn is_container(&self) -> bool {
        matches!(self, Self::List(_) | Self::Map(_))
    }

    /// Returns the value in the JSON syntax, where the bytes are formatted
    /// as a string.
    pub fn to_json(&self) -> String {
        let string = |value: &str| serde_json::to_string(value).unwrap_or_default();
        match self {
            Self::Str(value) => string(value),
            Self::Bytes(value) => string(&String::from_utf8_lossy(value)),
            Self::Int(value) => value.clone(),
            Self::Float(value) if value.is_nan() => "NaN".to_owned(),
            Self::Float(value) if value.is_infinite() => if *value > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            }
            .to_owned(),
            Self::Float(value) => format!("{value:?}"),
            Self::Bool(value) => value.to_string(),
            Self::Null => "null".to_owned(),
            Self::List(values) => {
                let values: Vec<_> = values.iter().map(Self::to_json).collect();
                format!("[{}]", values.join(","))
            }
            Self::Map(pairs) => {
                let pairs: Vec<_> = pairs
                    .iter()
                    .map(|(key, value)| format!("{}:{}", string(key), value.to_json()))
                    .collect();
                format!("{{{}}}", pairs.join(","))
            }
        }
    }

    /// Returns the value in the JSON syntax indented by 4 spaces, like
    /// `json.dumps` of Python with `indent=4` and `ensure_ascii=False`.
    pub fn to_json_pretty(&self) -> String {
        let mut buf = String::new();
        self.write_json_pretty(&mut buf, 0);
        buf
    }

    fn write_json_pretty(&self, buf: &mut String, depth: usize) {
        let indent = |buf: &mut String, depth: usize| {
            buf.push('\n');
            for _ in 0..depth {
                buf.push_str("    ");
            }
        };
        match self {
            Self::List(values) if !values.is_empty() => {
                buf.push('[');
                for (i, value) in values.iter().enumerate() {
                    if i > 0 {
                        buf.push(',');
                    }
                    indent(buf, depth + 1);
                    value.write_json_pretty(buf, depth + 1);
                }
                indent(buf, depth);
                buf.push(']');
            }
            Self::Map(pairs) if !pairs.is_empty() => {
                buf.push('{');
                for (i, (key, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        buf.push(',');
                    }
                    indent(buf, depth + 1);
                    write_json_string(buf, key);
                    buf.push_str(": ");
                    value.write_json_pretty(buf, depth + 1);
                }
                indent(buf, depth);
                buf.push('}');
            }
            Self::Str(value) => write_json_string(buf, value),
            // The floats are formatted like `json.dumps` of Python.
            Self::Float(value) if value.is_finite() => buf.push_str(&python_float(*value)),
            _ => buf.push_str(&self.to_json()),
        }
    }
}

/// Writes the string quoted in JSON, which keeps the non-ASCII characters.
fn write_json_string(buf: &mut String, value: &str) {
    buf.push('"');
    let mut start = 0;
    for (i, b) in value.bytes().enumerate() {
        let escape = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x08 => "\\b",
            0x0c => "\\f",
            0..0x20 => "",
            _ => continue,
        };
        buf.push_str(&value[start..i]);
        if escape.is_empty() {
            let _ = write!(buf, "\\u{b:04x}");
        } else {
            buf.push_str(escape);
        }
        start = i + 1;
    }
    buf.push_str(&value[start..]);
    buf.push('"');
}

/// Returns the value of the key in the pairs of a map.
pub fn get<'a>(pairs: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, value)| value)
}

/// Returns the validation error of the parameter whose value is not of the
/// valid types.
pub fn invalid_type(name: &str, value: &Value, valid_types: &str) -> String {
    format!(
        "Invalid type for parameter {name}, value: {}, type: {}, valid types: {valid_types}",
        value.to_json(),
        value.type_name()
    )
}

/// Quotes the string in JSON, which escapes the non-ASCII characters.
pub fn ascii_json_string(value: &str) -> String {
    let mut buf = String::from('"');
    for c in value.chars() {
        match c {
            '"' => buf.push_str("\\\""),
            '\\' => buf.push_str("\\\\"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            '\u{8}' => buf.push_str("\\b"),
            '\u{c}' => buf.push_str("\\f"),
            c if c.is_ascii() && !c.is_ascii_control() || c == '\u{7f}' => buf.push(c),
            c => {
                let mut units = [0; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(buf, "\\u{unit:04x}");
                }
            }
        }
    }
    buf.push('"');
    buf
}

/// Formats the float like `repr` of Python, which uses the exponent for the
/// large or small numbers.
pub fn python_float(value: f64) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else if value != 0.0 && !(1e-4..1e16).contains(&value.abs()) {
        let formatted = format!("{value:e}");
        let (mantissa, exponent) = formatted.split_once('e').unwrap_or((&formatted, "0"));
        let (sign, digits) = match exponent.strip_prefix('-') {
            Some(digits) => ('-', digits),
            None => ('+', exponent),
        };
        format!("{mantissa}e{sign}{digits:0>2}")
    } else {
        format!("{value:?}")
    }
}

/// Inserts the pair into the pairs of a map, where the value of the same key
/// is replaced at the position of the key.
pub fn insert(pairs: &mut Vec<(String, Value)>, key: String, value: Value) {
    match pairs.iter_mut().find(|(k, _)| *k == key) {
        Some((_, v)) => *v = value,
        None => pairs.push((key, value)),
    }
}

/// Returns whether the character is a whitespace, like `str.isspace` of
/// Python.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Returns the value like `str` of Python, which is the same as `repr`
/// except for the strings.
pub fn python_str(value: &Value) -> String {
    match value {
        Value::Str(string) => string.clone(),
        value => python_repr(value),
    }
}

/// Returns the value like `repr` of Python.
fn python_repr(value: &Value) -> String {
    match value {
        Value::Str(string) => repr_string(string, ""),
        Value::Bytes(bytes) => repr_string(&String::from_utf8_lossy(bytes), "b"),
        Value::Int(digits) => digits.clone(),
        Value::Float(value) => python_float(*value),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        Value::List(values) => {
            let values: Vec<_> = values.iter().map(python_repr).collect();
            format!("[{}]", values.join(", "))
        }
        Value::Map(pairs) => {
            let pairs: Vec<_> = pairs
                .iter()
                .map(|(key, value)| format!("{}: {}", repr_string(key, ""), python_repr(value)))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }
    }
}

/// Quotes the string like `repr` of Python, which prefers single quotes.
fn repr_string(string: &str, prefix: &str) -> String {
    let quote = if string.contains('\'') && !string.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut buf = format!("{prefix}{quote}");
    for c in string.chars() {
        match c {
            '\\' => buf.push_str("\\\\"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if c == quote => {
                buf.push('\\');
                buf.push(c);
            }
            c if c.is_control() => {
                let _ = write!(buf, "\\x{:02x}", c as u32);
            }
            c => buf.push(c),
        }
    }
    buf.push(quote);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_json() {
        let value = Value::Map(vec![
            (
                "a".to_owned(),
                Value::List(vec![
                    Value::Str("x\"\n".to_owned()),
                    Value::Bytes(b"y".to_vec()),
                    Value::Int("1".to_owned()),
                    Value::Float(1.5),
                    Value::Float(1e16),
                    Value::Float(f64::NEG_INFINITY),
                    Value::Bool(true),
                    Value::Null,
                ]),
            ),
            ("b".to_owned(), Value::Map(Vec::new())),
        ]);
        assert_eq!(
            value.to_json(),
            r#"{"a":["x\"\n","y",1,1.5,1e16,-Infinity,true,null],"b":{}}"#
        );
    }

    #[test]
    fn ascii_json_string() {
        assert_eq!(
            super::ascii_json_string("a\"\\\n\u{1}\u{7f}é😀"),
            "\"a\\\"\\\\\\n\\u0001\u{7f}\\u00e9\\ud83d\\ude00\""
        );
    }

    #[test]
    fn python_float() {
        assert_eq!(super::python_float(1.0), "1.0");
        assert_eq!(super::python_float(2.5), "2.5");
        assert_eq!(super::python_float(1e16), "1e+16");
        assert_eq!(super::python_float(1.5e-5), "1.5e-05");
        assert_eq!(super::python_float(0.0001), "0.0001");
    }

    #[test]
    fn to_json_pretty() {
        let value = Value::Map(vec![
            ("a".to_owned(), Value::Str("日本\u{1}".to_owned())),
            (
                "b".to_owned(),
                Value::List(vec![
                    Value::Int("1".to_owned()),
                    Value::Map(vec![("c".to_owned(), Value::Bool(false))]),
                ]),
            ),
            ("d".to_owned(), Value::Map(Vec::new())),
            ("e".to_owned(), Value::List(Vec::new())),
        ]);
        assert_eq!(
            value.to_json_pretty(),
            r#"{
    "a": "日本\u0001",
    "b": [
        1,
        {
            "c": false
        }
    ],
    "d": {},
    "e": []
}"#
        );
    }
}
