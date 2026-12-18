//! A carrier-independent operation table with observable values. The embedding
//! application supplies its executor for pending work and owns the binding.
use super::{Document, Emit, Event, Input, Offers, Payload, Provider, State, read_limit};
use crate::{
    Outcome, UiAudience, UiBytesChunk, UiBytesRef, UiBytesSource, UiFailure, codes, lock,
    operations::{
        OperationOutput, UiCaller, UiExposedOperations, UiOperationProgress, UiOperationReply,
    },
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub type Work = Pin<Box<dyn Future<Output = ()> + Send>>;
type Key = (String, String);
type Result<T> = std::result::Result<T, UiFailure>;
type ReadResult = Arc<(event_listener::Event, Mutex<Option<Result<UiBytesChunk>>>)>;

fn interrupted() -> UiFailure {
    codes::REQUEST_INTERRUPTED.error("the provider operation ended")
}

#[derive(Default)]
struct Active {
    participants: BTreeMap<String, UiCaller>,
    calls: BTreeMap<Key, Arc<AtomicBool>>,
    reads: BTreeMap<Key, ReadResult>,
    sink: Option<Emit>,
    revision: u64,
    values: BTreeMap<String, Payload>,
    watching: BTreeMap<String, Vec<String>>,
    topics: BTreeMap<String, Payload>,
    closed: bool,
}

impl Active {
    fn prune_topics(&mut self) {
        self.topics
            .retain(|key, _| self.watching.values().any(|keys| keys.contains(key)));
    }

    fn remove(&mut self, id: &str) {
        self.participants.remove(id);
        self.watching.remove(id);
        self.prune_topics();
        self.calls.retain(|(owner, _), cancel| {
            if owner == id {
                cancel.store(true, Ordering::Release);
                false
            } else {
                true
            }
        });
        self.reads.retain(|(owner, _), read| {
            if owner != id {
                return true;
            }
            *lock(&read.1) = Some(Err(interrupted()));
            read.0.notify(usize::MAX);
            false
        });
    }
}

#[derive(Clone, Default)]
pub struct Publication {
    active: Arc<Mutex<Active>>,
    offers: Arc<Offers>,
}

impl Publication {
    /// Register a read-only source for exactly one attached participant.
    pub fn offer_bytes(
        &self,
        viewer: &str,
        source: crate::UiBytesSource,
        media: &str,
    ) -> Result<UiBytesRef> {
        let active = lock(&self.active);
        if !active.participants.contains_key(viewer) {
            return Err(interrupted());
        }
        self.offers.offer(viewer, source, media.into())
    }

    /// A producer may coalesce subscription changes. If the last watcher left
    /// and a new one arrived between polls, it must rebuild this value even
    /// when the set of requested keys looks unchanged.
    pub fn has_topic(&self, key: &str) -> bool {
        lock(&self.active).topics.contains_key(key)
    }

    pub fn publish(&self, key: &str, value: &impl serde::Serialize) -> crate::Result<()> {
        self.publish_value(UiAudience::All, key, value)
    }

    /// Retain shared values for attachment, watched topics until the last
    /// subscription ends, and deliver private updates only to their recipient.
    pub fn publish_value(
        &self,
        audience: UiAudience,
        key: &str,
        value: &impl serde::Serialize,
    ) -> crate::Result<()> {
        let payload =
            Payload::Json(serde_json::to_value(value).map_err(crate::Error::SessionRuntimeEncode)?);
        let mut active = lock(&self.active);
        if active.closed {
            return Err(crate::Error::SessionRuntimeClosed);
        }
        active.revision += 1;
        match &audience {
            UiAudience::All => {
                active.values.insert(key.to_owned(), payload.clone());
            }
            UiAudience::Watching(topic) => {
                if !active.watching.values().any(|keys| keys.contains(topic)) {
                    return Ok(());
                }
                active.topics.insert(topic.clone(), payload.clone());
            }
            UiAudience::Participant(_) => {}
        }
        let revision = active.revision;
        let sink = active.sink.clone();
        drop(active);
        if let Some(emit) = sink {
            emit(Event::Update {
                audience,
                key: key.to_owned(),
                revision,
                value: Some(payload),
            })
            .map_err(|_| crate::Error::SessionRuntimeClosed)?;
        }
        Ok(())
    }

    pub async fn read_bytes(
        &self,
        viewer: &str,
        reference: &UiBytesRef,
        offset: u64,
        limit: usize,
    ) -> Result<UiBytesChunk> {
        let limit = read_limit(limit)?;
        let key = (viewer.to_owned(), super::random_ref()?);
        let read = ReadResult::default();
        let listener = read.0.listen();
        let emit = {
            let mut active = lock(&self.active);
            if !active.participants.contains_key(viewer) || active.reads.len() >= 128 {
                return Err(interrupted());
            }
            let emit = active.sink.clone().ok_or_else(interrupted)?;
            active.reads.insert(key.clone(), read.clone());
            emit
        };
        struct Guard<'a>(&'a Publication, Key);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                lock(&self.0.active).reads.remove(&self.1);
            }
        }
        let _guard = Guard(self, key.clone());
        emit(Event::Read {
            participant_id: key.0,
            request_id: key.1,
            ref_id: reference.ref_id.clone(),
            offset,
            limit,
        })?;
        listener.await;
        let chunk = lock(&read.1).take().ok_or_else(interrupted)??;
        if chunk.data.len() > limit {
            return Err(codes::BYTES_RANGE_INVALID.error("oversized read response"));
        }
        Ok(chunk)
    }
    pub fn release_bytes(&self, viewer: &str, reference: &UiBytesRef) {
        let sink = lock(&self.active).sink.clone();
        if let Some(emit) = sink {
            let _ = emit(Event::Release {
                participant_id: viewer.to_owned(),
                ref_id: reference.ref_id.clone(),
            });
        }
    }
}

