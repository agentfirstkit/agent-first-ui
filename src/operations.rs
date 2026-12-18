//! Typed operation registration and dispatch for Provider-defined calls.

use std::{borrow::Cow, collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

use schemars::{JsonSchema, Schema, SchemaGenerator, generate::SchemaSettings, json_schema};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Error, Result, UiParticipant};

#[cfg(feature = "web")]
use crate::{UiParticipants, UiRequest, UiSessionRuntime};

/// A transport-independent failure category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFailureClass {
    Invalid,
    Denied,
    NotFound,
    Conflict,
    TooLarge,
    Internal,
    Unprocessable,
    Unsupported,
    Unavailable,
}

impl UiFailureClass {
    /// Every class, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Invalid,
        Self::Denied,
        Self::NotFound,
        Self::Conflict,
        Self::TooLarge,
        Self::Internal,
        Self::Unprocessable,
        Self::Unsupported,
        Self::Unavailable,
    ];

    /// The stable `snake_case` word, the one the session protocol's `Error.class`
    /// and every script SDK use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Denied => "denied",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::TooLarge => "too_large",
            Self::Internal => "internal",
            Self::Unprocessable => "unprocessable",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
        }
    }

    /// The class a word names; `None` for a word that is not one.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|class| class.as_str() == word)
    }
}

/// The session protocol’s `Error` in the Rust API.
///
/// Carries the failure of a request, a read, a refused operation, or a connection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UiFailure {
    code: String,
    message: String,
    hint: Option<String>,
    retryable: bool,
    class: UiFailureClass,
    metadata: Option<Box<ErrorMetadata>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ErrorMetadata {
    details: Option<Value>,
    retry_after_ms: Option<u64>,
}

impl UiFailure {
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hint: None,
            retryable: false,
            class: UiFailureClass::Internal,
            metadata: None,
        }
    }

    #[must_use]
    pub fn with_class(mut self, class: UiFailureClass) -> Self {
        self.class = class;
        self
    }

    #[must_use]
    pub fn class(&self) -> UiFailureClass {
        self.class
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    #[must_use]
    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Attach structured detail to the failure.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.metadata.get_or_insert_with(Box::default).details = Some(details);
        self
    }

    #[must_use]
    pub fn details(&self) -> Option<&Value> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.details.as_ref())
    }

    /// Describe the HTTP retry delay for a temporary failure.
    #[must_use]
    pub fn with_retry_after_ms(mut self, retry_after_ms: u64) -> Self {
        self.metadata
            .get_or_insert_with(Box::default)
            .retry_after_ms = Some(retry_after_ms);
        self
    }

    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.retry_after_ms)
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    #[must_use]
    pub fn is_retryable(&self) -> bool {
        self.retryable
    }
}

impl std::fmt::Display for UiFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for UiFailure {}

/// A self-reported caller kind. It is not an authentication signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiCallerKind {
    Person,
    Program,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UiCaller {
    pub kind: UiCallerKind,
    /// The participant id on the session carrier.
    pub id: String,
    /// A domain idempotency key supplied with this operation call.
    pub idempotency_key: Option<String>,
}

pub enum UiOperationReply<O> {
    Ready(std::result::Result<O, UiFailure>),
    Pending(Pin<Box<dyn Future<Output = std::result::Result<O, UiFailure>> + Send>>),
}

/// An open file and its media type, returned by a file operation.
pub struct UiFileResult {
    pub file: std::fs::File,
    pub media_type: String,
}

/// Provider result before a carrier chooses a representation for an open file.
pub enum OperationOutput {
    Json(Value),
    File(UiFileResult),
}

impl<T: 'static> UiOperationReply<T> {
    fn map<U>(
        self,
        convert: impl FnOnce(T) -> std::result::Result<U, UiFailure> + Send + 'static,
    ) -> UiOperationReply<U> {
        match self {
            Self::Ready(result) => UiOperationReply::Ready(result.and_then(convert)),
            Self::Pending(future) => {
                UiOperationReply::Pending(Box::pin(async move { future.await.and_then(convert) }))
            }
        }
    }
}

/// Provider-facing control for a single operation. The host owns cancellation
/// and decides how to deliver progress to the participant.
#[derive(Clone)]
pub struct UiOperationProgress {
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    publish: Arc<dyn Fn(Value) -> Result<()> + Send + Sync>,
}

impl UiOperationProgress {
    pub fn new(
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
        publish: impl Fn(Value) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            cancelled: Arc::new(cancelled),
            publish: Arc::new(publish),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        (self.cancelled)()
    }

    pub fn send<T: Serialize>(&self, progress: &T) -> Result<()> {
        (self.publish)(serde_json::to_value(progress).map_err(Error::SessionRuntimeEncode)?)
    }
}

type Handler<S> = Arc<
    dyn Fn(
            &S,
            &UiCaller,
            Option<UiOperationProgress>,
            &Value,
        ) -> std::result::Result<UiOperationReply<OperationOutput>, UiFailure>
        + Send
        + Sync,
