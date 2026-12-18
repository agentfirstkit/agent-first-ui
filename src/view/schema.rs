//! The catalog as typed data, and the explicit check of a value against it.
//!
//! The catalog is one JSON file and the only statement of what a component, a
//! property, a value or a function may be. This module reads that file once
//! into [`Schema`] nodes, a closed set of constraints, and judges a value
//! against them in plain Rust. It is deliberately not a general JSON Schema
//! implementation: it knows the keywords the catalog is written with, treats a
//! keyword it does not know as a catalog that cannot be loaded, and never
//! carries a copy of a property table of its own.
//!
//! A fault names where it is and which rule broke, never the value that broke it.

use super::ViewViolation;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Words a node may carry that explain it and do not constrain a value.
const ANNOTATIONS: &[&str] = &[
    "$comment",
    "default",
    "description",
    "discriminator",
    "examples",
    "return_type",
    "title",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Array,
    String,
    Number,
    Integer,
    Boolean,
    Null,
}

impl Kind {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "object" => Self::Object,
            "array" => Self::Array,
            "string" => Self::String,
            "number" => Self::Number,
            "integer" => Self::Integer,
            "boolean" => Self::Boolean,
            "null" => Self::Null,
            _ => return None,
        })
    }

    fn holds(self, value: &Value) -> bool {
        match self {
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::String => value.is_string(),
            Self::Number => value.is_number(),
            Self::Integer => value
                .as_f64()
                .is_some_and(|number| number.is_finite() && number.fract() == 0.0),
            Self::Boolean => value.is_boolean(),
            Self::Null => value.is_null(),
        }
    }
}

/// What a string must look like beyond being a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Date,
    Time,
    DateTime,
    Uri,
    /// An opaque protocol key bounded by UTF-8 length and forbidden code points.
    OpaqueKey,
    /// A key of a literal object: `@` opens a binding or a call, `@@` writes a literal `@`.
    LiteralKey,
    JsonPointer,
}

impl Format {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "date" => Self::Date,
            "time" => Self::Time,
            "date-time" => Self::DateTime,
            "uri" => Self::Uri,
            "opaque-key" => Self::OpaqueKey,
            "literal-key" => Self::LiteralKey,
            "json-pointer" => Self::JsonPointer,
            _ => return None,
        })
    }

    fn holds(self, text: &str) -> bool {
        match self {
            Self::Date => is_date(text),
            Self::Time => is_time(text),
            Self::DateTime => text
                .split_once(['T', 't'])
                .is_some_and(|(date, time)| is_date(date) && is_time(time)),
            Self::Uri => url::Url::parse(text).is_ok(),
            Self::OpaqueKey => crate::validate_key("component", text).is_ok(),
            Self::LiteralKey => !text.starts_with('@') || text.starts_with("@@"),
            Self::JsonPointer => {
                (text.is_empty() || text.starts_with('/'))
                    && text
                        .split('~')
                        .skip(1)
                        .all(|part| part.starts_with(['0', '1']))
            }
        }
    }
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = &text[range];
        if part.bytes().all(|byte| byte.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=longest).contains(&day)
}

