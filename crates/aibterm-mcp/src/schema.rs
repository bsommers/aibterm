//! Checks tool arguments against the input schema the tool advertises, so the
//! published schema and the checks cannot drift apart.
//!
//! Only the JSON Schema keywords in [`KEYWORDS`] are implemented; a test fails
//! if a tool declares any other.

use serde_json::Value;

/// Every keyword the validator enforces, plus the annotation `description`.
#[cfg(test)]
pub const KEYWORDS: &[&str] = &[
    "type",
    "description",
    "properties",
    "required",
    "additionalProperties",
    "enum",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "items",
    "minItems",
    "maxItems",
];

/// Returns an error naming the offending argument and what was expected.
/// `path` is the argument being checked; empty for the arguments object itself.
pub fn validate(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let name = if path.is_empty() { "arguments" } else { path };
    if let Some(ty) = schema["type"].as_str() {
        let matches = match ty {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_u64() || value.is_i64(),
            other => return Err(format!("`{name}`: unsupported schema type `{other}`")),
        };
        if !matches {
            return Err(format!(
                "`{name}` must be of type {ty} (got {})",
                type_name(value)
            ));
        }
    }
    if let Some(allowed) = schema["enum"].as_array() {
        if !allowed.contains(value) {
            let list: Vec<String> = allowed.iter().map(Value::to_string).collect();
            return Err(format!("`{name}` must be one of {}", list.join(", ")));
        }
    }
    if let Some(n) = integer(value) {
        if let Some(min) = integer(&schema["minimum"]).filter(|min| n < *min) {
            return Err(format!("`{name}` must be at least {min} (got {n})"));
        }
        if let Some(max) = integer(&schema["maximum"]).filter(|max| n > *max) {
            return Err(format!("`{name}` must be at most {max} (got {n})"));
        }
    }
    if let (Some(s), Some(min)) = (value.as_str(), schema["minLength"].as_u64()) {
        if (s.chars().count() as u64) < min {
            return Err(format!("`{name}` must have at least {min} character(s)"));
        }
    }
    if let (Some(s), Some(max)) = (value.as_str(), schema["maxLength"].as_u64()) {
        if (s.chars().count() as u64) > max {
            return Err(format!("`{name}` must have at most {max} character(s)"));
        }
    }
    if let Some(items) = value.as_array() {
        let len = items.len() as u64;
        if schema["minItems"].as_u64().is_some_and(|min| len < min)
            || schema["maxItems"].as_u64().is_some_and(|max| len > max)
        {
            return Err(format!("`{name}` has the wrong number of items ({len})"));
        }
        if let Some(item_schema) = schema.get("items") {
            for (i, item) in items.iter().enumerate() {
                validate(item_schema, item, &format!("{name}[{i}]"))?;
            }
        }
    }
    if let Some(object) = value.as_object() {
        let at = |key: &str| match path {
            "" => key.to_string(),
            _ => format!("{path}.{key}"),
        };
        for key in schema["required"].as_array().into_iter().flatten() {
            let key = key.as_str().unwrap_or_default();
            if !object.contains_key(key) {
                return Err(format!("missing required argument `{}`", at(key)));
            }
        }
        for (key, item) in object {
            match schema["properties"].get(key) {
                Some(property) => validate(property, item, &at(key))?,
                None if schema["additionalProperties"] == Value::Bool(false) => {
                    let known: Vec<&str> = schema["properties"]
                        .as_object()
                        .into_iter()
                        .flat_map(|p| p.keys().map(String::as_str))
                        .collect();
                    let expected = if known.is_empty() {
                        "none".to_string()
                    } else {
                        known.join(", ")
                    };
                    return Err(format!(
                        "unknown argument `{}` (expected: {expected})",
                        at(key)
                    ));
                }
                None => {}
            }
        }
    }
    Ok(())
}

fn integer(v: &Value) -> Option<i128> {
    v.as_u64()
        .map(i128::from)
        .or_else(|| v.as_i64().map(i128::from))
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
