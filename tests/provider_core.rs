//! Host admission, partial I/O, lifecycle and operation progress without a runtime.
#![allow(clippy::unwrap_used, clippy::panic)]

use agent_first_ui::{
    UiFailure, UiFailureClass, UiPanelDeclaration, UiVersion,
    operations::{
        OperationOutput, UiCaller, UiCallerKind, UiOperationProgress, UiOperationReply,
        UiOperations,
    },
    provider::{self, Document, Event, Host, Input},
    view,
};
use serde_json::{Value, json};
use std::io::{self, Read};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

fn document() -> Document {
    Document {
        waits_for_decision: false,
        provider_slug: "reviewer".into(),
        ui_kind_slug: "review".into(),
        declaration: view::declaration(
            "review",
            vec![UiPanelDeclaration {
                id: "review".into(),
                title: "Review".into(),
                reads_focus: vec![],
                requests_focus: vec![],
            }],
        ),
        catalog: UiOperations::<()>::new().expose_all().session_document(),
        view: None,
    }
}

fn host() -> Host {
    Host {
        version: provider::VERSION,
        node_slug: "host".into(),
        registration_id: "first".into(),
    }
}

struct Partial<'a>(&'a [u8]);
impl Read for Partial<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = buffer.len().min(1);
        self.0.read(&mut buffer[..len])
    }
}

#[test]
fn records_are_bounded_and_handle_partial_reads() {
    let request = Input::Read {
        participant_id: "viewer".into(),
        request_id: "read".into(),
        ref_id: "file".into(),
        offset: 31,
        limit: 4096,
    };
    let mut bytes = vec![];
    provider::write_record(&mut bytes, &request).unwrap();
    assert_eq!(
        provider::read_record::<Input>(Partial(&bytes)).unwrap(),
        request
    );
    assert!(provider::read_record::<Input>(&bytes[..bytes.len() - 1]).is_err());
    assert!(provider::read_record::<Input>(&u32::MAX.to_be_bytes()[..]).is_err());
    assert!(provider::read_limit(0).is_err());
    assert!(provider::read_limit(provider::MAX_READ_BYTES + 1).is_err());
    let mut stream = Vec::new();
    assert!(provider::write_record(&mut stream, &"x".repeat(provider::MAX_RECORD_BYTES)).is_err());
    assert!(stream.is_empty());
    let mut record = serde_json::to_value(&request).unwrap();
    record["extra"] = json!(true);
    assert_eq!(serde_json::from_value::<Input>(record).unwrap(), request);
    let error = UiFailure::new("refused", "Refused")
        .with_class(UiFailureClass::Denied)
        .with_details(json!({"field":"entry"}));
    let event = Event::Answer {
        participant_id: "viewer".into(),
        request_id: "call".into(),
        result: Err(error),
    };
    assert_eq!(
        serde_json::from_slice::<Event>(&provider::encode(&event).unwrap()).unwrap(),
        event
    );
}

#[cfg(unix)]
#[test]
fn only_a_live_host_claim_receives_a_document() {
    use std::os::unix::net::UnixStream;
    let mut unsupported = host();
    unsupported.version = UiVersion::new(2, 0);
    assert!(unsupported.registration("run").is_err());
    let mut reserved = false;
    for (context, allowed) in [("other", false), ("run", true), ("run", false)] {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let claim = host().registration(context).unwrap();
        let task = std::thread::spawn(move || provider::register(&mut client, &claim, &document()));
        provider::unix::check_peer(&server).unwrap();
        let result = provider::accept(
            &mut server,
            |claim| {
                if reserved || claim != host().registration("run").unwrap() {
                    return Err(UiFailure::new("refused", "Invalid registration"));
                }
                reserved = true;
                Ok(())
            },
            |(), received| {
                assert!(allowed);
                assert_eq!(received, document());
                Ok(())
            },
        );
        drop(server);
        assert_eq!(result.is_ok(), allowed);
        assert_eq!(task.join().unwrap(), result);
    }
}

#[test]
fn a_synchronous_handler_observes_progress_and_cancellation_without_a_web_session() {
    let mut operations = UiOperations::<()>::new();
    operations
        .register_session("read", "Read one entry", |_, _, progress, _: Value| {
            progress.send(&json!({"count":1})).unwrap();
            UiOperationReply::Ready(Ok(progress.is_cancelled()))
        })
        .unwrap();
    let calls = operations.expose_all();
    let caller = UiCaller {
        kind: UiCallerKind::Person,
        id: "viewer".into(),
        idempotency_key: None,
    };
    let request = json!({"operation":"read","input":{}});
    assert!(calls.dispatch(&(), &caller, &request).is_err());
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = cancelled.clone();
    let updates = Arc::new(Mutex::new(vec![]));
    let collected = updates.clone();
    let progress = UiOperationProgress::new(
        move || cancelled.load(Ordering::Acquire),
        move |value| {
            collected.lock().unwrap().push(value);
            cancel.store(true, Ordering::Release);
            Ok(())
        },
    );
    let (_, reply) = calls
        .dispatch_with_progress(&(), &caller, &request, Some(progress))
        .unwrap();
    let UiOperationReply::Ready(Ok(OperationOutput::Json(value))) = reply else {
        panic!("expected synchronous reply")
    };
    assert_eq!(value, true);
    assert_eq!(*updates.lock().unwrap(), [json!({"count":1})]);
}