pub struct OperationProvider<S> {
    document: Document,
    table: UiExposedOperations<S>,
    state: S,
    publication: Publication,
    spawn: Box<dyn Fn(Work) + Send + Sync>,
}

impl<S: Send + Sync + 'static> OperationProvider<S> {
    pub fn new(
        mut document: Document,
        table: UiExposedOperations<S>,
        state: S,
        publication: Publication,
        spawn: impl Fn(Work) + Send + Sync + 'static,
    ) -> crate::Result<Self> {
        document.catalog = table.session_document();
        document.validate()?;
        Ok(Self {
            document,
            table,
            state,
            publication,
            spawn: Box::new(spawn),
        })
    }

    fn call(&self, key: Key, input: Value, emit: Emit) -> Result<()> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut caller = {
            let mut active = lock(&self.publication.active);
            let caller = active
                .participants
                .get(&key.0)
                .cloned()
                .ok_or_else(interrupted)?;
            if active.calls.len() >= 128 || active.calls.contains_key(&key) {
                return Err(codes::BACKLOG_FULL.error("request already pending or full"));
            }
            active.calls.insert(key.clone(), cancelled.clone());
            caller
        };
        caller.idempotency_key = input
            .get("idempotency_key")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let progress = {
            let check = cancelled.clone();
            let target = key.clone();
            let sink = emit.clone();
            UiOperationProgress::new(
                move || check.load(Ordering::Acquire),
                move |value| {
                    sink(Event::Progress {
                        participant_id: target.0.clone(),
                        request_id: target.1.clone(),
                        payload: Payload::Json(value),
                    })
                    .map_err(|_| crate::Error::SessionRuntimeClosed)
                },
            )
        };
        let publication = self.publication.clone();
        let finish = move |result: Result<OperationOutput>| {
            {
                let mut active = lock(&publication.active);
                if !active
                    .calls
                    .get(&key)
                    .is_some_and(|current| Arc::ptr_eq(&cancelled, current))
                {
                    return Ok(());
                }
                active.calls.remove(&key);
            }
            let result = result.and_then(|output| match output {
                OperationOutput::Json(value) => Ok(Payload::Json(value)),
                OperationOutput::File(file) => {
                    let reference = publication.offers.offer(
                        &key.0,
                        UiBytesSource::File(file.file),
                        file.media_type,
                    )?;
                    Ok(Payload::Json(
                        serde_json::to_value(reference).map_err(|_| interrupted())?,
                    ))
                }
            });
            emit(Event::Answer {
                participant_id: key.0,
                request_id: key.1,
                result,
            })
        };
        match self
            .table
            .dispatch_with_progress(&self.state, &caller, &input, Some(progress))
        {
            Err(error) => finish(Err(error)),
            Ok((_, UiOperationReply::Ready(result))) => finish(result),
            Ok((_, UiOperationReply::Pending(task))) => {
                (self.spawn)(Box::pin(async move {
                    let _ = finish(task.await);
                }));
                Ok(())
            }
        }
    }
}

