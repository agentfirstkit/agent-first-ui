//! Standard view messages for producers of component trees.

use serde_json::{Value, json};

pub fn standard_requires() -> Value {
    crate::UiContract::new(super::catalog_version()).to_json()
}

pub fn update_data(path: &str, value: Value) -> Value {
    if path.is_empty() {
        return json!({"update_data_model": {"value": value}});
    }
    json!({"update_data_model": {"path": path, "value": value}})
}

pub fn update_components(components: impl AsRef<[Value]>) -> Value {
    json!({"update_components": {"components": components.as_ref()}})
}

/// Mounts the components with `ids`, in order, as the view's content.
pub fn update_view_content<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> Value {
    let ids: Vec<String> = ids.into_iter().map(|id| id.as_ref().to_owned()).collect();
    json!({"update_view": {"content": ids}})
}

/// A replacement: the view becomes exactly what `messages` build from an empty one.
pub fn replace(messages: impl AsRef<[Value]>) -> Value {
    json!({"replace": {"messages": messages.as_ref()}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replacement_builds_the_view_it_mounts() {
        let model = json!({"title":"Hello"});
        let title = json!({"id":"title","component":"Text","text":{"@path":"/title"}});
        let frame = replace([
            update_data("", model),
            update_components(vec![title]),
            update_view_content(["title"]),
        ]);
        let mut stream = super::super::ViewStream::new().unwrap();
        stream.apply(&frame).unwrap();
        assert_eq!(stream.state().content, Some(json!(["title"])));
    }
}