/// An RFC 3339 full time: `HH:MM:SS`, an optional fraction, and the offset.
fn is_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 9 || bytes[2] != b':' || bytes[5] != b':' {
        return false;
    }
    let number = |from: usize| -> Option<u32> {
        let part = text.get(from..from + 2)?;
        if part.bytes().all(|byte| byte.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (Some(hour), Some(minute), Some(second)) = (number(0), number(3), number(6)) else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    let mut rest = &text[8..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        rest = &fraction[digits..];
    }
    if matches!(rest, "Z" | "z") {
        return true;
    }
    let Some(offset) = rest.strip_prefix(['+', '-']) else {
        return false;
    };
    let Some((hours, minutes)) = offset.split_once(':') else {
        return false;
    };
    let two = |part: &str, limit: u32| {
        part.len() == 2
            && part.bytes().all(|byte| byte.is_ascii_digit())
            && part.parse::<u32>().is_ok_and(|n| n <= limit)
    };
    two(hours, 23) && two(minutes, 59)
}

#[derive(Debug, Clone, Default)]
enum Additional {
    /// Properties nothing names are not this schema's business.
    #[default]
    Open,
    /// Properties nothing names are refused.
    Forbidden,
    /// Properties nothing names must satisfy this schema.
    Schema(Box<Schema>),
}

/// One node of the catalog: the constraints a value at that place must meet.
#[derive(Debug, Clone, Default)]
pub(crate) struct Schema {
    reference: Option<String>,
    kinds: Vec<Kind>,
    constant: Option<Value>,
    options: Option<Vec<Value>>,
    properties: BTreeMap<String, Schema>,
    property_names: Option<Box<Schema>>,
    required: Vec<String>,
    additional: Additional,
    /// `unevaluatedProperties: false`: a property no applicable branch named is refused.
    closed: bool,
    items: Option<Box<Schema>>,
    min_items: Option<usize>,
    min_properties: Option<usize>,
    min_length: Option<usize>,
    minimum: Option<f64>,
    exclusive_minimum: Option<f64>,
    maximum: Option<f64>,
    format: Option<Format>,
    all_of: Vec<Schema>,
    any_of: Vec<Schema>,
    one_of: Vec<Schema>,
    not: Option<Box<Schema>>,
    when: Option<Box<(Schema, Schema)>>,
}

impl Schema {
    fn parse(node: &Value, refs: &mut Vec<String>) -> Result<Self, String> {
        let Some(node) = node.as_object() else {
            return Err("a schema is an object".to_owned());
        };
        let mut schema = Self::default();
        for (key, value) in node {
            let list = |value: &Value, refs: &mut Vec<String>| -> Result<Vec<Self>, String> {
                value
                    .as_array()
                    .ok_or_else(|| format!("`{key}` is a list of schemas"))?
                    .iter()
                    .map(|item| Self::parse(item, refs))
                    .collect()
            };
            let count = |value: &Value| {
                value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| format!("`{key}` is a whole number"))
            };
            let number =
                |value: &Value| value.as_f64().ok_or_else(|| format!("`{key}` is a number"));
            match key.as_str() {
                "$ref" => {
                    let target = value
                        .as_str()
                        .and_then(|target| target.strip_prefix('#'))
                        .filter(|target| is_known_place(target))
                        .ok_or("`$ref` names a place inside the catalog")?;
                    refs.push(target.to_owned());
                    schema.reference = Some(target.to_owned());
                }
                "type" => {
                    let words: Vec<&str> = match value {
                        Value::String(word) => vec![word],
                        Value::Array(words) => words
                            .iter()
                            .map(|word| word.as_str().ok_or("`type` names types"))
                            .collect::<Result<_, _>>()?,
                        _ => return Err("`type` names a type or a list of types".to_owned()),
                    };
                    schema.kinds = words
                        .into_iter()
                        .map(|word| Kind::parse(word).ok_or_else(|| format!("type `{word}`")))
                        .collect::<Result<_, _>>()?;
                }
                "const" => schema.constant = Some(value.clone()),
                "enum" => {
                    schema.options = Some(value.as_array().ok_or("`enum` is a list")?.clone());
                }
                "properties" => {
                    for (name, property) in value.as_object().ok_or("`properties` is an object")? {
                        schema
                            .properties
                            .insert(name.clone(), Self::parse(property, refs)?);
                    }
                }
                "propertyNames" => {
                    schema.property_names = Some(Box::new(Self::parse(value, refs)?));
                }
                "required" => {
                    schema.required = value
                        .as_array()
                        .ok_or("`required` is a list")?
                        .iter()
                        .map(|name| name.as_str().map(str::to_owned))
                        .collect::<Option<_>>()
                        .ok_or("`required` names properties")?;
                }
                "additionalProperties" => {
                    schema.additional = match value {
                        Value::Bool(false) => Additional::Forbidden,
                        Value::Bool(true) => Additional::Open,
                        other => Additional::Schema(Box::new(Self::parse(other, refs)?)),
                    };
                }
                "unevaluatedProperties" => match value {
                    Value::Bool(false) => schema.closed = true,
                    _ => return Err("`unevaluatedProperties` is only ever false".to_owned()),
                },
                "items" => schema.items = Some(Box::new(Self::parse(value, refs)?)),
                "minItems" => schema.min_items = Some(count(value)?),
                "minProperties" => schema.min_properties = Some(count(value)?),
                "minLength" => schema.min_length = Some(count(value)?),
                "minimum" => schema.minimum = Some(number(value)?),
                "exclusiveMinimum" => schema.exclusive_minimum = Some(number(value)?),
                "maximum" => schema.maximum = Some(number(value)?),
                "format" => {
                    schema.format = Some(
                        value
                            .as_str()
                            .and_then(Format::parse)
                            .ok_or("`format` names a format this crate checks")?,
                    );
                }
                "allOf" => schema.all_of = list(value, refs)?,
                "anyOf" => schema.any_of = list(value, refs)?,
                "oneOf" => schema.one_of = list(value, refs)?,
                "not" => schema.not = Some(Box::new(Self::parse(value, refs)?)),
                "if" | "then" => {}
                other if ANNOTATIONS.contains(&other) => {}
                other => return Err(format!("`{other}` is not a keyword this crate checks")),
            }
        }
        match (node.get("if"), node.get("then")) {
            (Some(condition), Some(then)) => {
                schema.when = Some(Box::new((
                    Self::parse(condition, refs)?,
                    Self::parse(then, refs)?,
                )));
            }
            (None, None) => {}
            _ => return Err("`if` and `then` come together".to_owned()),
        }
        Ok(schema)
    }
}