impl<S: Send + Sync + 'static> Provider for OperationProvider<S> {
    fn document(&self) -> &Document {
        &self.document
    }
    fn handle(&self, input: Input, emit: Emit) -> Result<()> {
        let mut active = lock(&self.publication.active);
        if active.closed {
            return Err(interrupted());
        }
        match input {
            Input::Attach { participant } => {
                active.sink = Some(emit.clone());
                active.participants.insert(
                    participant.id.clone(),
                    UiCaller::from_participant(&participant),
                );
                let state = State {
                    revision: active.revision,
                    values: active.values.clone(),
                };
                drop(active);
                emit(Event::Snapshot {
                    participant_id: participant.id,
                    state,
                })
            }
            Input::Detach { participant_id } => {
                active.remove(&participant_id);
                self.publication.offers.detach(&participant_id);
                Ok(())
            }
            Input::Request {
                participant_id,
                request_id,
                payload: Payload::Json(input),
            } => {
                drop(active);
                self.call((participant_id, request_id), input, emit)
            }
            Input::Cancel {
                participant_id,
                request_id,
            } => {
                if let Some(flag) = active.calls.remove(&(participant_id, request_id)) {
                    flag.store(true, Ordering::Release);
                }
                Ok(())
            }
            Input::ReadResult {
                participant_id,
                request_id,
                result,
            } => {
                if let Some(read) = active.reads.remove(&(participant_id, request_id)) {
                    *lock(&read.1) = Some(result.map(|chunk| UiBytesChunk {
                        data: chunk.data.into(),
                        end: chunk.end,
                    }));
                    read.0.notify(usize::MAX);
                }
                Ok(())
            }
            Input::Read {
                participant_id,
                request_id,
                ref_id,
                offset,
                limit,
            } => {
                let limit = read_limit(limit)?;
                let reader = self.publication.offers.reader(&participant_id, &ref_id)?;
                drop(active);
                (self.spawn)(Box::pin(async move {
                    let _ = emit(match reader.read(offset, limit).await {
                        Ok(chunk) => Event::Chunk {
                            participant_id,
                            request_id,
                            data: chunk.data.to_vec(),
                            end: chunk.end,
                        },
                        Err(error) => Event::Answer {
                            participant_id,
                            request_id,
                            result: Err(error),
                        },
                    });
                }));
                Ok(())
            }
            Input::Release {
                participant_id,
                ref_id,
            } => {
                self.publication.offers.release(&participant_id, &ref_id);
                Ok(())
            }
            Input::Close => {
                active.closed = true;
                active.sink = None;
                for id in std::mem::take(&mut active.participants).into_keys() {
                    active.remove(&id);
                    self.publication.offers.detach(&id);
                }
                drop(active);
                emit(Event::End {
                    outcome: Outcome::Closed,
                })
            }
            Input::Watch {
                participant_id,
                keys,
            } => {
                if !active.participants.contains_key(&participant_id) {
                    return Err(interrupted());
                }
                let previous = active
                    .watching
                    .insert(participant_id, keys.clone())
                    .unwrap_or_default();
                active.prune_topics();
                let replay = keys
                    .into_iter()
                    .filter(|key| !previous.contains(key))
                    .filter_map(|key| {
                        let value = active.topics.get(&key)?.clone();
                        Some(Event::Update {
                            audience: UiAudience::Watching(key.clone()),
                            key,
                            revision: active.revision,
                            value: Some(value),
                        })
                    })
                    .collect::<Vec<_>>();
                drop(active);
                replay.into_iter().try_for_each(|event| emit(event))
            }
            Input::Focus { participant_id, .. }
            | Input::SetValue { participant_id, .. }
            | Input::Presentation { participant_id, .. } => active
                .participants
                .contains_key(&participant_id)
                .then_some(())
                .ok_or_else(interrupted),
            _ => Err(codes::REQUEST_UNSUPPORTED.error("unsupported operation input")),
        }
    }
}
