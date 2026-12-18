//! Every frame kind has a fixture pair under `spec/afui-session-v2/samples`: `<name>.bin`
//! is a batch as sent, `<name>.json` is what a decoder must read out of it.
//! `AFUI_WIRE_REGENERATE=1` rewrites the `.bin` files from the samples below
//! and the `.json` files from those bytes; the page kernel's own codec test
//! reads the same pairs, so the two decoders are held to one answer.
#![cfg(feature = "web")]

use std::collections::BTreeMap;
use std::path::PathBuf;

use agent_first_ui::wire::{self, Frame, frame::Kind, payload::Encoding};
use prost::Message;
use prost_reflect::{
    DescriptorPool, DynamicMessage, Kind as FieldKind, MapKey, ReflectMessage, Value as Reflected,
};
use serde_json::{Map, Value, json};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec/afui-session-v2/samples")
}

fn pool() -> DescriptorPool {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec");
    let set = protox::compile(["afui-control-v1/control.proto"], [&root]).expect("compile proto");
    DescriptorPool::from_file_descriptor_set(set).expect("pool")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn text(data: &str) -> Option<wire::Payload> {
    Some(wire::Payload {
        encoding: Encoding::Json as i32,
        data: data.as_bytes().to_vec(),
    })
}

fn binary(data: &[u8]) -> Option<wire::Payload> {
    Some(wire::Payload {
        encoding: Encoding::Binary as i32,
        data: data.to_vec(),
    })
}

/// Focus values: each a JSON payload.
fn values(entries: &[(&str, &str)]) -> BTreeMap<String, wire::Payload> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), text(value).unwrap()))
        .collect()
}

fn dispositions(
    entries: &[(&str, &[wire::Disposition])],
) -> BTreeMap<String, wire::DispositionSet> {
    entries
        .iter()
        .map(|(key, set)| {
            let dispositions = set.iter().map(|disposition| *disposition as i32).collect();
            ((*key).to_owned(), wire::DispositionSet { dispositions })
        })
        .collect()
}

fn error(code: &str, message: &str, class: wire::error::Class) -> Option<wire::Error> {
    Some(wire::Error {
        code: code.into(),
        message: message.into(),
        class: class as i32,
        ..Default::default()
    })
}

/// An enum value's word: its name without the enum's own prefix, lowercase.
fn word(enum_name: &str, value: &str) -> String {
    let mut prefix = String::new();
    for (index, character) in enum_name.chars().enumerate() {
        if character.is_uppercase() && index > 0 {
            prefix.push('_');
        }
        prefix.push(character.to_ascii_uppercase());
    }
    prefix.push('_');
    value
        .strip_prefix(&prefix)
        .unwrap_or(value)
        .to_ascii_lowercase()
}

fn dump_value(value: &Reflected, kind: &FieldKind) -> Value {
    match value {
        Reflected::Bool(b) => json!(b),
        Reflected::U32(n) => json!(n),
        Reflected::U64(n) => json!(n),
        Reflected::String(s) => json!(s),
        Reflected::Bytes(b) => json!(hex(b)),
        Reflected::EnumNumber(n) => match kind {
            FieldKind::Enum(descriptor) => descriptor.get_value(*n).map_or(json!(n), |known| {
                json!(word(descriptor.name(), known.name()))
            }),
            _ => json!(n),
        },
        Reflected::List(items) => {
            Value::Array(items.iter().map(|item| dump_value(item, kind)).collect())
        }
        Reflected::Map(entries) => {
            let FieldKind::Message(entry) = kind else {
                panic!("a map field of kind {kind:?}");
            };
            let value_kind = entry.map_entry_value_field().kind();
            let mut out = Map::new();
            for (key, value) in entries {
                let MapKey::String(key) = key else {
                    panic!("a map key that is not a string");
                };
                out.insert(key.clone(), dump_value(value, &value_kind));
            }
            Value::Object(out)
        }
        Reflected::Message(m) => dump_message(m),
        other => panic!("unexpected value {other:?}"),
    }
}