/// The tables of the catalog: the messages by who produces them (the Provider, the session, the
/// renderer), the components, the functions, and the shared types.
const TABLES: [&str; 6] = [
    "authored",
    "session",
    "renderer",
    "components",
    "functions",
    "$defs",
];

/// A place a `$ref` may name: one of the tables, then a name.
fn is_known_place(pointer: &str) -> bool {
    TABLES.iter().any(|table| {
        pointer
            .strip_prefix('/')
            .and_then(|rest| rest.strip_prefix(table))
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|name| !name.is_empty() && !name.contains('/'))
    })
}

/// A catalog read into typed schemas, every reference of which resolves.
#[derive(Debug, Clone)]
pub(crate) struct Catalog {
    schemas: BTreeMap<String, Schema>,
    /// The kinds a message a Provider writes may be, as the `authored` table names them.
    authored_kinds: Vec<String>,
}

impl Catalog {
    /// Read the catalog document. A node this crate cannot judge, or a reference that leads
    /// nowhere, is a catalog that cannot be used, said once here rather than found by a view.
    pub(crate) fn parse(document: &Value) -> Result<Self, String> {
        let mut schemas = BTreeMap::new();
        let mut refs = Vec::new();
        for table in TABLES {
            for (name, node) in document[table].as_object().into_iter().flatten() {
                let schema = Schema::parse(node, &mut refs)
                    .map_err(|reason| format!("/{table}/{name}: {reason}"))?;
                schemas.insert(format!("/{table}/{name}"), schema);
            }
        }
        for target in refs {
            if !schemas.contains_key(&target) {
                return Err(format!("`#{target}` is not defined"));
            }
        }
        let authored_kinds: Vec<String> = document["authored"]
            .as_object()
            .into_iter()
            .flat_map(|table| table.keys().cloned())
            .collect();
        if authored_kinds.is_empty() {
            return Err("`#/authored` names no message kind".to_owned());
        }
        Ok(Self {
            schemas,
            authored_kinds,
        })
    }

