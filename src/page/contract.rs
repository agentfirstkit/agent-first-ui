//! Checks the rendered DOM for the hooks a page's runtime needs.

use scraper::{Html, Node};

use super::incomplete;
use crate::Result;
use crate::frontend::UiFrontend;
use crate::frontend_script::inspect_rendered_page;

fn marker_count_message(marker: &str, occurrences: usize) -> String {
    if occurrences == 0 {
        format!(
            "the rendered page does not contain `{marker}`, so there is nowhere to load a \
             runtime into"
        )
    } else {
        format!(
            "the rendered page contains `{marker}` {occurrences} times; it must appear exactly \
             once, or a runtime would be loaded more than once"
        )
    }
}

fn marker_source_count_message(marker: &str, occurrences: usize) -> String {
    format!(
        "the rendered page source contains `{marker}` {occurrences} times; it must appear exactly \
         once, as the active HTML comment where the runtime is loaded"
    )
}

/// Nodes a page runtime can bind to. The contents of a template are inert
/// until a runtime explicitly instantiates them.
fn active_nodes(page: &Html) -> impl Iterator<Item = &Node> {
    page.tree
        .nodes()
        .filter(|node| {
            !node.ancestors().any(|ancestor| {
                ancestor
                    .value()
                    .as_element()
                    .is_some_and(|element| element.name() == "template")
            })
        })
        .map(|node| node.value())
}

#[derive(Default)]
pub(super) struct PageContract {
    pub(super) required_elements: Vec<String>,
    pub(super) required_attribute_values: Vec<(String, Vec<String>)>,
    pub(super) required_attributes: Vec<String>,
}

impl PageContract {
    pub(super) fn check(&self, frontend: &UiFrontend, page: &str, marker: &str) -> Result<()> {
        // Check the unmodified markup before the trusted runtime is inserted.
        let parsed = inspect_rendered_page("rendered page", page)?;
        let comment = marker.strip_circumfix("<!--", "-->").ok_or_else(|| {
            incomplete(
                frontend,
                "the runtime marker must be one complete HTML comment",
            )
        })?;
        // There must be exactly one splice point both in the source string
        // and in the active DOM. An inert copy must not steal the splice.
        let source_occurrences = page.match_indices(marker).count();
        if source_occurrences != 1 {
            return Err(incomplete(
                frontend,
                &marker_source_count_message(marker, source_occurrences),
            ));
        }
        let occurrences = active_nodes(&parsed)
            .filter(|node| matches!(node, Node::Comment(text) if &**text == comment))
            .count();
        if occurrences != 1 {
            return Err(incomplete(
                frontend,
                &marker_count_message(marker, occurrences),
            ));
        }

        let elements: Vec<_> = active_nodes(&parsed).filter_map(Node::as_element).collect();
        let mut missing = Vec::new();
        for id in &self.required_elements {
            if !elements
                .iter()
                .any(|element| element.id() == Some(id.as_str()))
            {
                missing.push(format!("no element with id `{id}`"));
            }
        }
        for (attribute, values) in &self.required_attribute_values {
            for value in values {
                if !elements
                    .iter()
                    .any(|element| element.attr(attribute) == Some(value.as_str()))
                {
                    missing.push(format!(
                        "no active element declaring `{attribute}=\"{value}\"`"
                    ));
                }
            }
        }
        for attribute in &self.required_attributes {
            if !elements
                .iter()
                .any(|element| element.attr(attribute).is_some())
            {
                missing.push(format!("no active element carrying `{attribute}`"));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        Err(incomplete(
            frontend,
            &format!(
                "a runtime bound to what is missing would open and do nothing — {}",
                missing.join("; ")
            ),
        ))
    }
}
