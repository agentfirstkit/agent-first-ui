//! One version model for every contract AFUI defines.
//!
//! A contract is a version, `major.minor`, and a set of named extensions, each
//! with its own version. Versions are totally ordered within a major version
//! and the minor version only grows by adding: an implementation of `1.3`
//! handles everything written for `1.0` through `1.3` and nothing written for
//! `1.4`, and a different major version shares nothing. Extensions are not
//! ordered against each other; each is held to the same rule on its own.
//!
//! The View catalog, the session protocol, the script protocol, a frontend
//! override's API and the tool manifest are all versioned this way, and
//! whether one side satisfies the other is decided here and nowhere else:
//! [`UiVersion::satisfies`] compares two versions and [`UiContract::unmet_by`]
//! judges a whole contract, all or nothing.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};

/// A template's input and result contract, identified by name and version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TemplateContract {
    #[schemars(extend("format" = "opaque-key"))]
    #[serde(deserialize_with = "deserialize_contract_name")]
    pub name: String,
    pub version: UiVersion,
}

fn deserialize_contract_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    crate::validate_key("contract", &name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

impl TemplateContract {
    /// Whether a template declaring `self` serves a caller written for `expected`.
    #[must_use]
    pub fn satisfies(&self, expected: &Self) -> bool {
        self.name == expected.name && self.version.satisfies(expected.version)
    }
}

impl fmt::Display for TemplateContract {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?} version {}", self.name, self.version)
    }
}

/// A contract version: a major and a minor number, written `major.minor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UiVersion {
    pub major: u32,
    pub minor: u32,
}

impl UiVersion {
    #[must_use]
    pub const fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }

    /// Whether an implementation of `self` handles what is written for
    /// `required`: the same major version, and a minor version at least as
    /// high.
    #[must_use]
    pub fn satisfies(self, required: Self) -> bool {
        self.major == required.major && self.minor >= required.minor
    }
}

impl fmt::Display for UiVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for UiVersion {
    type Err = String;

    /// Two decimal numbers joined by one dot, nothing else.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        };
        text.split_once('.')
            .and_then(|(major, minor)| Some(Self::new(number(major)?, number(minor)?)))
            .ok_or_else(|| format!("expected a version written major.minor, found {text:?}"))
    }
}

impl Serialize for UiVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for UiVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for UiVersion {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "UiVersion".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^[0-9]+\\.[0-9]+$",
            "description": "A contract version, major.minor."
        })
    }
}

/// A contract: its version and the extensions used with it, each named once
/// by an opaque key and versioned on its own. Use `namespace:name` to avoid collisions.
///
/// The same shape says what one side needs and what the other implements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UiContract {
    pub version: UiVersion,
    /// Each extension's opaque key to its version. Empty for the contract
    /// alone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, UiVersion>,
}

/// One thing an implementation lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiContractMissing {
    /// The contract's version: what is required and what was offered.
    Version {
        requires: UiVersion,
        offered: UiVersion,
    },
    /// An extension: what is required and what was offered, if anything.
    Extension {
        name: String,
        requires: UiVersion,
        offered: Option<UiVersion>,
    },
}

impl UiContractMissing {
    /// The item as a refusal carries it, so a peer can act on it without
    /// reading words.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Version { requires, offered } => {
                json!({"kind": "version", "requires": requires, "offered": offered})
            }
            Self::Extension {
                name,
                requires,
                offered,
            } => {
                json!({"kind": "extension", "name": name, "requires": requires, "offered": offered})
            }
        }
    }
}

/// Everything an implementation lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiContractMismatch {
    pub missing: Vec<UiContractMissing>,
}

impl UiContractMismatch {
    /// The missing items as JSON, the way a refusal carries them.
    #[must_use]
    pub fn missing_json(&self) -> Value {
        self.missing
            .iter()
            .map(UiContractMissing::to_json)
            .collect()
    }
}

impl UiContract {
    /// A contract at `version` with no extension.
    #[must_use]
    pub fn new(version: UiVersion) -> Self {
        Self {
            version,
            extensions: BTreeMap::new(),
        }
    }

    /// The same contract with `name` at `version` as well.
    #[must_use]
    pub fn with_extension(mut self, name: impl Into<String>, version: UiVersion) -> Self {
        self.extensions.insert(name.into(), version);
        self
    }

    /// Whether every extension name is a valid opaque key. A contract read
    /// from a peer that fails this is not a contract.
    pub fn validate(&self) -> crate::Result<()> {
        for name in self.extensions.keys() {
            crate::identifier::validate_key("extension", name)?;
        }
        Ok(())
    }