>;
struct Operation<S> {
    handler: Handler<S>,
    about: &'static str,
    requires_idempotency_key: bool,
    session_only: bool,
    input_schema: fn(&mut SchemaGenerator) -> Schema,
    output_schema: Option<fn(&mut SchemaGenerator) -> Schema>,
}

type OperationMap<S> = BTreeMap<&'static str, Arc<Operation<S>>>;
type SessionSchema = fn(&mut SchemaGenerator) -> Schema;
type SessionContentMap = BTreeMap<(UiSessionContent, &'static str), SessionSchema>;

/// The runtime channel on which a registered session payload travels.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum UiSessionContent {
    ProviderValue,
    ProviderMessage,
    ParticipantValue,
    ParticipantRequest,
}

impl UiSessionContent {
    fn section(self) -> &'static str {
        match self {
            Self::ProviderValue => "provider_values",
            Self::ProviderMessage => "provider_messages",
            Self::ParticipantValue => "participant_values",
            Self::ParticipantRequest => "participant_requests",
        }
    }
}

pub struct UiOperations<S> {
    handlers: OperationMap<S>,
    session_content: SessionContentMap,
}

impl<S> Default for UiOperations<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> UiOperations<S> {
    pub fn new() -> Self {
        Self {
            handlers: BTreeMap::new(),
            session_content: BTreeMap::new(),
        }
    }

    /// Register the payload type for a session key or message name.
    /// Keys can document dynamic segments with placeholders such as `row/{id}`.
    pub fn register_session_content<T: JsonSchema>(
        &mut self,
        channel: UiSessionContent,
        name: &'static str,
    ) -> Result<()> {
        crate::validate_key("session_content_name", name)?;
        match self.session_content.entry((channel, name)) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(SchemaGenerator::subschema_for::<OperationSchema<T>>);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(Error::Duplicate {
                field: "session_content_name",
                value: name.into(),
            }),
        }
    }

    /// Names are opaque keys (see [`validate_key`](crate::validate_key)).
    /// Registering the same name twice returns an error.
    pub fn register<I, O>(
        &mut self,
        name: &'static str,
        about: &'static str,
        handler: impl Fn(&S, &UiCaller, I) -> UiOperationReply<O> + Send + Sync + 'static,
    ) -> Result<()>
    where
        I: DeserializeOwned + JsonSchema,
        O: Serialize + JsonSchema + 'static,
    {
        self.register_json_operation(name, about, false, handler)
    }

    /// Register an operation that requires a domain idempotency key.
    pub fn register_idempotent<I, O>(
        &mut self,
        name: &'static str,
        about: &'static str,
        handler: impl Fn(&S, &UiCaller, I) -> UiOperationReply<O> + Send + Sync + 'static,
    ) -> Result<()>
    where
        I: DeserializeOwned + JsonSchema,
        O: Serialize + JsonSchema + 'static,
    {
        self.register_json_operation(name, about, true, handler)
    }

    /// Register an operation that runs only in a session and can report progress.
    pub fn register_session<I, O>(
        &mut self,
        name: &'static str,
        about: &'static str,
        handler: impl Fn(&S, &UiCaller, UiOperationProgress, I) -> UiOperationReply<O>
        + Send
        + Sync
        + 'static,
    ) -> Result<()>
    where
        I: DeserializeOwned + JsonSchema,
        O: Serialize + JsonSchema + 'static,
    {
        self.register_operation::<I>(
            name,
            about,
            false,
            true,
            Some(SchemaGenerator::subschema_for::<OperationSchema<O>>),
            move |state, caller, request, input| {
                let Some(request) = request else {
                    return UiOperationReply::Ready(Err(unknown_operation()));
                };
                handler(state, caller, request, input)
                    .map(move |value| encode_output(name, value).map(OperationOutput::Json))
            },
        )
    }

    fn register_json_operation<I, O>(
        &mut self,
        name: &'static str,
        about: &'static str,
        requires_idempotency_key: bool,
        handler: impl Fn(&S, &UiCaller, I) -> UiOperationReply<O> + Send + Sync + 'static,
    ) -> Result<()>
    where
        I: DeserializeOwned + JsonSchema,
        O: Serialize + JsonSchema + 'static,
    {
        self.register_operation::<I>(
            name,
            about,
            requires_idempotency_key,
            false,
            Some(SchemaGenerator::subschema_for::<OperationSchema<O>>),
            move |state, caller, _, input| {
                handler(state, caller, input)
                    .map(move |value| encode_output(name, value).map(OperationOutput::Json))
            },
        )
    }

    /// Register an operation that hands an open file to the carrier.
    pub fn register_file<I>(
        &mut self,
        name: &'static str,
        about: &'static str,
        handler: impl Fn(&S, &UiCaller, I) -> UiOperationReply<UiFileResult> + Send + Sync + 'static,
    ) -> Result<()>
    where
        I: DeserializeOwned + JsonSchema,
    {
        self.register_operation::<I>(
            name,
            about,
            false,
            false,
            None,
            move |state, caller, _, input| {
                handler(state, caller, input).map(|file| Ok(OperationOutput::File(file)))
            },
        )
    }

    fn register_operation<I: DeserializeOwned + JsonSchema>(
        &mut self,
        name: &'static str,
        about: &'static str,
        requires_idempotency_key: bool,
        session_only: bool,
        output_schema: Option<fn(&mut SchemaGenerator) -> Schema>,
        handler: impl Fn(
            &S,
            &UiCaller,
            Option<UiOperationProgress>,
            I,
        ) -> UiOperationReply<OperationOutput>
        + Send
        + Sync
        + 'static,
    ) -> Result<()> {
        crate::validate_key("operation", name)?;
        if about.trim().is_empty() {
            return Err(Error::InvalidOperationAbout(name));
        }
        if self.handlers.contains_key(name) {
            return Err(Error::DuplicateOperationName(name));
        }
        self.handlers.insert(
            name,
            Arc::new(Operation {
                about,
                requires_idempotency_key,
                session_only,
                input_schema: SchemaGenerator::subschema_for::<OperationSchema<I>>,
                output_schema,
                handler: Arc::new(move |state, caller, request, input| {
                    let input = I::deserialize(input).map_err(|_| invalid_input())?;
                    Ok(handler(state, caller, request, input))
                }),
            }),
        );
        Ok(())
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.handlers.keys().copied().collect()
    }

    /// Create the subset a session offers. An unknown name returns an error.
    pub fn expose(&self, names: &[&str]) -> Result<UiExposedOperations<S>> {
        let handlers = names
            .iter()
            .map(|&name| {
                self.handlers
                    .get_key_value(name)
                    .map(|(&name, handler)| (name, Arc::clone(handler)))
                    .ok_or_else(|| Error::UnregisteredOperationName(name.to_owned()))
            })
            .collect::<Result<_>>()?;
        Ok(UiExposedOperations {
            handlers: Arc::new(handlers),
            session_content: Arc::new(self.session_content.clone()),
        })
    }

    pub fn expose_all(&self) -> UiExposedOperations<S> {
        UiExposedOperations {
            handlers: Arc::new(self.handlers.clone()),
            session_content: Arc::new(self.session_content.clone()),
        }
    }
}

