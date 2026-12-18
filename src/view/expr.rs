//! Constructors for standard view expressions and JSON Pointer segments.

use serde_json::{Value, json};

pub fn path(pointer: &str) -> Value {
    json!({"@path": pointer})
}

/// Read a JSON Pointer from the innermost repeated item.
pub fn item(pointer: &str) -> Value {
    json!({"@item": pointer})
}

pub fn eq(left: Value, right: impl Into<Value>) -> Value {
    json!({"@call": "eq", "args": {"left": left, "right": right.into()}})
}

/// Whether `left` is less than `right`; false unless both are finite numbers.
pub fn lt(left: Value, right: impl Into<Value>) -> Value {
    comparison("lt", left, right.into())
}

/// Whether `left` is less than or equal to `right`; false unless both are finite numbers.
pub fn lte(left: Value, right: impl Into<Value>) -> Value {
    comparison("lte", left, right.into())
}

/// Whether `left` is greater than `right`; false unless both are finite numbers.
pub fn gt(left: Value, right: impl Into<Value>) -> Value {
    comparison("gt", left, right.into())
}

/// Whether `left` is greater than or equal to `right`; false unless both are finite numbers.
pub fn gte(left: Value, right: impl Into<Value>) -> Value {
    comparison("gte", left, right.into())
}

fn comparison(name: &str, left: Value, right: Value) -> Value {
    json!({"@call": name, "args": {"left": left, "right": right}})
}

pub fn contains(items: Value, item: impl Into<Value>) -> Value {
    json!({"@call": "contains", "args": {"items": items, "item": item.into()}})
}

/// Whether `value` is present and non-empty.
pub fn required(value: Value) -> Value {
    json!({"@call": "required", "args": {"value": value}})
}

pub fn if_else(condition: Value, then: impl Into<Value>, otherwise: impl Into<Value>) -> Value {
    json!({"@call": "if", "args": {"condition": condition, "then": then.into(), "else": otherwise.into()}})
}

/// Escape one JSON Pointer segment according to RFC 6901.
pub fn pointer_escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_standard_expressions_with_escaped_paths() {
        let reference = path(&format!("/{}", pointer_escape("a~/b")));
        assert_eq!(reference, json!({"@path": "/a~0~1b"}));
        assert_eq!(
            if_else(
                contains(reference.clone(), "x"),
                required(reference.clone()),
                eq(reference.clone(), "")
            ),
            json!({"@call":"if","args":{
                "condition":{"@call":"contains","args":{"items":{"@path":"/a~0~1b"},"item":"x"}},
                "then":{"@call":"required","args":{"value":{"@path":"/a~0~1b"}}},
                "else":{"@call":"eq","args":{"left":{"@path":"/a~0~1b"},"right":""}}
            }})
        );
        assert_eq!(
            [
                lt(reference.clone(), 1),
                lte(reference.clone(), 1),
                gt(reference.clone(), 0),
                gte(reference, 0)
            ],
            [
                json!({"@call":"lt","args":{"left":{"@path":"/a~0~1b"},"right":1}}),
                json!({"@call":"lte","args":{"left":{"@path":"/a~0~1b"},"right":1}}),
                json!({"@call":"gt","args":{"left":{"@path":"/a~0~1b"},"right":0}}),
                json!({"@call":"gte","args":{"left":{"@path":"/a~0~1b"},"right":0}}),
            ]
        );
    }
}