#[cfg(unix)]
#[test]
fn local_and_private_stream_dispatch_agree() {
    use agent_first_ui::{
        Outcome,
        provider::{Emit, Provider},
    };
    use std::os::unix::net::UnixStream;
    struct Review(Document);
    impl Provider for Review {
        fn document(&self) -> &Document {
            &self.0
        }
        fn handle(&self, input: Input, emit: Emit) -> Result<(), UiFailure> {
            match input {
                Input::Request {
                    participant_id,
                    request_id,
                    payload,
                } => emit(Event::Answer {
                    participant_id,
                    request_id,
                    result: Ok(payload),
                }),
                Input::Close => emit(Event::End {
                    outcome: Outcome::Closed,
                }),
                _ => panic!("unexpected input"),
            }
        }
    }
    let (mut host, child) = UnixStream::pair().unwrap();
    let worker = std::thread::spawn(move || provider::unix::serve(child, &Review(document())));
    let local = Review(document());
    let events = Arc::new(Mutex::new(Vec::new()));
    let received = events.clone();
    let emit: Emit = Arc::new(move |event| {
        received.lock().unwrap().push(event);
        Ok(())
    });
    for input in [
        Input::Request {
            participant_id: "one".into(),
            request_id: "a".into(),
            payload: provider::Payload::Json(json!({"text":"draft"})),
        },
        Input::Read {
            participant_id: "two".into(),
            request_id: "a".into(),
            ref_id: "file".into(),
            offset: 0,
            limit: 0,
        },
        Input::Close,
    ] {
        provider::dispatch(&local, input.clone(), emit.clone()).unwrap();
        provider::write_record(&mut host, &input).unwrap();
        let event: Event = provider::read_record(&mut host).unwrap();
        assert_eq!(events.lock().unwrap().pop(), Some(event));
    }
    worker.join().unwrap().unwrap();
}

#[test]
fn offers_cannot_cross_participants_or_survive_release() {
    let offers = provider::Offers::default();
    let issue = || {
        offers
            .offer(
                "reader",
                agent_first_ui::UiBytesSource::Memory(vec![1, 2, 3].into()),
                "application/octet-stream".into(),
            )
            .unwrap()
    };
    let first = issue();
    let second = issue();
    assert_eq!(first.size_bytes, Some(3));
    assert!(first.url.is_none());
    assert!(offers.reader("other", &first.ref_id).is_err());
    offers.release("reader", &first.ref_id);
    assert!(offers.reader("reader", &first.ref_id).is_err());
    assert!(offers.reader("reader", &second.ref_id).is_ok());
    offers.detach("reader");
    assert!(offers.reader("reader", &second.ref_id).is_err());
}

#[test]
fn a_decision_keeps_edits_private_and_submits_only_once() {
    use agent_first_ui::{
        Outcome, UiParticipant, UiParticipantRole, UiParticipantVisibility,
        provider::{Emit, Payload, Provider},
    };
    let decision = view::Decision::new(
        document(),
        &[view::update_data("", json!({"note":"initial"}))],
        |_, model| Ok(model),
    )
    .unwrap();
    let emit: Emit = Arc::new(|_| Ok(()));
    for viewer in ["one", "two"] {
        decision
            .handle(
                Input::Attach {
                    participant: UiParticipant {
                        id: viewer.into(),
                        role: UiParticipantRole::viewer(),
                        remote: false,
                        caller: UiCallerKind::Person,
                        content: Value::Null,
                        connected: true,
                        visibility: UiParticipantVisibility::Visible,
                    },
                },
                emit.clone(),
            )
            .unwrap();
    }
    let edit = Input::Message {
        participant_id: "one".into(),
        payload: Payload::Json(
            json!({"edit":{"path":"/note","value":"one only","revision":1,"number":1}}),
        ),
    };
    let captured = Arc::new(Mutex::new(Vec::new()));
    let events = captured.clone();
    decision
        .handle(
            edit,
            Arc::new(move |event| {
                events.lock().unwrap().push(event);
                Ok(())
            }),
        )
        .unwrap();
    let Event::Snapshot { state, .. } = captured.lock().unwrap().pop().unwrap() else {
        panic!()
    };
    let Payload::Json(view) = &state.values["view"] else {
        panic!()
    };
    assert_eq!(
        view["replace"]["messages"][0]["update_data_model"]["value"]["note"],
        "one only"
    );
    let request = Input::Request {
        participant_id: "two".into(),
        request_id: "save".into(),
        payload: Payload::Json(
            json!({"name":"save","source_component_id":"save","timestamp":"2026-11-28T10:00:00Z","context":{}}),
        ),
    };
    decision.handle(request.clone(), emit.clone()).unwrap();
    assert_eq!(
        decision.outcome(),
        Some(Outcome::Completed(json!({"note":"initial"})))
    );
    assert!(decision.handle(request, emit).is_err());
}