    /// Read a contract out of what a peer declared, or `None` when it is not one.
    #[must_use]
    pub fn from_declared(value: &Value) -> Option<Self> {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|contract| contract.validate().is_ok())
    }

    /// The contract as JSON, the way it travels in metadata and in a refusal.
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Whether `offered`, what an implementation provides, satisfies this
    /// contract, what is required; otherwise everything that is lacking.
    pub fn unmet_by(&self, offered: &Self) -> Result<(), UiContractMismatch> {
        let mut missing = Vec::new();
        if !offered.version.satisfies(self.version) {
            missing.push(UiContractMissing::Version {
                requires: self.version,
                offered: offered.version,
            });
        }
        for (name, requires) in &self.extensions {
            let have = offered.extensions.get(name).copied();
            if !have.is_some_and(|have| have.satisfies(*requires)) {
                missing.push(UiContractMissing::Extension {
                    name: name.clone(),
                    requires: *requires,
                    offered: have,
                });
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(UiContractMismatch { missing })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> UiVersion {
        text.parse().unwrap()
    }

    #[test]
    fn extension_names_are_opaque_keys() {
        let valid = contract("1.0", &[("item", "1.0"), ("urn:org:item", "2.0")]);
        assert!(valid.validate().is_ok());
        assert_eq!(
            UiContract::from_declared(&serde_json::to_value(&valid).unwrap()),
            Some(valid)
        );

        for name in ["", "two words", "invalid\u{0085}"] {
            let invalid = contract("1.0", &[(name, "1.0")]);
            assert!(matches!(
                invalid.validate(),
                Err(crate::Error::InvalidKey {
                    field: "extension",
                    ..
                })
            ));
            assert!(UiContract::from_declared(&serde_json::to_value(&invalid).unwrap()).is_none());
        }
    }

    fn contract(version: &str, extensions: &[(&str, &str)]) -> UiContract {
        extensions
            .iter()
            .fold(UiContract::new(v(version)), |contract, (name, version)| {
                contract.with_extension(*name, v(version))
            })
    }

    #[test]
    fn a_version_is_two_decimal_numbers_and_orders_by_both() {
        assert_eq!(v("1.12"), UiVersion::new(1, 12));
        assert_eq!(v("1.12").to_string(), "1.12");
        assert!(v("1.2") < v("1.10"));
        for bad in ["1", "1.", ".1", "1.x", "1.2.3", "v1.0", "-1.0", "1 .0", ""] {
            assert!(bad.parse::<UiVersion>().is_err(), "{bad}");
        }
        assert_eq!(serde_json::to_value(v("2.0")).unwrap(), json!("2.0"));
        assert!(serde_json::from_value::<UiVersion>(json!(1.0)).is_err());
    }

    #[test]
    fn a_higher_minor_version_satisfies_a_lower_one_and_another_major_never_does() {
        assert!(v("1.2").satisfies(v("1.2")));
        assert!(v("1.5").satisfies(v("1.2")));
        assert!(!v("1.1").satisfies(v("1.2")));
        assert!(!v("2.0").satisfies(v("1.0")));
        assert!(!v("1.0").satisfies(v("2.0")));
    }

    #[test]
    fn a_lower_minor_version_falls_short_by_the_minor() {
        let mismatch = contract("1.2", &[])
            .unmet_by(&contract("1.1", &[]))
            .unwrap_err();
        assert_eq!(
            mismatch.missing,
            [UiContractMissing::Version {
                requires: v("1.2"),
                offered: v("1.1")
            }]
        );
    }

    #[test]
    fn another_major_version_falls_short_whichever_way_it_differs() {
        for (required, offered) in [("1.0", "2.0"), ("2.0", "1.0")] {
            let mismatch = contract(required, &[])
                .unmet_by(&contract(offered, &[]))
                .unwrap_err();
            assert_eq!(
                mismatch.missing,
                [UiContractMissing::Version {
                    requires: v(required),
                    offered: v(offered),
                }]
            );
        }
    }

    #[test]
    fn a_missing_or_too_old_extension_falls_short_by_the_extension() {
        let wants = contract("1.0", &[("x:chart", "1.2")]);
        let none = wants.unmet_by(&contract("1.0", &[])).unwrap_err();
        assert_eq!(
            none.missing[0].to_json(),
            json!({"kind": "extension", "name": "x:chart", "requires": "1.2", "offered": null})
        );
        assert!(
            wants
                .unmet_by(&contract("1.0", &[("x:chart", "1.1")]))
                .is_err()
        );
        assert!(
            wants
                .unmet_by(&contract("1.0", &[("x:chart", "1.3")]))
                .is_ok()
        );
        assert!(
            wants
                .unmet_by(&contract("1.0", &[("x:chart", "2.0")]))
                .is_err()
        );
    }

    #[test]
    fn everything_lacking_is_listed_and_the_version_comes_first() {
        let mismatch = contract("1.2", &[("x:chart", "1.0")])
            .unmet_by(&contract("1.0", &[]))
            .unwrap_err();
        assert!(matches!(
            mismatch.missing.as_slice(),
            [
                UiContractMissing::Version { .. },
                UiContractMissing::Extension { .. }
            ]
        ));
    }

    #[test]
    fn extensions_are_judged_by_name_whatever_order_they_were_written_in() {
        let declared =
            json!({"version": "1.0", "extensions": {"x:table": "1.0", "x:chart": "1.0"}});
        let wants = UiContract::from_declared(&declared).unwrap();
        assert_eq!(
            wants.to_json(),
            json!({"version": "1.0", "extensions": {"x:chart": "1.0", "x:table": "1.0"}})
        );
        let names: Vec<_> = wants
            .unmet_by(&contract("1.0", &[]))
            .unwrap_err()
            .missing
            .iter()
            .map(|item| item.to_json()["name"].clone())
            .collect();
        assert_eq!(names, [json!("x:chart"), json!("x:table")]);
    }

    #[test]
    fn a_declaration_that_is_not_a_contract_is_not_read() {
        assert!(UiContract::from_declared(&json!({"version": "1.0"})).is_some());
        for bad in [
            json!({"version": "1"}),
            json!({"version": "1.x"}),
            json!({"version": 1.0}),
            json!({"view": "1.0"}),
            json!({"version": "1.0", "extensions": {"": "1.0"}}),
            json!({"version": "1.0", "extensions": {"chart\u{0085}": "1.0"}}),
            json!({"version": "1.0", "extensions": {"x:a": "one"}}),
            json!({"version": "1.0", "extensions": [{"name": "x:a", "version": "1.0"}]}),
            json!("1.0"),
            Value::Null,
        ] {
            assert!(UiContract::from_declared(&bad).is_none(), "{bad}");
        }
    }
}