    /// The kinds a message a Provider writes may be: the names of the `authored` table.
    pub(crate) fn authored_kinds(&self) -> &[String] {
        &self.authored_kinds
    }

    /// Judge `value`, which stands at `at`, against the schema at `place` in the catalog, a
    /// pointer such as `/authored/replace`, `/renderer/edit` or `/$defs/Component`.
    pub(crate) fn check_at(
        &self,
        place: &str,
        value: &Value,
        at: &str,
    ) -> Result<(), ViewViolation> {
        let Some(schema) = self.schemas.get(place) else {
            return Err(ViewViolation {
                code: "view_catalog_invalid",
                path: String::new(),
                message: format!("The catalog does not define `#{place}`"),
            });
        };
        self.judge(schema, value, at)
    }

    fn judge(&self, schema: &Schema, value: &Value, at: &str) -> Result<(), ViewViolation> {
        let mut evaluated = BTreeSet::new();
        self.check(schema, value, at, &mut evaluated)
            .map_err(|fault| fault.0)
    }

    fn resolve(&self, target: &str) -> &Schema {
        // Every reference was found defined when the catalog was read.
        static NOTHING: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
        self.schemas
            .get(target)
            .unwrap_or_else(|| NOTHING.get_or_init(Schema::default))
    }

    /// The branches of a union once nested unions and references are flattened.
    fn leaves<'a>(&'a self, schema: &'a Schema, found: &mut Vec<&'a Schema>) {
        if let Some(target) = &schema.reference {
            self.leaves(self.resolve(target), found);
        } else if !schema.one_of.is_empty() && schema.properties.is_empty() {
            for branch in &schema.one_of {
                self.leaves(branch, found);
            }
        } else {
            found.push(schema);
        }
    }

    /// The property that tells the branches of a union apart, when every branch pins it to a
    /// constant: a component by its `component`, a function by its `@call`. Choosing the one
    /// branch it names is the same rule as trying each, without trying each.
    fn discriminator<'a>(&'a self, branches: &'a [Schema]) -> Option<(String, Vec<&'a Schema>)> {
        let mut leaves = Vec::new();
        for branch in branches {
            self.leaves(branch, &mut leaves);
        }
        let first = leaves.first()?;
        let key = first
            .properties
            .iter()
            .find(|(key, property)| {
                property.constant.is_some()
                    && leaves.iter().all(|leaf| {
                        leaf.properties
                            .get(*key)
                            .is_some_and(|other| other.constant.is_some())
                    })
            })
            .map(|(key, _)| key.clone())?;
        Some((key, leaves))
    }

    fn check(
        &self,
        schema: &Schema,
        value: &Value,
        at: &str,
        evaluated: &mut BTreeSet<String>,
    ) -> Result<(), Fault> {
        if let Some(target) = &schema.reference {
            self.check(self.resolve(target), value, at, evaluated)?;
        }
        if !schema.kinds.is_empty() && !schema.kinds.iter().any(|kind| kind.holds(value)) {
            return Err(Fault::value(at, "type"));
        }
        if schema
            .constant
            .as_ref()
            .is_some_and(|constant| constant != value)
        {
            return Err(Fault::value(at, "const"));
        }
        if schema
            .options
            .as_ref()
            .is_some_and(|options| !options.contains(value))
        {
            return Err(Fault::value(at, "enum"));
        }
        if let Some(text) = value.as_str() {
            if schema
                .min_length
                .is_some_and(|least| text.chars().count() < least)
            {
                return Err(Fault::value(at, "minLength"));
            }
            if schema.format.is_some_and(|format| !format.holds(text)) {
                return Err(match schema.format {
                    Some(Format::OpaqueKey) => Fault::coded(
                        "view_component_id_invalid",
                        at,
                        "Component id must be a non-empty key of at most 256 UTF-8 bytes without whitespace or control characters",
                    ),
                    _ => Fault::value(at, "format"),
                });
            }
        }
        if let Some(number) = value.as_f64().filter(|_| value.is_number()) {
            if schema.minimum.is_some_and(|least| number < least) {
                return Err(Fault::value(at, "minimum"));
            }
            if schema
                .exclusive_minimum
                .is_some_and(|least| number <= least)
            {
                return Err(Fault::value(at, "exclusiveMinimum"));
            }
            if schema.maximum.is_some_and(|most| number > most) {
                return Err(Fault::value(at, "maximum"));
            }
        }
        if let Some(items) = value.as_array() {
            if schema.min_items.is_some_and(|least| items.len() < least) {
                return Err(Fault::value(at, "minItems"));
            }
            if let Some(each) = &schema.items {
                for (index, item) in items.iter().enumerate() {
                    self.check(each, item, &format!("{at}/{index}"), &mut BTreeSet::new())?;
                }
            }
        }
        // A property the schema closed its own set against is named before one it lacks, and
        // before the branches of the union it is written as are tried.
        if let Some(object) = value.as_object()
            && matches!(schema.additional, Additional::Forbidden)
            && let Some(name) = object
                .keys()
                .find(|name| !schema.properties.contains_key(*name))
        {
            return Err(Fault::unknown_property(at, name));
        }
        for branch in &schema.all_of {
            self.check(branch, value, at, evaluated)?;
        }
        if !schema.one_of.is_empty() {
            self.check_one_of(schema, value, at, evaluated)?;
        }
        if !schema.any_of.is_empty() {
            let mut matched = false;
            for branch in &schema.any_of {
                let mut seen = BTreeSet::new();
                if self.check(branch, value, at, &mut seen).is_ok() {
                    evaluated.extend(seen);
                    matched = true;
                }
            }
            if !matched {
                return Err(self
                    .intended(&schema.any_of, value)
                    .and_then(|branch| self.check(branch, value, at, &mut BTreeSet::new()).err())
                    .unwrap_or_else(|| self.none_of_required(&schema.any_of, at)));
            }
        }
        if let Some(forbidden) = &schema.not
            && self
                .check(forbidden, value, at, &mut BTreeSet::new())
                .is_ok()
        {
            return Err(Fault::value(at, "not"));
        }
        if let Some(rule) = &schema.when {
            let (condition, then) = (&rule.0, &rule.1);
            if self
                .check(condition, value, at, &mut BTreeSet::new())
                .is_ok()
            {
                self.check(then, value, at, evaluated)?;
            }
        }
        if let Some(object) = value.as_object() {
            if schema
                .min_properties
                .is_some_and(|least| object.len() < least)
            {
                return Err(Fault::value(at, "minProperties"));
            }
            for name in &schema.required {
                if !object.contains_key(name) {
                    return Err(Fault::coded(
                        "view_property_missing",
                        &format!("{at}/{}", escape(name)),
                        "Component or value lacks a property the catalog requires",
                    ));
                }
            }
            for (name, rule) in &schema.properties {
                if let Some(property) = object.get(name) {
                    evaluated.insert(name.clone());
                    self.check(
                        rule,
                        property,
                        &format!("{at}/{}", escape(name)),
                        &mut BTreeSet::new(),
                    )?;
                }
            }
            if let Some(names) = &schema.property_names {
                for name in object.keys() {
                    self.check(
                        names,
                        &Value::String(name.clone()),
                        &format!("{at}/{}", escape(name)),
                        &mut BTreeSet::new(),
                    )?;
                }
            }
            match &schema.additional {
                Additional::Open => {}
                Additional::Forbidden => {}
                Additional::Schema(rule) => {
                    for (name, property) in object {
                        if !schema.properties.contains_key(name) {
                            evaluated.insert(name.clone());
                            self.check(
                                rule,
                                property,
                                &format!("{at}/{}", escape(name)),
                                &mut BTreeSet::new(),
                            )?;
                        }
                    }
                }
            }
            if schema.closed
                && let Some(name) = object.keys().find(|name| !evaluated.contains(*name))
            {
                return Err(Fault::unknown_property(at, name));
            }
        }
        Ok(())
    }

    /// A union none of whose branches held. When the branches only name properties, one of
    /// which the value must have, the fault names where the first of them would stand.
    fn none_of_required(&self, branches: &[Schema], at: &str) -> Fault {
        let names: Vec<&str> = branches
            .iter()
            .filter(|branch| branch.properties.is_empty() && branch.reference.is_none())
            .filter_map(|branch| branch.required.first().map(String::as_str))
            .collect();
        match names.first() {
            Some(first) if names.len() == branches.len() => Fault::coded(
                "view_property_missing",
                &format!("{at}/{}", escape(first)),
                &format!(
                    "Component needs at least one of the properties {}",
                    names.join(", ")
                ),
            ),
            _ => Fault::value(at, "anyOf"),
        }
    }

    fn check_one_of(
        &self,
        schema: &Schema,
        value: &Value,
        at: &str,
        evaluated: &mut BTreeSet<String>,
    ) -> Result<(), Fault> {
        if let Some((key, leaves)) = self.discriminator(&schema.one_of)
            && let Some(object) = value.as_object()
        {
            let place = format!("{at}/{}", escape(&key));
            let Some(name) = object.get(&key) else {
                return Err(Fault::coded(
                    "view_property_missing",
                    &place,
                    "Component or value lacks a property the catalog requires",
                ));
            };
            let Some(name) = name.as_str() else {
                return Err(Fault::value(&place, "type"));
            };
            if crate::reserved::is_namespaced_name(name) {
                return Err(Fault::coded(
                    "view_name_namespaced",
                    &place,
                    "A name with a namespace prefix is not in this catalog: bare names belong to AFUI and prefixed names are not accepted",
                ));
            }
            let chosen = leaves.iter().find(|leaf| {
                leaf.properties
                    .get(&key)
                    .and_then(|property| property.constant.as_ref())
                    .and_then(Value::as_str)
                    == Some(name)
            });
            return match chosen {
                Some(leaf) => self.check(leaf, value, at, evaluated),
                None => Err(match key.as_str() {
                    "component" => Fault::coded(
                        "view_component_unknown",
                        &place,
                        "Component is not in the catalog",
                    ),
                    "@call" => Fault::coded(
                        "view_function_unknown",
                        &place,
                        "Function is not in the catalog",
                    ),
                    _ => Fault::coded(
                        "view_variant_unknown",
                        &place,
                        "Value names a variant the catalog does not define",
                    ),
                }),
            };
        }
        let mut matches = 0;
        for branch in &schema.one_of {
            let mut seen = BTreeSet::new();
            if self.check(branch, value, at, &mut seen).is_ok() {
                matches += 1;
                evaluated.extend(seen);
            }
        }
        if matches == 1 {
            return Ok(());
        }
        // None fit: the branch the value is plainly written as says what is wrong with it.
        Err(self
            .intended(&schema.one_of, value)
            .filter(|_| matches == 0)
            .and_then(|branch| self.check(branch, value, at, &mut BTreeSet::new()).err())
            .unwrap_or_else(|| {
                if matches == 0 {
                    self.none_of_required(&schema.one_of, at)
                } else {
                    Fault::value(at, "oneOf")
                }
            }))
    }

    /// The one branch of a union an object is plainly written as: it names every property that
    /// branch requires, and no other branch with requirements is named by it.
    fn intended<'a>(&'a self, branches: &'a [Schema], value: &Value) -> Option<&'a Schema> {
        let object = value.as_object()?;
        let mut named = branches.iter().filter(|branch| {
            let mut leaves = Vec::new();
            self.leaves(branch, &mut leaves);
            leaves.iter().any(|leaf| {
                !leaf.required.is_empty()
                    && leaf.required.iter().all(|name| object.contains_key(name))
            })
        });
        let only = named.next()?;
        named.next().is_none().then_some(only)
    }
}