/// Metadata for the OpenAPI contract of an exposed operation table.
#[derive(Clone)]
pub struct UiApiInfo {
    pub title: String,
    /// The contract version, the same one the session declaration reports.
    pub version: String,
    pub description: String,
}

// Operation bodies use component references even for types Schemars normally inlines.
struct OperationSchema<T>(std::marker::PhantomData<T>);

impl<T: JsonSchema> JsonSchema for OperationSchema<T> {
    fn schema_name() -> Cow<'static, str> {
        T::schema_name()
    }

    fn schema_id() -> Cow<'static, str> {
        T::schema_id()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        T::json_schema(generator)
    }
}

const SCHEMA_PATH: &str = "#/components/schemas/";

macro_rules! api_component {
    ($name:ident, $schema:expr) => {
        struct $name;

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                stringify!($name).into()
            }

            fn schema_id() -> Cow<'static, str> {
                concat!(module_path!(), "::", stringify!($name)).into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                $schema
            }
        }
    };
}

api_component!(
    ApiTrace,
    json_schema!({
        "type": "object",
        "required": ["duration_ms"],
        "properties": {"duration_ms": {"type": "integer", "minimum": 0}}
    })
);

api_component!(
    ApiError,
    json_schema!({
        "type": "object",
        "required": ["code", "message", "retryable"],
        "properties": {
            "code": {"type": "string"},
            "message": {"type": "string"},
            "retryable": {"type": "boolean"},
            "hint": {"type": "string"},
            "details": {},
            "retry_after_ms": {"type": "integer", "minimum": 0}
        }
    })
);

api_component!(
    ApiErrorEnvelope,
    json_schema!({
        "type": "object",
        "required": ["kind", "error", "trace"],
        "properties": {
            "kind": {"const": "error"},
            "error": {"$ref": "#/components/schemas/ApiError"},
            "trace": {"$ref": "#/components/schemas/ApiTrace"}
        }
    })
);

fn json_content(schema: Value) -> Value {
    json!({"application/json": {"schema": schema}})
}

fn result_schema(result: Value, trace: &Schema) -> Value {
    json!({
        "type": "object",
        "required": ["kind", "result", "trace"],
        "properties": {
            "kind": {"const": "result"},
            "result": result,
            "trace": trace
        }
    })
}

pub struct UiExposedOperations<S> {
    handlers: Arc<OperationMap<S>>,
    session_content: Arc<SessionContentMap>,
}

impl<S> Clone for UiExposedOperations<S> {
    fn clone(&self) -> Self {
        Self {
            handlers: Arc::clone(&self.handlers),
            session_content: Arc::clone(&self.session_content),
        }
    }
}