/// The shape the kernel decoder produces: set fields only, the oneof as
/// `kind` plus a member of that name, a map as an object, an enum as its word,
/// and a payload always with its encoding and data, and `more` only when set.
fn dump_message(message: &DynamicMessage) -> Value {
    let descriptor = message.descriptor();
    let mut out = Map::new();
    if descriptor.full_name() == "afui.session.v2.Payload" {
        let encoding = message
            .get_field_by_name("encoding")
            .unwrap()
            .as_enum_number()
            .unwrap();
        let data = message.get_field_by_name("data").unwrap();
        out.insert(
            "encoding".into(),
            json!(if encoding == 1 { "binary" } else { "json" }),
        );
        out.insert("data".into(), dump_value(&data, &FieldKind::Bytes));
        if message
            .get_field_by_name("more")
            .and_then(|more| more.as_bool())
            .unwrap_or(false)
        {
            out.insert("more".into(), json!(true));
        }
        return Value::Object(out);
    }
    for field in descriptor.fields() {
        if !message.has_field(&field) {
            continue;
        }
        let value = message.get_field(&field);
        if let Some(oneof) = field.containing_oneof()
            && !oneof.is_synthetic()
        {
            let discriminator = if oneof.name() == "state" {
                "state"
            } else {
                "kind"
            };
            out.insert(discriminator.into(), json!(field.name()));
        }
        out.insert(field.name().into(), dump_value(&value, &field.kind()));
    }
    Value::Object(out)
}

fn dump_batch(bytes: &[u8]) -> Value {
    let pool = pool();
    let batch = DynamicMessage::decode(
        pool.get_message_by_name("afui.session.v2.Batch").unwrap(),
        bytes,
    )
    .expect("reflect decode");
    match dump_message(&batch).get("frames") {
        Some(frames) => frames.clone(),
        None => json!([]),
    }
}

fn frame(sequence: u64, kind: Kind) -> Frame {
    Frame {
        sequence,
        kind: Some(kind),
    }
}

