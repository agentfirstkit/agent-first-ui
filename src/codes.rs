//! Categories and retry policy for runtime failures.

// Narrow feature builds only construct failures from their own protocol layers.
#![allow(dead_code)]

use crate::{UiFailure, UiFailureClass};

/// One error code AFUI itself reports and its default classification.
pub(crate) struct Code {
    pub(crate) code: &'static str,
    pub(crate) class: UiFailureClass,
    pub(crate) retryable: bool,
}

impl Code {
    pub(crate) fn error(&self, message: impl Into<String>) -> UiFailure {
        UiFailure::new(self.code, message)
            .with_class(self.class)
            .with_retryable(self.retryable)
    }
}

macro_rules! codes {
    ($catalog:ident; $($name:ident => ($code:literal, $class:ident, $retryable:literal)),+ $(,)?) => {
        $(
            pub(crate) const $name: Code = Code {
                code: $code,
                class: UiFailureClass::$class,
                retryable: $retryable,
            };
        )+
        #[cfg(test)]
        pub(crate) const $catalog: &[&Code] = &[$(&$name),+];
    };
}

codes! {
    SESSION_CODES;
    BACKLOG_FULL => ("ui_backlog_full", Unavailable, true),
    BYTES_CONNECTION_LOST => ("ui_bytes_connection_lost", Unavailable, true),
    BYTES_MEDIA_TYPE_DENIED => ("ui_bytes_media_type_denied", Denied, false),
    BYTES_NOT_FOUND => ("ui_bytes_not_found", NotFound, false),
    BYTES_OFFSET_EXPIRED => ("ui_bytes_offset_expired", NotFound, false),
    BYTES_RANGE_INVALID => ("ui_bytes_range_invalid", Invalid, false),
    BYTES_SOURCE_GONE => ("ui_bytes_source_gone", Unavailable, false),
    CLIENT_ID_INVALID => ("ui_client_id_invalid", Invalid, false),
    CONTROL_NO_LAPSE => ("ui_control_no_lapse", Conflict, false),
    CONTROL_REPLY_INVALID => ("ui_control_reply_invalid", Internal, false),
    CONTROL_SESSION_UNKNOWN => ("ui_control_session_unknown", NotFound, false),
    CONTROL_TIMEOUT => ("ui_control_timeout", Unavailable, false),
    CONTROL_UPSTREAM_FAILED => ("ui_control_upstream_failed", Unavailable, false),
    DECISION_UNDECLARED => ("ui_decision_undeclared", Invalid, false),
    CONTRACT_UNSUPPORTED => ("ui_contract_unsupported", Unsupported, false),
    FOCUS_INVALID => ("ui_focus_invalid", Invalid, false),
    IMPLEMENTS_REQUIRED => ("ui_implements_required", Invalid, false),
    INSTANCE_MISMATCH => ("ui_instance_mismatch", Invalid, false),
    KEEPALIVE_TIMEOUT => ("ui_keepalive_timeout", Unavailable, true),
    KEY_AUDIENCE => ("ui_key_audience", Conflict, false),
    LIMIT_EXCEEDED => ("ui_limit_exceeded", TooLarge, false),
    OPEN_EXTERNAL_FAILED => ("ui_open_external_failed", Unavailable, false),
    OPEN_EXTERNAL_URL_INVALID => ("ui_open_external_url_invalid", Invalid, false),
    PANEL_UNDECLARED => ("ui_panel_undeclared", NotFound, false),
    PAYLOAD_INVALID => ("ui_payload_invalid", Invalid, false),
    FRAME_TOO_LARGE => ("ui_frame_too_large", TooLarge, false),
    PROTOCOL_INVALID => ("ui_protocol_invalid", Invalid, false),
    PROTOCOL_UNRECOGNIZED => ("ui_protocol_unrecognized", Unsupported, false),
    PROTOCOL_UNSUPPORTED => ("ui_protocol_unsupported", Unsupported, false),
    RANDOM_UNAVAILABLE => ("ui_random_unavailable", Internal, false),
    READS_FULL => ("ui_reads_full", Unavailable, true),
    REQUEST_ABANDONED => ("ui_request_abandoned", Internal, false),
    REQUEST_CANCELLED => ("ui_request_cancelled", Unavailable, false),
    REQUEST_INTERRUPTED => ("ui_request_interrupted", Unavailable, false),
    REQUEST_TIMEOUT => ("ui_request_timeout", Unavailable, false),
    REQUEST_UNSUPPORTED => ("ui_request_unsupported", Unsupported, false),
    REQUESTS_FULL => ("ui_requests_full", Unavailable, true),
    RUNTIME_CLOSED => ("ui_runtime_closed", Unavailable, false),
    RUNTIME_MISSING => ("ui_runtime_missing", Internal, false),
    RUNTIME_URL_INVALID => ("ui_runtime_url_invalid", Invalid, false),
    SESSION_ALREADY_SETTLED => ("ui_session_already_settled", Conflict, false),
    SESSION_ENDED => ("ui_session_ended", Unavailable, false),
    SESSION_HELLO_FAILED => ("ui_session_hello_failed", Unavailable, false),
    SESSION_SYNC_FAILED => ("ui_session_sync_failed", Unavailable, false),
    TCP_CONNECT_FAILED => ("ui_tcp_connect_failed", Unavailable, false),
    TCP_CONNECT_TIMEOUT => ("ui_tcp_connect_timeout", Unavailable, false),
    VALUE_KEY_INVALID => ("ui_value_key_invalid", Invalid, false),
    PARTICIPANT_LEFT => ("ui_participant_left", Unavailable, false),
    PARTICIPANT_REPLACED => ("ui_participant_replaced", Conflict, false),
    PARTICIPANT_UNKNOWN => ("ui_participant_unknown", NotFound, false),
    WEBSOCKET_UPGRADE_FAILED => ("ui_websocket_upgrade_failed", Unavailable, false),
    WEBSOCKET_UPGRADE_TIMEOUT => ("ui_websocket_upgrade_timeout", Unavailable, false),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_catalog(source: &str, codes: &[&Code]) {
        let catalog: serde_json::Value = serde_json::from_str(source).unwrap();
        for code in codes {
            let entry = &catalog["errors"][code.code];
            assert_eq!(entry["class"], code.class.as_str(), "{}", code.code);
            assert_eq!(entry["retryable"], code.retryable, "{}", code.code);
        }
    }

    #[test]
    fn rust_codes_match_the_protocol_catalogs() {
        check_catalog(
            include_str!("../spec/afui-session-v2/errors.json"),
            SESSION_CODES,
        );
    }

    #[test]
    fn every_catalog_code_has_a_reporter() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let catalog: serde_json::Value =
            serde_json::from_str(include_str!("../spec/afui-session-v2/errors.json")).unwrap();
        let kernel = std::fs::read_to_string(root.join("src/page_runtime/kernel.js")).unwrap();
        let (before, generated) = kernel
            .split_once("// BEGIN GENERATED error-codes:")
            .unwrap();
        let (_, after) = generated
            .split_once("// END GENERATED error-codes")
            .unwrap();
        let views: Vec<_> = std::fs::read_dir(root.join("src/view"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| {
                p.extension().is_some_and(|ext| ext == "js") && !p.ends_with("renderer-bundle.js")
            })
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect();

        for code in catalog["errors"].as_object().unwrap().keys() {
            if !SESSION_CODES.iter().any(|known| known.code == code) {
                assert!(
                    [before, after]
                        .into_iter()
                        .chain(views.iter().map(String::as_str))
                        .any(|source| source.contains(&format!("'{code}'"))),
                    "no page reporter for {code}"
                );
            }
        }
    }

    #[test]
    fn rust_protocol_codes_are_declared_in_this_module() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in walkdir::WalkDir::new(root).into_iter() {
            let entry = entry.unwrap();
            let path = entry.path();
            if !path.extension().is_some_and(|ext| ext == "rs") || path.ends_with("codes.rs") {
                continue;
            }
            let source = std::fs::read_to_string(path).unwrap();
            let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
            for literal in production.split('"').skip(1).step_by(2) {
                if let Some(name) = literal.strip_prefix("ui_")
                    && !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                {
                    assert!(
                        matches!(literal, "ui_kind_slug" | "ui_api_version"),
                        "{} uses an error code literal {literal}",
                        path.display()
                    );
                }
            }
            for deleted in ["LinkError", "BytesError", "Refusal"] {
                assert!(
                    !production.contains(&format!("struct {deleted} ")),
                    "{}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn wire_samples_carry_catalog_classes() {
        fn check(value: &serde_json::Value, errors: &serde_json::Value) {
            match value {
                serde_json::Value::Object(fields) => {
                    if let Some(code) = fields.get("code").and_then(serde_json::Value::as_str)
                        && code.starts_with("ui_")
                    {
                        assert_eq!(fields.get("class"), errors[code].get("class"), "{code}");
                        assert!(errors[code].is_object(), "unknown sample code {code}");
                    }
                    for value in fields.values() {
                        check(value, errors);
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        check(value, errors);
                    }
                }
                _ => {}
            }
        }

        let catalog: serde_json::Value =
            serde_json::from_str(include_str!("../spec/afui-session-v2/errors.json")).unwrap();
        let samples =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("spec/afui-session-v2/samples");
        for entry in std::fs::read_dir(samples).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                check(&value, &catalog["errors"]);
            }
        }
    }
}
