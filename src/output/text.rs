//! The text output of the api command, ported from `awscli.text` of the AWS
//! CLI, which writes the scalars separated by tabs, where the nested values
//! are written on the following lines with the upper-cased keys.

use crate::value::{Value, get, python_str};

/// Formats the value, which fails on the lists of the maps and the other
/// values.
pub fn format(value: &Value) -> Result<String, String> {
    let mut buf = String::new();
    format_value(value, &mut buf, None, None)?;
    Ok(buf)
}

fn format_value(
    value: &Value,
    buf: &mut String,
    identifier: Option<&str>,
    keys: Option<&[&str]>,
) -> Result<(), String> {
    match value {
        Value::Map(pairs) => format_map(pairs, buf, identifier, keys)?,
        Value::List(values) => format_list(values, buf, identifier)?,
        value => {
            buf.push_str(&python_str(value));
            buf.push('\n');
        }
    }
    Ok(())
}

fn format_list(values: &[Value], buf: &mut String, identifier: Option<&str>) -> Result<(), String> {
    if values.iter().any(|value| matches!(value, Value::Map(_))) {
        let keys = scalar_keys(values)?;
        for value in values {
            format_value(value, buf, identifier, Some(&keys))?;
        }
    } else if values.iter().any(|value| matches!(value, Value::List(_))) {
        let (scalars, others): (Vec<&Value>, Vec<&Value>) =
            values.iter().partition(|value| !value.is_container());
        if !scalars.is_empty() {
            format_scalars(&scalars, buf, identifier);
        }
        for value in others {
            format_value(value, buf, identifier, None)?;
        }
    } else if !values.is_empty() {
        format_scalars(&values.iter().collect::<Vec<_>>(), buf, identifier);
    }
    Ok(())
}

/// Writes the scalars on a line separated by tabs, or on each line after the
/// identifier.
fn format_scalars(values: &[&Value], buf: &mut String, identifier: Option<&str>) {
    match identifier {
        Some(identifier) => {
            for value in values {
                buf.push_str(identifier);
                buf.push('\t');
                buf.push_str(&python_str(value));
                buf.push('\n');
            }
        }
        None => {
            let values: Vec<_> = values.iter().map(|value| python_str(value)).collect();
            buf.push_str(&values.join("\t"));
            buf.push('\n');
        }
    }
}

/// Writes the scalars of the map in the order of the keys, which are the
/// scalar keys of all the maps in the list, and then the nested values.
fn format_map(
    pairs: &[(String, Value)],
    buf: &mut String,
    identifier: Option<&str>,
    keys: Option<&[&str]>,
) -> Result<(), String> {
    let mut nested: Vec<(&str, &Value)> = pairs
        .iter()
        .filter(|(key, value)| match keys {
            None => value.is_container(),
            Some(keys) => !keys.contains(&key.as_str()),
        })
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    nested.sort_by_key(|(key, _)| *key);
    let scalars: Vec<Option<&Value>> = match keys {
        None => {
            let mut scalars: Vec<_> = pairs
                .iter()
                .filter(|(_, value)| !value.is_container())
                .collect();
            scalars.sort_by(|(left, _), (right, _)| left.cmp(right));
            scalars.into_iter().map(|(_, value)| Some(value)).collect()
        }
        Some(keys) => keys.iter().map(|key| get(pairs, key)).collect(),
    };
    if !scalars.is_empty() {
        if let Some(identifier) = identifier {
            buf.push_str(identifier);
            buf.push('\t');
        }
        for (i, value) in scalars.into_iter().enumerate() {
            if i > 0 {
                buf.push('\t');
            }
            if let Some(value) = value {
                buf.push_str(&python_str(value));
            }
        }
        buf.push('\n');
    }
    for (key, value) in nested {
        format_value(value, buf, Some(&key.to_uppercase()), None)?;
    }
    Ok(())
}

/// Returns the sorted keys of the scalars in the maps, which fails on the
/// other values.
fn scalar_keys(values: &[Value]) -> Result<Vec<&str>, String> {
    let mut keys = Vec::new();
    for value in values {
        let Value::Map(pairs) = value else {
            return Err(
                "Cannot format a list of objects mixed with other values in text".to_owned(),
            );
        };
        for (key, value) in pairs {
            if !value.is_container() {
                keys.push(key.as_str());
            }
        }
    }
    keys.sort();
    keys.dedup();
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::decode as decode_json;

    fn text(json: &str) -> String {
        format(&decode_json(json).unwrap()).unwrap_or_else(|err| err)
    }

    #[test]
    fn format_values() {
        assert_eq!(text(r#""a""#), "a\n");
        assert_eq!(text("null"), "None\n");
        assert_eq!(text("[1, 2.5, true]"), "1\t2.5\tTrue\n");
        assert_eq!(text("[]"), "");
        assert_eq!(text("{}"), "");
        assert_eq!(
            text(
                r#"{"b": 1, "a": "x", "c": {"d": null}, "e": [{"k": "v", "n": 1}, {"k": "w", "m": [1, 2]}]}"#
            ),
            "x\t1\nC\tNone\nE\tv\t1\nE\tw\t\nM\t1\nM\t2\n"
        );
        assert_eq!(
            text(r#"{"l": [1, [2, 3], {"a": 4}]}"#),
            "Cannot format a list of objects mixed with other values in text"
        );
        assert_eq!(text(r#"[[1, 2], 3, [4]]"#), "3\n1\t2\n4\n");
    }
}
