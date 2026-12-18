//! Validation of path slugs, opaque protocol keys, and human-readable text.

use crate::{Error, Result};

/// Check a single portable filesystem path segment.
pub fn validate_slug(field: &'static str, value: &str) -> Result<()> {
    if agent_first_data::is_valid_slug(value) {
        Ok(())
    } else {
        Err(Error::InvalidSlug {
            field,
            value: value.to_owned(),
        })
    }
}

const MAX_KEY_BYTES: usize = 256;

// Unicode White_Space, C0, DEL, and C1, fixed by the session protocol.
fn is_forbidden_key_character(character: char) -> bool {
    matches!(
        character,
        '\u{0000}'..='\u{0020}' | '\u{007f}'..='\u{009f}' | '\u{00a0}' |
        '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' |
        '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

pub(crate) fn is_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_KEY_BYTES
        && !value.chars().any(is_forbidden_key_character)
}

/// Check an opaque protocol key against the session protocol's byte and character limits.
pub fn validate_key(field: &'static str, value: &str) -> Result<()> {
    if is_key(value) {
        Ok(())
    } else {
        Err(Error::InvalidKey {
            field,
            value: value.to_owned(),
        })
    }
}

/// Text a person reads, such as a title: not blank, at most 2048 bytes, and no
/// control characters.
pub(crate) fn validate_text(field: &'static str, value: &str) -> Result<()> {
    if !value.trim().is_empty() && value.len() <= 2048 && !value.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(Error::InvalidText {
            field,
            value: value.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_follow_the_portable_path_contract() {
        for value in ["Reviewer", "审阅器", "v1.2"] {
            assert!(validate_slug("name", value).is_ok());
        }
        for value in ["", "..", "/", "a b", "CON.txt"] {
            assert!(matches!(
                validate_slug("name", value),
                Err(Error::InvalidSlug { .. })
            ));
        }
    }

    #[test]
    fn opaque_key_fixtures() {
        let cases: Vec<(String, bool)> =
            serde_json::from_str(include_str!("../spec/afui-session-v2/fixtures/keys.json"))
                .unwrap();
        for (value, valid) in cases {
            assert_eq!(validate_key("name", &value).is_ok(), valid, "{value:?}");
        }
    }

    #[test]
    fn text_is_not_blank_bounded_and_free_of_controls() {
        validate_text("title", "Review the plan").unwrap();
        for invalid in ["", "   ", "a\nb", &"a".repeat(2049)] {
            assert!(matches!(
                validate_text("title", invalid),
                Err(Error::InvalidText { .. })
            ));
        }
    }
}