impl<S> UiExposedOperations<S> {
    /// Generate the schema catalog to reference from a session declaration.
    /// A file operation declares `returns_bytes` so bridges can transfer an
    /// offer without guessing from field names in an arbitrary JSON result.
    pub fn session_document(&self) -> Value {
        let mut generator = SchemaSettings::draft2020_12().into_generator();
        let mut sections = BTreeMap::<&str, BTreeMap<&str, Value>>::new();
        for (&(channel, name), schema) in self.session_content.iter() {
            sections
                .entry(channel.section())
                .or_default()
                .insert(name, schema(&mut generator).to_value());
        }
        let operations: BTreeMap<_, _> = self
            .handlers
            .iter()
            .map(|(&name, operation)| {
                let input = (operation.input_schema)(&mut generator);
                let result_schema = operation.output_schema.unwrap_or(
                    SchemaGenerator::subschema_for::<OperationSchema<crate::UiBytesRef>>,
                );
                let result = result_schema(&mut generator);
                let mut contract = json!({"input": input, "result": result});
                if operation.output_schema.is_none() {
                    contract["returns_bytes"] = json!(true);
                }
                if operation.requires_idempotency_key {
                    contract["requires_idempotency_key"] = json!(true);
                }
                (name, contract)
            })
            .collect();
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": generator.take_definitions(true),
            "content": sections,
            "operations": operations,
        })
    }

    /// The OpenAPI document for exactly these operations.
    pub fn openapi(&self, info: &UiApiInfo) -> Value {
        let mut generator = SchemaSettings::draft2020_12()
            .with(|settings| settings.definitions_path = SCHEMA_PATH.into())
            .into_generator();
        // Register the carrier components first so provider types cannot take their names.
        let trace = generator.subschema_for::<ApiTrace>();
        let _error = generator.subschema_for::<ApiError>();
        let error_envelope = generator.subschema_for::<ApiErrorEnvelope>().to_value();

        let mut metadata = json!({"title": info.title, "version": info.version});
        if !info.description.is_empty() {
            metadata["description"] = json!(info.description);
        }
        let mut paths = BTreeMap::from([
            (
                "/health".to_owned(),
                json!({"get": {
                    "operationId": "health",
                    "security": [],
                    "responses": {"200": {
                        "description": "The API is healthy.",
                        "content": json_content(result_schema(json!({
                            "type": "object",
                            "required": ["status"],
                            "properties": {"status": {"const": "ok"}}
                        }), &trace))
                    }}
                }}),
            ),
            (
                "/openapi.json".to_owned(),
                json!({"get": {
                    "operationId": "openapi",
                    "security": [],
                    "responses": {"200": {
                        "description": "The OpenAPI document.",
                        "content": json_content(json!({"type": "object"}))
                    }}
                }}),
            ),
        ]);
        for (name, operation) in self
            .handlers
            .iter()
            .filter(|(_, operation)| !operation.session_only)
        {
            let input = (operation.input_schema)(&mut generator);
            let output = operation.output_schema.map(|schema| schema(&mut generator));
            let mut success = json!({"description": "The operation succeeded."});
            success["content"] = match output {
                Some(output) => json_content(result_schema(output.to_value(), &trace)),
                None => json!({"*/*": {"schema": {"type": "string", "format": "binary"}}}),
            };
            let mut path = json!({"post": {
                "operationId": name,
                "summary": operation.about,
                "requestBody": {"required": true, "content": json_content(input.to_value())},
                "responses": {
                    "200": success.clone(),
                    "default": {
                        "description": "The HTTP status code depends on the error category.",
                        "content": json_content(error_envelope.clone())
                    }
                }
            }});
            if operation.requires_idempotency_key {
                path["post"]["parameters"] = json!([{
                    "name": "Idempotency-Key",
                    "in": "header",
                    "required": true,
                    "schema": {"type": "string"}
                }]);
            }
            if operation.output_schema.is_none() {
                path["post"]["description"] = json!(
                    "Returns file bytes with single-range support via Range. A session call returns a byte reference."
                );
                success["description"] = json!("The requested byte range.");
                path["post"]["responses"]["206"] = success;
            }
            paths.insert(
                format!("/operations/{}", operation_path_segment(name)),
                path,
            );
        }

        json!({
            "openapi": "3.2.0",
            "jsonSchemaDialect": "https://json-schema.org/draft/2020-12/schema",
            "info": metadata,
            "servers": [{"url": "/"}],
            "security": [{"bearerAuth": []}],
            "paths": paths,
            "components": {
                "securitySchemes": {"bearerAuth": {"type": "http", "scheme": "bearer"}},
                "schemas": generator.take_definitions(true)
            }
        })
    }

    /// Decode the payload and invoke the handler synchronously. File results require a carrier.
    pub fn call(&self, state: &S, caller: &UiCaller, payload: &Value) -> UiOperationReply<Value> {
        match self.dispatch(state, caller, payload) {
            Ok((_, reply)) => reply.map(|output| match output {
                OperationOutput::Json(value) => Ok(value),
                OperationOutput::File(file) => {
                    drop(file);
                    Err(UiFailure::new(
                        "operation_carrier_required",
                        "file operations require a session or HTTP carrier",
                    )
                    .with_class(UiFailureClass::Unsupported))
                }
            }),
            Err(error) => UiOperationReply::Ready(Err(error)),
        }
    }

    /// Validate and dispatch an exposed operation, preserving ownership of file results.
    /// The caller controls the file lifetime and any reference granted to a peer.
    pub fn dispatch(
        &self,
        state: &S,
        caller: &UiCaller,
        payload: &Value,
    ) -> std::result::Result<(&'static str, UiOperationReply<OperationOutput>), UiFailure> {
        self.dispatch_with_progress(state, caller, payload, None)
    }

    pub fn dispatch_with_progress(
        &self,
        state: &S,
        caller: &UiCaller,
        payload: &Value,
        request: Option<UiOperationProgress>,
    ) -> std::result::Result<(&'static str, UiOperationReply<OperationOutput>), UiFailure> {
        let name = payload
            .get("operation")
            .and_then(Value::as_str)
            .ok_or_else(invalid_input)?;
        let input = payload
            .get("input")
            .filter(|input| input.is_object())
            .ok_or_else(invalid_input)?;
        let (&name, handler) = self
            .handlers
            .get_key_value(name)
            .filter(|(_, handler)| !handler.session_only || request.is_some())
            .ok_or_else(unknown_operation)?;
        if handler.requires_idempotency_key && caller.idempotency_key.is_none() {
            return Err(UiFailure::new(
                "idempotency_key_required",
                "this operation requires an idempotency key",
            )
            .with_class(UiFailureClass::Invalid));
        }
        Ok((name, (handler.handler)(state, caller, request, input)?))
    }
}