fn escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// A rule a value broke, where. Carried up as the one result of a check.
struct Fault(ViewViolation);

impl Fault {
    fn coded(code: &'static str, at: &str, message: &str) -> Self {
        Self(ViewViolation {
            code,
            path: at.to_owned(),
            message: message.to_owned(),
        })
    }

    fn value(at: &str, constraint: &str) -> Self {
        Self::coded(
            "view_value_invalid",
            at,
            &format!("Value violates schema constraint {constraint}"),
        )
    }

    fn unknown_property(at: &str, name: &str) -> Self {
        Self::coded(
            "view_property_unknown",
            &format!("{at}/{}", escape(name)),
            "Property is not defined for this component or value",
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog(extra: Value) -> Result<Catalog, String> {
        let mut document = json!({
            "version": "1.0",
            "authored": {
                "put": {"type":"object","properties":{"put":{"$ref":"#/$defs/Component"}},"required":["put"]},
            },
            "components": {},
            "functions": {},
            "$defs": {
                "ComponentCommon": {"type":"object","properties":{"id":{"type":"string"}},"required":["id"]},
                "anyComponent": {"oneOf":[{"$ref":"#/components/Box"}]},
                "Component": {
                    "allOf":[{"$ref":"#/$defs/ComponentCommon"},{"$ref":"#/$defs/anyComponent"}],
                    "unevaluatedProperties":false,
                },
            },
        });
        document["components"]["Box"] = json!({
            "type":"object","properties":{"component":{"const":"Box"}},"required":["component"],
        });
        for (key, value) in extra.as_object().unwrap() {
            document["$defs"][key] = value.clone();
        }
        Catalog::parse(&document)
    }

    #[test]
    fn a_catalog_that_cannot_be_judged_is_refused_when_it_is_read() {
        for (node, reason) in [
            (json!({"pattern":"^a"}), "not a keyword"),
            (json!({"uniqueItems":true}), "not a keyword"),
            (json!({"patternProperties":{}}), "not a keyword"),
            (json!({"type":"thing"}), "type `thing`"),
            (json!({"type":7}), "`type`"),
            (json!({"format":"email"}), "`format`"),
            (json!({"$ref":"#/$defs/Nowhere"}), "not defined"),
            (json!({"$ref":"other.json#/$defs/X"}), "inside the catalog"),
            (json!({"$ref":"#/$defs/a/b"}), "inside the catalog"),
            (json!({"if":{"type":"string"}}), "come together"),
            (json!({"unevaluatedProperties":true}), "only ever false"),
            (json!({"required":[1]}), "required"),
            (json!({"enum":"a"}), "enum"),
        ] {
            let refused = catalog(json!({"Probe": node.clone()})).unwrap_err();
            assert!(refused.contains(reason), "{node}: {refused}");
        }
        // Annotations explain a node and are not constraints.
        catalog(json!({"Probe":{"type":"string","description":"d","default":"x","return_type":"string"}}))
            .unwrap();
    }

    #[test]
    fn the_catalog_names_the_kinds_a_message_may_be() {
        let mut document = json!({"version":"1.0","components":{},"functions":{},"$defs":{}});
        assert!(Catalog::parse(&document).unwrap_err().contains("authored"));
        document["authored"] = json!({"ping":{"type":"object","required":["ping"]}});
        let catalog = Catalog::parse(&document).unwrap();
        assert_eq!(catalog.authored_kinds(), ["ping"]);
        catalog
            .check_at("/authored/ping", &json!({"ping":1}), "/0")
            .unwrap();
        let fault = catalog
            .check_at("/authored/pong", &json!({}), "/0")
            .unwrap_err();
        assert_eq!(fault.code, "view_catalog_invalid");
    }

    #[test]
    fn a_union_is_decided_by_the_property_that_names_its_branch_and_closes_the_object() {
        let catalog = catalog(json!({})).unwrap();
        catalog
            .check_at(
                "/$defs/Component",
                &json!({"id":"a","component":"Box"}),
                "/c",
            )
            .unwrap();
        let refused = |component: Value| {
            let fault = catalog
                .check_at("/$defs/Component", &component, "/c")
                .unwrap_err();
            (fault.code, fault.path)
        };
        assert_eq!(
            refused(json!({"id":"a","component":"Bag"})),
            ("view_component_unknown", "/c/component".to_owned())
        );
        assert_eq!(
            refused(json!({"id":"a"})),
            ("view_property_missing", "/c/component".to_owned())
        );
        assert_eq!(
            refused(json!({"id":"a","component":3})),
            ("view_value_invalid", "/c/component".to_owned())
        );
        assert_eq!(
            refused(json!({"component":"Box"})),
            ("view_property_missing", "/c/id".to_owned())
        );
        assert_eq!(
            refused(json!({"id":"a","component":"Box","extra~/":1})),
            ("view_property_unknown", "/c/extra~0~1".to_owned())
        );
        assert_eq!(
            refused(json!("Box")),
            ("view_value_invalid", "/c".to_owned())
        );
    }

    #[test]
    fn component_common_defines_visibility_for_all_components() {
        let document: Value =
            serde_json::from_str(include_str!("../../spec/afui-view-v1/catalog.json")).unwrap();
        let catalog = Catalog::parse(&document).unwrap();
        for entry in document["components"].as_object().unwrap().values() {
            assert!(entry["properties"].get("visible").is_none());
        }
        let component =
            json!({"id": "status", "component": "Text", "text": "Ready", "visible": false});
        assert!(
            catalog
                .check_at("/$defs/Component", &component, "/c")
                .is_ok()
        );
    }

    #[test]
    fn the_formats_the_catalog_names_are_checked_as_their_standards_say() {
        for good in ["2026-11-28", "2024-02-29", "1999-12-31"] {
            assert!(is_date(good), "{good}");
        }
        for bad in [
            "2026-13-01",
            "2026-02-29",
            "2026-00-10",
            "2026-1-01",
            "26-11-28",
            "2026-11-28 ",
            "2026/11/28",
        ] {
            assert!(!is_date(bad), "{bad}");
        }
        for good in [
            "10:00:00Z",
            "10:00:00.5+13:00",
            "23:59:60z",
            "00:00:00-00:30",
        ] {
            assert!(is_time(good), "{good}");
        }
        for bad in [
            "10:00",
            "10:00:00",
            "24:00:00Z",
            "10:60:00Z",
            "10:00:00.Z",
            "10:00:00+1300",
            "10:00:00+24:00",
        ] {
            assert!(!is_time(bad), "{bad}");
        }
        for good in ["2026-11-28T10:00:00Z", "2026-11-28t10:00:00+13:00"] {
            assert!(Format::DateTime.holds(good), "{good}");
        }
        for bad in [
            "2026-11-28",
            "2026-11-28 10:00:00Z",
            "T10:00:00Z",
            "2026-11-28T10:00:00",
        ] {
            assert!(!Format::DateTime.holds(bad), "{bad}");
        }
        assert!(Format::Uri.holds("https://example.invalid/a"));
        assert!(!Format::Uri.holds("/relative/path"));
        assert!(Format::LiteralKey.holds("name") && Format::LiteralKey.holds("@@at"));
        assert!(!Format::LiteralKey.holds("@path") && !Format::LiteralKey.holds("@"));
    }
}