fn participant() -> Option<wire::hello::Participant> {
    Some(wire::hello::Participant {
        last_received: 7,
        watch: vec!["inspector".into(), "console".into()],
        window_key: "key".into(),
        content: text(r#"{"name":"reviewer"}"#),
        caller: wire::hello::Caller::Program as i32,
    })
}

/// The session protocol contract, as a hello offers it and a welcome names it.
fn protocol() -> wire::Contract {
    wire::Contract {
        version: "2.0".into(),
        extensions: BTreeMap::new(),
    }
}

fn declaration() -> wire::SurfaceDeclaration {
    wire::SurfaceDeclaration {
        contract: "inspector.inventory".into(),
        requires: Some(wire::Contract {
            version: "1.2".into(),
            extensions: [("x:chart".to_owned(), "1.0".to_owned())].into(),
        }),
        cardinality: wire::surface_declaration::Cardinality::Singleton as i32,
        default_panel: "inventory".into(),
        panels: vec![
            wire::surface_declaration::Panel {
                id: "inventory".into(),
                title: "Inventory".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: vec!["inspector:item".into()],
            },
            wire::surface_declaration::Panel {
                id: "detail".into(),
                title: "Detail".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: Vec::new(),
            },
        ],
        schemas: [("state".to_owned(), "schemas/state.json".to_owned())].into(),
    }
}

fn pieces(sequence: u64, kind: Kind, chunk_size: usize) -> Vec<Frame> {
    let encoded = wire::encode_batch(&[frame(0, kind)]);
    encoded
        .chunks(chunk_size)
        .enumerate()
        .map(|(index, data)| {
            frame(
                sequence + index as u64,
                Kind::Piece(wire::Piece {
                    total_bytes: if index == 0 { encoded.len() as u32 } else { 0 },
                    data: data.to_vec(),
                }),
            )
        })
        .collect()
}

fn samples() -> Vec<(&'static str, Vec<Frame>)> {
    use wire::*;
    let one = |name, kind| (name, vec![frame(0, kind)]);
    vec![
        one(
            "hello",
            Kind::Hello(Hello {
                protocol: Some(protocol()),
                participant_id: "reviewer".into(),
                instance_id: "instance-1".into(),
                role: Some(hello::Role::Viewer(hello::Viewer {
                    participant: participant(),
                    panel: "detail".into(),
                    locale: "en-GB".into(),
                    implements: Some(wire::Contract {
                        version: "1.0".into(),
                        extensions: BTreeMap::new(),
                    }),
                })),
            }),
        ),
        one(
            "hello_host",
            Kind::Hello(Hello {
                protocol: Some(protocol()),
                participant_id: "console".into(),
                instance_id: "instance-2".into(),
                role: Some(hello::Role::Host(hello::Host {
                    participant: participant(),
                    offer: Some(HostOffer {
                        focus: Some(FocusOffer {
                            dispositions: dispositions(&[(
                                "inspector:item",
                                &[Disposition::New, Disposition::Background],
                            )]),
                        }),
                        open_external: Some(OpenExternalOffer {}),
                    }),
                })),
            }),
        ),
        one(
            "hello_bytes",
            Kind::Hello(Hello {
                protocol: Some(protocol()),
                participant_id: "reviewer".into(),
                instance_id: "instance-1".into(),
                role: Some(hello::Role::Bytes(hello::Bytes {})),
            }),
        ),
        one(
            "welcome",
            Kind::Welcome(Welcome {
                last_received: 3,
                restarted: true,
                remote: true,
                metadata: Some(SessionMetadata {
                    provider_slug: "inspector".into(),
                    ui_kind_slug: "inventory".into(),
                    session_id: "0123456789abcdef0123456789abcdef".into(),
                    declaration: Some(declaration()),
                    view: Some(ViewMetadata {
                        labels: [("confirm_accept".to_owned(), "Approve".to_owned())].into(),
                        assets: [(
                            "logo".to_owned(),
                            BytesRef {
                                ref_id: "b1".into(),
                                media_type: "image/png".into(),
                                size_bytes: 68,
                                url: "__afui/bytes/b1".into(),
                            },
                        )]
                        .into(),
                    }),
                    context: "project-one".into(),
                }),
                limits: Some(Limits {
                    max_message_bytes: 1048576,
                    max_frame_bytes: 16777216,
                    max_watch_keys: 1024,
                    max_watch_key_bytes: 4096,
                    max_participant_value_keys: 16,
                    max_participant_value_bytes: 4096,
                    max_provider_requests: 32,
                    max_host_requests: 32,
                    max_ordered_backlog: 128,
                    max_bytes_connections: 4,
                    max_concurrent_reads: 16,
                    max_read_bytes: 262144,
                    keepalive_interval_ms: 15000,
                    keepalive_timeout_ms: 45000,
                    coalesce_interval_ms: 16,
                }),
                protocol: Some(protocol()),
            }),
        ),
        one(
            "visibility",
            Kind::Visibility(Visibility {
                state: visibility::State::Visible as i32,
            }),
        ),
        one("synced", Kind::Synced(Synced {})),
        one(
            "closed",
            Kind::Closed(Closed {
                error: error(
                    "ui_participant_replaced",
                    "this participant was opened somewhere else",
                    wire::error::Class::Conflict,
                ),
            }),
        ),
        one(
            "closed_protocol_unsupported",
            Kind::Closed(Closed {
                error: Some(Error {
                    code: "ui_protocol_unsupported".into(),
                    class: wire::error::Class::Unsupported as i32,
                    message: "this runtime requires session protocol 2.0; the hello offered 1.0"
                        .into(),
                    details: text(
                        r#"{"missing":[{"kind":"version","offered":"1.0","requires":"2.0"}],"offered":{"version":"1.0"},"requires":{"version":"2.0"}}"#,
                    ),
                    ..Default::default()
                }),
            }),
        ),
        one(
            "closed_refusal_detail",
            Kind::Closed(Closed {
                error: Some(Error {
                    code: "ui_contract_unsupported".into(),
                    class: wire::error::Class::Unsupported as i32,
                    message: "the renderer does not meet the session's requirements".into(),
                    details: text(
                        r#"{"missing":[{"kind":"version","offered":"1.0","requires":"1.2"}],"offered":{"version":"1.0"},"requires":{"version":"1.2"}}"#,
                    ),
                    ..Default::default()
                }),
            }),
        ),
        one(
            "rejected",
            Kind::Rejected(Rejected {
                error: Some(Error {
                    code: "ui_backlog_full".into(),
                    class: wire::error::Class::Unavailable as i32,
                    message: "full".into(),
                    hint: "retry".into(),
                    retryable: true,
                    ..Default::default()
                }),
                sequence: 9,
            }),
        ),
        one("ping", Kind::Ping(Ping {})),
        one("pong", Kind::Pong(Pong {})),
        one("ack", Kind::Ack(Ack { sequence: 4 })),
        (
            "value",
            vec![frame(
                5,
                Kind::Value(Value {
                    key: "item-42".into(),
                    version: 3,
                    cleared: false,
                    payload: text(r#"{"n":1}"#),
                    watched: false,
                }),
            )],
        ),
        (
            "value_watched",
            vec![frame(
                5,
                Kind::Value(Value {
                    key: "state".into(),
                    version: 3,
                    cleared: false,
                    payload: text(r#"{"n":1}"#),
                    watched: true,
                }),
            )],
        ),
        (
            "value_cleared",
            vec![frame(
                6,
                Kind::Value(Value {
                    key: "item-42".into(),
                    version: 4,
                    cleared: true,
                    payload: None,
                    watched: false,
                }),
            )],
        ),
        one(
            "watch",
            Kind::Watch(Watch {
                keys: vec!["inspector".into(), "console".into()],
            }),
        ),
        (
            "message",
            vec![frame(
                8,
                Kind::Message(Message {
                    payload: binary(&[0, 1, 2, 255]),
                }),
            )],
        ),
        (
            "message_in_pieces",
            pieces(
                9,
                Kind::Message(Message {
                    payload: text(r#"{"rows":[1,2,3]}"#),
                }),
                10,
            ),
        ),
        (
            "error_result_in_pieces",
            pieces(
                9,
                Kind::RequestResult(RequestResult {
                    request_id: "r-1".into(),
                    outcome: Some(request_result::Outcome::Error(Error {
                        code: "inspector_item_busy".into(),
                        message: "the item is being edited".into(),
                        class: error::Class::Conflict as i32,
                        details: text(&json!({"detail": "x".repeat(2048)}).to_string()),
                        ..Default::default()
                    })),
                }),
                1024,
            ),
        ),
        one("restart", Kind::Restart(Restart {})),
        one(
            "request_provider",
            Kind::Request(Request {
                request_id: "r-1".into(),
                method: Some(request::Method::Provider(ProviderMethod {
                    payload: text("{}"),
                })),
            }),
        ),
        one(
            "request_focus",
            Kind::Request(Request {
                request_id: "f-1".into(),
                method: Some(request::Method::Host(HostMethod {
                    method: Some(host_method::Method::Focus(FocusRequest {
                        values: values(&[("inspector:item", r#""item-7""#)]),
                        panel: "inventory".into(),
                        disposition: Disposition::Background as i32,
                    })),
                })),
            }),
        ),
        one(
            "request_open_external",
            Kind::Request(Request {
                request_id: "o-1".into(),
                method: Some(request::Method::Host(HostMethod {
                    method: Some(host_method::Method::OpenExternal(OpenExternalRequest {
                        url: "https://example.com/".into(),
                    })),
                })),
            }),
        ),
        one(
            "request_progress",
            Kind::RequestProgress(RequestProgress {
                request_id: "r-1".into(),
                payload: text("50"),
            }),
        ),
        one(
            "request_result_provider",
            Kind::RequestResult(RequestResult {
                request_id: "r-1".into(),
                outcome: Some(request_result::Outcome::Provider(ProviderResult {
                    payload: binary(&[9]),
                })),
            }),
        ),
        one(
            "request_result_focus",
            Kind::RequestResult(RequestResult {
                request_id: "f-1".into(),
                outcome: Some(request_result::Outcome::Host(HostResult::focus(true))),
            }),
        ),
        one(
            "request_result_open_external",
            Kind::RequestResult(RequestResult {
                request_id: "o-1".into(),
                outcome: Some(request_result::Outcome::Host(HostResult::open_external())),
            }),
        ),
        one(
            "request_result_error",
            Kind::RequestResult(RequestResult {
                request_id: "r-1".into(),
                outcome: Some(request_result::Outcome::Error(Error {
                    code: "inspector_item_busy".into(),
                    message: "the item is being edited".into(),
                    hint: "again".into(),
                    retryable: true,
                    class: error::Class::Conflict as i32,
                    details: text(r#"{"holder":"console"}"#),
                    retry_after_ms: 1500,
                })),
            }),
        ),
        one(
            "request_cancel",
            Kind::RequestCancel(RequestCancel {
                request_id: "r-1".into(),
            }),
        ),
        one(
            "focus",
            Kind::Focus(Focus {
                values: values(&[
                    ("inspector:item", r#""item-42""#),
                    ("inspector:list", "[1,2]"),
                ]),
            }),
        ),
        one(
            "hosts",
            Kind::Hosts(Hosts {
                offers: vec![
                    HostOffer {
                        focus: Some(FocusOffer {
                            dispositions: dispositions(&[("inspector:item", &[Disposition::New])]),
                        }),
                        open_external: None,
                    },
                    HostOffer {
                        focus: None,
                        open_external: Some(OpenExternalOffer {}),
                    },
                ],
            }),
        ),
        one(
            "participant_active",
            Kind::ParticipantActive(ParticipantActive {}),
        ),
        one("bytes_wanted", Kind::BytesWanted(BytesWanted {})),
        one(
            "bytes_read",
            Kind::BytesRead(BytesRead {
                read_id: "b-1".into(),
                ref_id: "ref-1".into(),
                offset: 1 << 40,
                max_len: 4096,
            }),
        ),
        one(
            "bytes_chunk",
            Kind::BytesChunk(BytesChunk {
                read_id: "b-1".into(),
                data: vec![1, 2, 3],
                end: true,
            }),
        ),
        one(
            "bytes_failed",
            Kind::BytesFailed(BytesFailed {
                read_id: "b-1".into(),
                error: error("ui_bytes_not_found", "gone", wire::error::Class::NotFound),
            }),
        ),
        one(
            "bytes_read_cancel",
            Kind::BytesReadCancel(BytesReadCancel {
                read_id: "b-1".into(),
            }),
        ),
        one(
            "bytes_release",
            Kind::BytesRelease(BytesRelease {
                ref_id: "ref-1".into(),
            }),
        ),
        (
            "batch",
            vec![
                frame(1, Kind::Ack(Ack { sequence: 1 })),
                frame(
                    2,
                    Kind::Message(Message {
                        payload: text(r#""hi""#),
                    }),
                ),
                frame(0, Kind::Ping(Ping {})),
            ],
        ),
    ]
}

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while n >= 0x80 {
        out.push((n as u8 & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

fn length_delimited(field: u64, body: &[u8]) -> Vec<u8> {
    let mut out = varint(field << 3 | 2);
    out.extend(varint(body.len() as u64));
    out.extend(body);
    out
}

/// A batch holding a frame kind this schema does not know, between two it does.
fn unknown_kind() -> Vec<u8> {
    let known =
        |sequence| wire::encode_batch(&[frame(sequence, Kind::Ack(wire::Ack { sequence }))]);
    let mut unknown_frame = varint(1 << 3);
    unknown_frame.extend(varint(5));
    unknown_frame.extend(length_delimited(900, b"future"));
    let mut out = known(1);
    out.extend(length_delimited(1, &unknown_frame));
    out.extend(known(2));
    out
}

/// A value frame whose message carries fields of every wire type it does not know.
fn unknown_field() -> Vec<u8> {
    let mut value = wire::encode_batch(&[]);
    let known = wire::Value {
        key: "item-42".into(),
        version: 1,
        cleared: false,
        payload: text("1"),
        watched: false,
    };
    let mut value_body = prost::Message::encode_to_vec(&known);
    value_body.extend(varint(100 << 3));
    value_body.extend(varint(300));
    value_body.extend(varint(101 << 3 | 1));
    value_body.extend([1, 2, 3, 4, 5, 6, 7, 8]);
    value_body.extend(length_delimited(102, b"extra"));
    value_body.extend(varint(103 << 3 | 5));
    value_body.extend([1, 2, 3, 4]);
    let mut frame_body = varint(1 << 3);
    frame_body.extend(varint(2));
    frame_body.extend(length_delimited(10, &value_body));
    value.extend(length_delimited(1, &frame_body));
    value
}

fn regenerate() {
    let dir = fixtures();
    std::fs::create_dir_all(&dir).unwrap();
    let mut all: Vec<(String, Vec<u8>)> = samples()
        .into_iter()
        .map(|(name, frames)| (name.to_owned(), wire::encode_batch(&frames)))
        .collect();
    all.push(("unknown_kind".into(), unknown_kind()));
    all.push(("unknown_field".into(), unknown_field()));
    for (name, bytes) in all {
        std::fs::write(dir.join(format!("{name}.bin")), &bytes).unwrap();
        // The expected content is what the schema-driven dump reads from the
        // bytes, not from this crate's decoder, so the Rust test below stays a
        // real comparison.
        let mut pretty = serde_json::to_string_pretty(&dump_batch(&bytes)).unwrap();
        pretty.push('\n');
        std::fs::write(dir.join(format!("{name}.json")), pretty).unwrap();
    }
}

#[test]
fn fixtures_decode_to_their_content_and_round_trip() {
    if std::env::var_os("AFUI_WIRE_REGENERATE").is_some() {
        regenerate();
    }
    let mut count = 0;
    for entry in std::fs::read_dir(fixtures()).expect("fixtures") {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "bin") {
            continue;
        }
        count += 1;
        let bytes = std::fs::read(&path).unwrap();
        let expected: Value =
            serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap();
        let frames =
            wire::decode_batch(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let again = wire::encode_batch(&frames);
        assert_eq!(dump_batch(&again), expected, "{}", path.display());
        assert_eq!(
            wire::decode_batch(&again).unwrap(),
            frames,
            "{}",
            path.display()
        );
        assert!(!wire::describe(&bytes).is_empty());
    }
    assert!(count >= 38, "expected the full fixture set, found {count}");
}

fn check_control_sample<M: Message + Default>(name: &str, wire_type: &str, sample: M) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec/afui-control-v1/samples");
    let binary = dir.join(format!("{name}.bin"));
    let json = dir.join(format!("{name}.json"));
    let descriptor = pool()
        .get_message_by_name(wire_type)
        .expect("control message descriptor");
    let dump = |bytes: &[u8]| {
        let reflected = DynamicMessage::decode(descriptor.clone(), bytes).expect("control payload");
        dump_message(&reflected)
    };
    if std::env::var_os("AFUI_WIRE_REGENERATE").is_some() {
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = sample.encode_to_vec();
        std::fs::write(&binary, &bytes).unwrap();
        let mut text = serde_json::to_string_pretty(&dump(&bytes)).unwrap();
        text.push('\n');
        std::fs::write(&json, text).unwrap();
    }
    let bytes = std::fs::read(binary).unwrap();
    let expected: Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let decoded = M::decode(bytes.as_slice()).unwrap();
    assert_eq!(dump(&bytes), expected, "{name}");
    assert_eq!(decoded.encode_to_vec(), sample.encode_to_vec(), "{name}");
}

#[test]
fn control_fixtures_decode_to_their_content_and_round_trip() {
    use wire::control::{self, Mount, Published, Reply, Server, Session};
    use wire::control::{published, reply, server, session};

    let mounted = Mount {
        mount_secret: "sample-mount".into(),
        mount_port: Some(4100),
    };
    let session = Session {
        session_id: "0123456789abcdef0123456789abcdef".into(),
        provider_slug: "inspector".into(),
        ui_kind_slug: "inventory".into(),
        ..Default::default()
    };
    for (name, state, mount) in [
        (
            "live",
            session::State::Live(session::Live {}),
            Some(mounted.clone()),
        ),
        (
            "expiring",
            session::State::Expiring(session::Expiring {
                expires_at_epoch_ms: 1730000000000,
            }),
            Some(Mount {
                mount_port: None,
                ..mounted.clone()
            }),
        ),
        ("dead", session::State::Dead(session::Dead {}), None),
    ] {
        check_control_sample(
            &format!("published_session_{name}"),
            "afui.control.v1.Published",
            Published {
                kind: Some(published::Kind::Session(Session {
                    state: Some(state),
                    mount,
                    ..session.clone()
                })),
            },
        );
    }
    check_control_sample(
        "published_server",
        "afui.control.v1.Published",
        Published {
            kind: Some(published::Kind::Server(Server {
                state: Some(server::State::Live(server::Live {})),
                isolation: server::Isolation::PortOrigin as i32,
            })),
        },
    );
    check_control_sample(
        "reply_reopened",
        "afui.control.v1.Reply",
        Reply {
            kind: Some(reply::Kind::Reopened(control::reply::Reopened {
                mount: Some(mounted),
            })),
        },
    );
}

#[test]
fn oversized_and_truncated_batches_are_errors() {
    assert!(wire::decode_batch(&vec![0u8; wire::MAX_BATCH_BYTES + 1]).is_err());
    let bytes = wire::encode_batch(&[frame(1, Kind::Ack(wire::Ack { sequence: 1 }))]);
    assert!(wire::decode_batch(&bytes[..bytes.len() - 1]).is_err());
}

/// The words of the session protocol's `Error.Class` are exactly the words of
/// `UiFailureClass`, in both directions, and each converts to its own.
#[test]
fn error_classes_are_the_request_error_classes() {
    use agent_first_ui::{UiFailure, UiFailureClass};

    let pool = pool();
    let class = pool
        .get_enum_by_name("afui.session.v2.Error.Class")
        .expect("Error.Class");
    let wire_words: std::collections::BTreeSet<String> = class
        .values()
        .map(|value| word(class.name(), value.name()))
        .collect();
    let rust_words: std::collections::BTreeSet<String> = UiFailureClass::ALL
        .iter()
        .map(|class| class.as_str().to_owned())
        .collect();
    assert_eq!(wire_words, rust_words);
    for &rust in UiFailureClass::ALL {
        let error = wire::Error::from(&UiFailure::new("code", "message").with_class(rust));
        let number = class.get_value(error.class).expect("a declared class");
        assert_eq!(word(class.name(), number.name()), rust.as_str());
        assert_eq!(UiFailure::from(error).class(), rust);
    }
}

/// Every field of a request error crosses the wire and comes back the same.
#[test]
fn a_request_error_crosses_the_wire_whole() {
    use agent_first_ui::{UiFailure, UiFailureClass};

    let failure = UiFailure::new("inspector_item_busy", "the item is being edited")
        .with_hint("try again")
        .with_retryable(true)
        .with_class(UiFailureClass::Conflict)
        .with_details(json!({"holder": "console"}))
        .with_retry_after_ms(1500);
    let carried = wire::Error::from(&failure);
    assert_eq!(UiFailure::from(carried), failure);
}