impl UiCaller {
    /// Read the participant's self-reported caller kind. This is not authentication.
    pub fn from_participant(participant: &UiParticipant) -> Self {
        Self {
            kind: participant.caller,
            id: participant.id.clone(),
            idempotency_key: None,
        }
    }
}

#[cfg(feature = "web")]
impl<S> UiExposedOperations<S> {
    /// Run one runtime request without answering it. The Provider sends the
    /// answer when it is ready to.
    pub fn handle(
        &self,
        state: &S,
        runtime: &UiSessionRuntime,
        participants: &UiParticipants,
        request: UiRequest,
    ) -> UiOperationStep {
        let outcome = request
            .payload::<Value>()
            .map_err(|_| invalid_input())
            .and_then(|payload| {
                let participant_id = request.participant_id();
                let mut caller = participants.get(participant_id).map_or_else(
                    || UiCaller {
                        kind: UiCallerKind::Person,
                        id: participant_id.to_owned(),
                        idempotency_key: None,
                    },
                    UiCaller::from_participant,
                );
                caller.idempotency_key = payload
                    .get("idempotency_key")
                    .map(|value| value.as_str().map(str::to_owned).ok_or_else(invalid_input))
                    .transpose()?;
                let (name, reply) = self.dispatch_with_progress(
                    state,
                    &caller,
                    &payload,
                    Some(request.operation_progress()),
                )?;
                let offer_file = runtime.operation_file_issuer();
                Ok((
                    name,
                    reply.map(move |output| match output {
                        OperationOutput::Json(value) => Ok(value),
                        OperationOutput::File(file) => encode_output(name, offer_file(file)?),
                    }),
                ))
            });

        match outcome {
            Err(error) => UiOperationStep::Done(UiOperationAnswer {
                request,
                operation: None,
                result: Err(error),
            }),
            Ok((name, UiOperationReply::Ready(result))) => {
                UiOperationStep::Done(UiOperationAnswer {
                    request,
                    operation: Some(name),
                    result,
                })
            }
            Ok((name, UiOperationReply::Pending(future))) => {
                UiOperationStep::Pending(Box::pin(async move {
                    UiOperationAnswer {
                        request,
                        operation: Some(name),
                        result: future.await,
                    }
                }))
            }
        }
    }
}

#[cfg(feature = "web")]
pub enum UiOperationStep {
    Done(UiOperationAnswer),
    Pending(Pin<Box<dyn Future<Output = UiOperationAnswer> + Send>>),
}

#[cfg(feature = "web")]
pub struct UiOperationAnswer {
    request: UiRequest,
    operation: Option<&'static str>,
    result: std::result::Result<Value, UiFailure>,
}

#[cfg(feature = "web")]
impl UiOperationAnswer {
    /// The operation that ran, or `None` if no handler ran.
    pub fn operation(&self) -> Option<&'static str> {
        self.operation
    }

    pub fn succeeded(&self) -> bool {
        self.result.is_ok()
    }

    /// The encoded success value, if the operation succeeded.
    pub fn result(&self) -> Option<&Value> {
        self.result.as_ref().ok()
    }

    /// Give a successful answer a bounded chance to arrive before ending the session.
    pub async fn send_before_session_end(self) -> Result<()> {
        match self.result {
            Ok(value) => self.request.finish_before_session_end(&value).await,
            Err(error) => self.request.fail(error),
        }
    }

    /// Finish or fail the request.
    pub fn send(self) -> Result<()> {
        match self.result {
            Ok(value) => self.request.finish(&value),
            Err(error) => self.request.fail(error),
        }
    }
}

