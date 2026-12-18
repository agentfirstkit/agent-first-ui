//! The request `afui show` and a template hand over: the messages that build
//! the one view a show has, the local files its `asset:` references name, and
//! what the page is called.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ShowRequest {
    pub messages: Vec<Value>,
    #[serde(default)]
    pub assets: std::collections::BTreeMap<String, PathBuf>,
    /// What the page is for, in the Provider's words; hosts show it as the name of the tab or window.
    #[serde(default)]
    pub title: Option<String>,
}

impl ShowRequest {
    /// The rendered request in the shape `afui show view --data` takes.
    pub fn as_data(&self) -> Value {
        let mut view = json!({"messages": self.messages});
        if !self.assets.is_empty() {
            view["assets"] = json!(self.assets);
        }
        if let Some(title) = &self.title {
            view["title"] = json!(title);
        }
        view
    }

    /// Check the keys that `asset:<name>` looks up in the asset table.
    /// The session's bytes policy checks file contents where they are offered.
    fn check_asset_names(&self) -> Result<(), &'static str> {
        if self
            .assets
            .keys()
            .any(|name| crate::validate_key("asset", name).is_err())
        {
            return Err("asset_name_invalid");
        }
        Ok(())
    }

    /// Every operation on the view the messages carry, those inside a replacement included.
    fn operations(&self) -> impl Iterator<Item = &Value> {
        self.messages.iter().flat_map(|message| {
            match message
                .pointer("/replace/messages")
                .and_then(Value::as_array)
            {
                Some(inner) => inner.iter().collect::<Vec<_>>(),
                None => vec![message],
            }
        })
    }

    pub fn validate(&self, encoded_len: usize) -> Result<(), &'static str> {
        if encoded_len > 1024 * 1024 {
            return Err("request_too_large");
        }
        if self.messages.is_empty() {
            return Err("messages_empty");
        }
        for message in &self.messages {
            let object = message.as_object().ok_or("message_invalid")?;
            let kinds = [
                "update_components",
                "update_data_model",
                "update_view",
                "replace",
            ];
            let present = kinds
                .iter()
                .filter(|key| object.contains_key(**key))
                .count();
            if present != 1 || object.len() != 1 {
                return Err("message_kind_invalid");
            }
        }
        if !self
            .operations()
            .any(|operation| operation.get("update_components").is_some())
        {
            return Err("components_missing");
        }
        if let Some(title) = &self.title {
            let length = title.chars().count();
            if length == 0 || length > 80 || title.chars().any(char::is_control) {
                return Err("title_invalid");
            }
        }
        self.check_asset_names()?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod show_tests {
    use super::*;
    use serde_json::json;
    fn req(messages: Vec<Value>) -> ShowRequest {
        ShowRequest {
            messages,
            assets: std::collections::BTreeMap::new(),
            title: None,
        }
    }
    fn image_req(url: &str) -> ShowRequest {
        req(vec![components(
            json!([{"id":"root","component":"Image","url":url}]),
        )])
    }
    fn components(list: Value) -> Value {
        json!({"update_components":{"components":list}})
    }
    fn text() -> Value {
        components(json!([{"id":"root","component":"Text","text":"T"}]))
    }
    #[test]
    fn show_title_must_be_short_plain_text() {
        let titled = |title: &str| {
            let mut request = req(vec![text()]);
            request.title = Some(title.to_owned());
            request.validate(100)
        };
        assert_eq!(titled("Score"), Ok(()));
        assert_eq!(titled(""), Err("title_invalid"));
        assert_eq!(titled(&"x".repeat(81)), Err("title_invalid"));
        assert_eq!(titled("two\nlines"), Err("title_invalid"));
    }
    #[test]
    fn show_accepts_valid_messages() {
        assert_eq!(req(vec![text()]).validate(100), Ok(()));
        let replacement = json!({"replace":{"messages":[
            {"update_components":{"components":[{"id":"root","component":"Text","text":"T"}]}}
        ]}});
        assert_eq!(req(vec![replacement]).validate(100), Ok(()));
    }
    #[test]
    fn show_rejects_empty_messages() {
        assert_eq!(req(vec![]).validate(0), Err("messages_empty"));
    }
    #[test]
    fn show_rejects_oversize_request() {
        assert_eq!(
            req(vec![text()]).validate(1024 * 1024 + 1),
            Err("request_too_large")
        );
    }
    #[test]
    fn show_rejects_a_version_beside_the_message() {
        let mut message = text();
        message["version"] = json!("1.0");
        assert_eq!(req(vec![message]).validate(10), Err("message_kind_invalid"));
    }
    #[test]
    fn show_rejects_multiple_message_kinds() {
        let mut message = text();
        message["update_data_model"] = json!({"value": 1});
        assert_eq!(req(vec![message]).validate(10), Err("message_kind_invalid"));
    }
    #[test]
    fn show_rejects_a_message_of_no_kind_the_view_has() {
        let message = json!({"unknownKind": {}});
        assert_eq!(req(vec![message]).validate(10), Err("message_kind_invalid"));
    }
    #[test]
    fn show_requires_components() {
        assert_eq!(
            req(vec![json!({"update_data_model":{"value":{}}})]).validate(10),
            Err("components_missing")
        );
        assert_eq!(
            req(vec![json!({"replace":{"messages":[]}})]).validate(10),
            Err("components_missing")
        );
    }
    #[test]
    fn an_asset_is_named_by_an_opaque_key() {
        let mut request = image_req("asset:logo");
        request
            .assets
            .insert("Bad Logo".into(), PathBuf::from("logo.png"));
        assert_eq!(request.validate(10), Err("asset_name_invalid"));
    }
}
