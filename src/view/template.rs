use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{ViewStream, ViewViolation, update_components};

/// An AFUI component tree that can be embedded or loaded from an override.
#[derive(Clone, Debug)]
pub struct ViewTemplate {
    components: Vec<Value>,
    override_path: Option<PathBuf>,
}

impl ViewTemplate {
    pub fn parse(source: &str) -> Result<Self, ViewViolation> {
        Self::parse_with_required(source, &[])
    }

    /// Check the catalog and the component IDs and kinds required by the caller.
    pub fn parse_with_required(
        source: &str,
        required: &[(&str, &str)],
    ) -> Result<Self, ViewViolation> {
        let components: Vec<Value> =
            serde_json::from_str(source).map_err(|error| ViewViolation {
                code: "template_json_invalid",
                path: String::new(),
                message: error.to_string(),
            })?;
        for &(id, kind) in required {
            if !components
                .iter()
                .any(|node| node["id"] == id && node["component"] == kind)
            {
                return Err(ViewViolation {
                    code: "template_component_required",
                    path: "/components".into(),
                    message: format!("requires {kind} component `{id}`"),
                });
            }
        }
        Self::validate(components)
    }

    /// Use the first matching file. A failed match is reported and uses the embedded template.
    pub fn load_override(
        file_name: &str,
        directories: &[PathBuf],
        embedded_default: Self,
        required: &[(&str, &str)],
        mut on_error: impl FnMut(&Path, &str),
    ) -> Self {
        for directory in directories {
            let path = directory.join(file_name);
            match std::fs::read_to_string(&path) {
                Ok(source) => match Self::parse_with_required(&source, required) {
                    Ok(mut template) => {
                        template.override_path = Some(path);
                        return template;
                    }
                    Err(error) => on_error(&path, &error.to_string()),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => on_error(&path, &error.to_string()),
            }
            break;
        }
        embedded_default
    }

    /// Replace a slot's children and append the supplied component definitions.
    pub fn with_slot_children(
        self,
        slot_id: &str,
        child_ids: Vec<String>,
        extra_components: Vec<Value>,
    ) -> Result<Self, ViewViolation> {
        let Self {
            mut components,
            override_path,
        } = self;
        let Some(slot) = components.iter_mut().find(|node| node["id"] == slot_id) else {
            return Err(ViewViolation {
                code: "template_slot_missing",
                path: "/components".into(),
                message: format!("has no slot component `{slot_id}`"),
            });
        };
        slot["children"] = json!(child_ids);
        components.extend(extra_components);
        let mut template = Self::validate(components)?;
        template.override_path = override_path;
        Ok(template)
    }

    pub fn override_path(&self) -> Option<&Path> {
        self.override_path.as_deref()
    }

    pub fn components(&self) -> &[Value] {
        &self.components
    }

    pub fn into_components(self) -> Vec<Value> {
        self.components
    }

    fn validate(components: Vec<Value>) -> Result<Self, ViewViolation> {
        let mut ids = BTreeSet::new();
        for node in &components {
            if let Some(id) = node["id"].as_str()
                && !ids.insert(id)
            {
                return Err(ViewViolation {
                    code: "template_component_duplicate",
                    path: format!("/components/{}", super::expr::pointer_escape(id)),
                    message: format!("component `{id}` is defined more than once"),
                });
            }
        }
        let mut stream = ViewStream::new()?;
        stream.apply(&update_components(&components))?;
        Ok(Self {
            components,
            override_path: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMBEDDED: &str = r#"[
        {"id":"root","component":"Section","title":"Settings","children":["slot"]},
        {"id":"slot","component":"Form","children":[]}
    ]"#;
    const REQUIRED: &[(&str, &str)] = &[("root", "Section"), ("slot", "Form")];

    #[test]
    fn checks_required_components_and_catalog() {
        assert!(ViewTemplate::parse_with_required(EMBEDDED, REQUIRED).is_ok());
        let missing =
            ViewTemplate::parse_with_required(EMBEDDED, &[("slot", "Section")]).unwrap_err();
        assert_eq!(missing.code, "template_component_required");
        let invalid = EMBEDDED.replace("\"Form\"", "\"Unknown\"");
        assert!(ViewTemplate::parse(&invalid).is_err());
    }

    #[test]
    fn uses_first_override_or_reports_failure_and_falls_back() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let directories = [first.path().to_owned(), second.path().to_owned()];
        let filename = "view.json";
        let first_path = first.path().join(filename);
        let first_view = EMBEDDED
            .replace("\"children\":[]", "\"children\":[\"caption\"]")
            .replace(
                "\n    ]",
                r#", {"id":"caption","component":"Text","text":"First"}]"#,
            );
        std::fs::write(second.path().join(filename), EMBEDDED).unwrap();
        std::fs::write(&first_path, &first_view).unwrap();
        let embedded = ViewTemplate::parse(EMBEDDED).unwrap();
        let mut errors = Vec::new();
        let mut load = || {
            ViewTemplate::load_override(
                filename,
                &directories,
                embedded.clone(),
                REQUIRED,
                |path, error| {
                    errors.push((path.to_owned(), error.to_owned()));
                },
            )
        };
        assert_eq!(
            load().into_components(),
            ViewTemplate::parse(&first_view).unwrap().into_components()
        );
        std::fs::write(&first_path, "{").unwrap();
        assert_eq!(load().into_components(), embedded.into_components());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, first_path);
        assert!(errors[0].1.contains("template_json_invalid"));
    }

    #[test]
    fn a_generated_component_cannot_replace_a_template_component() {
        let template = ViewTemplate::parse(EMBEDDED).unwrap();
        let error = template
            .with_slot_children(
                "slot",
                vec![],
                vec![json!({"id":"root","component":"Section","title":"Settings","children":[]})],
            )
            .unwrap_err();
        assert_eq!(error.code, "template_component_duplicate");
        assert_eq!(error.path, "/components/root");
    }

    #[test]
    fn fills_a_slot_and_revalidates_references() {
        let template = ViewTemplate::parse(EMBEDDED).unwrap();
        let updated = template
            .clone()
            .with_slot_children(
                "slot",
                vec!["caption".into()],
                vec![json!({"id":"caption","component":"Text","text":"Hello"})],
            )
            .unwrap()
            .into_components();
        assert_eq!(updated[1]["children"], json!(["caption"]));
        assert_eq!(updated[2]["id"], "caption");
        assert!(
            template
                .with_slot_children("slot", vec!["missing".into()], vec![])
                .is_err()
        );
    }
}