fn unknown_operation() -> UiFailure {
    UiFailure::new("operation_unknown", "the operation is unavailable")
        .with_class(UiFailureClass::NotFound)
}

fn invalid_input() -> UiFailure {
    UiFailure::new("operation_input_invalid", "the operation input is invalid")
        .with_class(UiFailureClass::Invalid)
}

fn encode_output<O: Serialize>(name: &str, result: O) -> std::result::Result<Value, UiFailure> {
    serde_json::to_value(result).map_err(|error| {
        UiFailure::new(
            "operation_output_invalid",
            format!("could not encode the output of {name}: {error}"),
        )
        .with_class(UiFailureClass::Internal)
    })
}

/// Encode an operation key as a single route segment. Escape dot segments
/// before percent encoding because URL parsers normalize even encoded dots.
fn operation_path_segment(name: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

    const PATH: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    let segment = utf8_percent_encode(name, PATH);
    if matches!(name, "." | "..") || name.starts_with('~') {
        format!("~{segment}")
    } else {
        segment.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll, Waker},
    };

    use serde::{Deserialize, Serializer};
    use serde_json::json;

    use super::*;

    #[test]
    fn caller_kind_comes_from_the_participant_declaration() {
        for kind in [UiCallerKind::Person, UiCallerKind::Program] {
            let participant = UiParticipant {
                id: "inspector".to_owned(),
                role: crate::UiParticipantRole::viewer(),
                remote: false,
                caller: kind,
                content: json!({"caller": "uninterpreted"}),
                connected: true,
                visibility: Default::default(),
            };
            let caller = UiCaller::from_participant(&participant);
            assert_eq!(caller.kind, kind);
            assert_eq!(caller.id, participant.id);
        }
    }

    #[derive(Deserialize, JsonSchema)]
    struct Input {
        number: u32,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Inspection {
        nested: Input,
        note: Option<String>,
    }

    #[derive(Serialize, JsonSchema)]
    enum Decision {
        Accept(u32),
        Reject(String),
    }

    fn inspect(_: &(), _: &UiCaller, input: Inspection) -> UiOperationReply<Decision> {
        UiOperationReply::Ready(Ok(match input.note {
            Some(note) => Decision::Reject(note),
            None => Decision::Accept(input.nested.number),
        }))
    }

    fn check_references(document: &Value, value: &Value) {
        match value {
            Value::Object(fields) => {
                if let Some(reference) = fields.get("$ref") {
                    let reference = reference.as_str().unwrap();
                    assert!(reference.starts_with(SCHEMA_PATH), "{reference}");
                    assert!(document.pointer(&reference[1..]).is_some(), "{reference}");
                }
                for value in fields.values() {
                    check_references(document, value);
                }
            }
            Value::Array(items) => {
                for value in items {
                    check_references(document, value);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn generates_session_content_schemas_without_http_routes() {
        let mut operations = UiOperations::new();
        operations
            .register("inspect", "Inspect an item.", inspect)
            .unwrap();
        operations
            .register_session(
                "review",
                "Wait for a review.",
                |_: &(), _, _, _: Inspection| -> UiOperationReply<Decision> {
                    panic!("the operation must be reached only over a session")
                },
            )
            .unwrap();
        operations
            .register_session_content::<Inspection>(UiSessionContent::ProviderValue, "row/{id}")
            .unwrap();
        operations
            .register_session_content::<u16>(UiSessionContent::ParticipantValue, "row/{id}")
            .unwrap();
        assert!(
            operations
                .register_session_content::<String>(UiSessionContent::ProviderValue, "row/{id}")
                .is_err()
        );
        operations
            .register_file("report", "Open a report.", |_: &(), _, _: Inspection| {
                UiOperationReply::Ready(Err(UiFailure::new("absent", "No report")))
            })
            .unwrap();
        let catalog = operations.expose_all().session_document();
        assert_eq!(catalog["operations"]["report"]["returns_bytes"], true);
        assert!(
            catalog["operations"]["inspect"]
                .get("returns_bytes")
                .is_none()
        );
        assert_eq!(
            catalog["content"]["provider_values"]["row/{id}"]["$ref"],
            "#/$defs/Inspection"
        );
        assert_eq!(
            catalog["$defs"]["Inspection"]["required"],
            json!(["nested"])
        );
        let reference = catalog["content"]["participant_values"]["row/{id}"]["$ref"]
            .as_str()
            .unwrap();
        assert_eq!(catalog.pointer(&reference[1..]).unwrap()["type"], "integer");
        assert!(catalog["operations"]["inspect"]["input"]["$ref"].is_string());
        assert!(catalog["operations"]["review"]["result"]["$ref"].is_string());
        let refused = operations.expose_all().call(
            &(),
            &caller(),
            &json!({"operation": "review", "input": {}}),
        );
        assert_eq!(ready(refused).unwrap_err().code(), "operation_unknown");
        let document = operations.expose_all().openapi(&UiApiInfo {
            title: "Inspector".into(),
            version: "1".into(),
            description: "Inspection API".into(),
        });
        assert!(document["paths"].get("/operations/row/{id}").is_none());
        assert!(document["paths"].get("/operations/review").is_none());
        assert!(document.get("content").is_none());
    }

    #[test]
    fn generates_a_stable_contract_for_exposed_operations() {
        let mut operations = UiOperations::new();
        operations
            .register("inspect", "Inspect an item.", inspect)
            .unwrap();
        operations
            .register("review", "Review an item.", inspect)
            .unwrap();
        operations
            .register("hidden", "Inspect privately.", inspect)
            .unwrap();
        let exposed = operations.expose(&["review", "inspect"]).unwrap();
        let info = UiApiInfo {
            title: "Inspector".into(),
            version: "1".into(),
            description: String::new(),
        };
        let document = exposed.openapi(&info);
        let paths = &document["paths"];
        assert_eq!(document["openapi"], "3.2.0");
        assert_eq!(document["security"], json!([{"bearerAuth": []}]));
        assert!(document["info"].get("description").is_none());
        assert_eq!(paths["/health"]["get"]["security"], json!([]));
        assert_eq!(paths["/openapi.json"]["get"]["security"], json!([]));
        assert!(paths.get("/operations/hidden").is_none());
        for (name, about) in [
            ("inspect", "Inspect an item."),
            ("review", "Review an item."),
        ] {
            let operation = &paths[format!("/operations/{name}")]["post"];
            assert_eq!(operation["operationId"], name);
            assert_eq!(operation["summary"], about);
            assert!(operation.get("security").is_none());
            assert_eq!(
                operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
                "#/components/schemas/Inspection"
            );
        }
        let schemas = &document["components"]["schemas"];
        assert_eq!(
            schemas
                .as_object()
                .unwrap()
                .keys()
                .filter(|name| name.starts_with("Inspection"))
                .count(),
            1
        );
        assert_eq!(schemas["Inspection"]["required"], json!(["nested"]));
        assert!(schemas["Decision"]["oneOf"].is_array());
        check_references(&document, &document);
        assert_eq!(
            serde_json::to_vec(&document).unwrap(),
            serde_json::to_vec(&exposed.openapi(&info)).unwrap()
        );
    }

    fn caller() -> UiCaller {
        UiCaller {
            kind: UiCallerKind::Person,
            id: "reviewer".to_owned(),
            idempotency_key: None,
        }
    }

    fn ready(reply: UiOperationReply<Value>) -> std::result::Result<Value, UiFailure> {
        let UiOperationReply::Ready(result) = reply else {
            panic!("expected a ready reply");
        };
        result
    }

    fn pending(reply: UiOperationReply<Value>) -> std::result::Result<Value, UiFailure> {
        let UiOperationReply::Pending(mut future) = reply else {
            panic!("expected a pending reply");
        };
        let Poll::Ready(result) = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("expected the test future to complete");
        };
        result
    }

    #[test]
    fn decodes_input_and_encodes_output_in_call_order() {
        let mut table = UiOperations::new();
        table
            .register(
                "record_number",
                "Record the supplied number.",
                |seen: &Mutex<Vec<u32>>, _, input: Input| {
                    seen.lock().unwrap().push(input.number);
                    UiOperationReply::Ready(Ok(input.number * 2))
                },
            )
            .unwrap();
        assert_eq!(table.names(), ["record_number"]);
        let operations = table.expose_all();
        let seen = Mutex::new(Vec::new());
        for (input, expected) in [
            (json!({"number": 1}), json!(2)),
            (json!({"number": 2, "extra": true}), json!(4)),
        ] {
            let payload = json!({"operation": "record_number", "input": input});
            assert_eq!(
                ready(operations.call(&seen, &caller(), &payload)).unwrap(),
                expected
            );
        }
        assert_eq!(seen.into_inner().unwrap(), [1, 2]);
    }

    #[test]
    fn rejects_invalid_and_duplicate_registration_and_unknown_exposure() {
        let mut table = UiOperations::new();
        let handler = |_: &(), _: &UiCaller, _: Input| UiOperationReply::Ready(Ok(()));
        for name in ["", "with space", "line\nbreak"] {
            assert!(
                table.register(name, "Handle input.", handler).is_err(),
                "{name}"
            );
        }
        table
            .register("9/Inspect:Report", "Handle input.", handler)
            .unwrap();
        table.register("echo", "Echo the input.", handler).unwrap();
        assert!(table.register("echo", "Echo the input.", handler).is_err());
        assert!(table.expose(&["absent"]).is_err());
    }

    #[test]
    fn rejects_blank_descriptions_and_preserves_exposed_descriptions() {
        let mut table = UiOperations::new();
        let handler = |_: &(), _: &UiCaller, _: Input| UiOperationReply::Ready(Ok(()));
        for about in ["", "  "] {
            assert!(matches!(
                table.register("echo", about, handler),
                Err(Error::InvalidOperationAbout("echo"))
            ));
        }
        table.register("echo", "Echo the input.", handler).unwrap();
        table
            .register("inspect", "Inspect the input.", handler)
            .unwrap();
        let all = table.expose_all();
        assert_eq!(all.handlers["echo"].about, "Echo the input.");
        assert_eq!(all.handlers["inspect"].about, "Inspect the input.");
        let subset = table.expose(&["inspect"]).unwrap();
        assert_eq!(subset.handlers["inspect"].about, "Inspect the input.");
    }

    #[test]
    fn request_error_defaults_to_internal_and_can_set_class() {
        let error = UiFailure::new("test_error", "test failure");
        assert_eq!(error.class(), UiFailureClass::Internal);
        assert_eq!(
            error.with_class(UiFailureClass::Denied).class(),
            UiFailureClass::Denied
        );
    }

    #[test]
    fn rejects_unavailable_operations_and_invalid_input_before_invoking_handler() {
        let mut table = UiOperations::new();
        let handler = |calls: &AtomicUsize, _: &UiCaller, _: Input| {
            calls.fetch_add(1, Ordering::Relaxed);
            UiOperationReply::Ready(Ok(()))
        };
        table
            .register("visible", "Invoke the visible operation.", handler)
            .unwrap();
        table
            .register("hidden", "Invoke the hidden operation.", handler)
            .unwrap();
        let operations = table.expose(&["visible"]).unwrap();
        let calls = AtomicUsize::new(0);
        let call_error = |payload| ready(operations.call(&calls, &caller(), &payload)).unwrap_err();
        let unknown = call_error(json!({"operation": "absent", "input": {"number": 1}}));
        let hidden = call_error(json!({"operation": "hidden", "input": {"number": 1}}));
        assert_eq!(unknown.code(), "operation_unknown");
        assert_eq!(unknown.code(), hidden.code());
        assert_eq!(unknown.class(), UiFailureClass::NotFound);
        assert_eq!(hidden.class(), UiFailureClass::NotFound);
        assert_eq!(unknown.message(), hidden.message());
        assert_eq!(unknown.hint(), hidden.hint());
        assert_eq!(unknown.is_retryable(), hidden.is_retryable());

        for payload in [
            json!({"input": {"number": 1}}),
            json!({"operation": "visible"}),
            json!({"operation": "visible", "input": 1}),
            json!({"operation": "visible", "input": {}}),
        ] {
            let error = call_error(payload);
            assert_eq!(error.code(), "operation_input_invalid");
            assert_eq!(error.class(), UiFailureClass::Invalid);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn encodes_pending_output() {
        let mut table = UiOperations::new();
        table
            .register("echo", "Echo the input.", |_: &(), _, input: Input| {
                UiOperationReply::Pending(Box::pin(async move { Ok(input.number) }))
            })
            .unwrap();
        let payload = json!({"operation": "echo", "input": {"number": 7}});
        let reply = table.expose_all().call(&(), &caller(), &payload);
        assert_eq!(pending(reply).unwrap(), json!(7));
    }

    #[derive(JsonSchema)]
    struct InvalidOutput;

    impl Serialize for InvalidOutput {
        fn serialize<T: Serializer>(&self, _: T) -> std::result::Result<T::Ok, T::Error> {
            Err(serde::ser::Error::custom("test encoding error"))
        }
    }

    fn assert_invalid_output(error: UiFailure, name: &str, calls: &AtomicUsize) {
        assert_eq!(error.code(), "operation_output_invalid");
        assert_eq!(error.class(), UiFailureClass::Internal);
        assert!(!error.is_retryable());
        assert_eq!(error.hint(), None);
        assert!(error.message().contains(name));
        assert!(error.message().contains("test encoding error"));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn rejects_unencodable_ready_output() {
        let mut table = UiOperations::new();
        table
            .register(
                "ready_output",
                "Return an output immediately.",
                |calls: &AtomicUsize, _, _: Input| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    UiOperationReply::Ready(Ok(InvalidOutput))
                },
            )
            .unwrap();
        let calls = AtomicUsize::new(0);
        let payload = json!({"operation": "ready_output", "input": {"number": 7}});
        let reply = table.expose_all().call(&calls, &caller(), &payload);
        assert_invalid_output(ready(reply).unwrap_err(), "ready_output", &calls);
    }

    #[test]
    fn rejects_unencodable_pending_output() {
        let mut table = UiOperations::new();
        table
            .register(
                "pending_output",
                "Return an output asynchronously.",
                |calls: &AtomicUsize, _, _: Input| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    UiOperationReply::Pending(Box::pin(async { Ok(InvalidOutput) }))
                },
            )
            .unwrap();
        let calls = AtomicUsize::new(0);
        let payload = json!({"operation": "pending_output", "input": {"number": 7}});
        let reply = table.expose_all().call(&calls, &caller(), &payload);
        assert_invalid_output(pending(reply).unwrap_err(), "pending_output", &calls);
    }
}
