"""Synchronous session API. A reader dispatches work to a thread pool."""

from __future__ import annotations

import base64
import logging
import os
import selectors
import socket
import sys
import threading
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from time import monotonic
from typing import Literal, NamedTuple, TypedDict

from agent_first_data import (
    json_error,
    json_log,
    json_progress,
    json_result,
    redacted_value,
)

from ._wire import MAX_FRAME_BYTES, LogHandler, LogStream, decode, encode


class _RenderContractVersion(TypedDict):
    version: str


class RenderContract(_RenderContractVersion, total=False):
    extensions: dict[str, str]


class ViewerRendering(TypedDict, total=False):
    panel: str
    locale: str
    implements: RenderContract


class FocusOffer(TypedDict):
    dispositions: dict[str, list[Literal["new", "background"]]]


class HostOffer(TypedDict, total=False):
    focus: FocusOffer
    open_external: dict[str, object]


class ViewerRole(TypedDict):
    viewer: ViewerRendering


class HostRole(TypedDict):
    host: HostOffer


class Participant(TypedDict):
    participant_id: str
    role: ViewerRole | HostRole
    remote: bool
    connected: bool
    visibility: Literal["unknown", "visible", "hidden"]
    caller: Literal["person", "program"]
    content: object


_COMMON_EVENTS = frozenset(
    ("focus", "participants", "participant_refused", "bytes_revoked")
)
# How many host requests, requests to participants and byte reads may be open at
# once, each kind on its own; more wait their turn.
_OPEN_LIMIT = 32
_PROCESS_PIPES = threading.Lock()
# The events that answer a numbered call: which calls, and the id's field.
_ANSWERS = {
    "host_result": ("_host_calls", "request_id"),
    "bytes_offered": ("_offer_calls", "offer_id"),
    "bytes_chunk": ("_read_calls", "read_id"),
}


_ERROR_CLASSES = frozenset(
    (
        "invalid",
        "denied",
        "not_found",
        "conflict",
        "too_large",
        "internal",
        "unprocessable",
        "unsupported",
        "unavailable",
    )
)


class UiError(Exception):
    """Why a request failed: AFUI's one error shape.

    Raise it from a request handler, or pass it to `RequestContext.error`, to
    answer the request with every field; `request_host` and the helpers built
    on it raise it when the host request failed. `error_class` is one of AFUI's request error classes.
    """

    def __init__(
        self,
        code,
        message,
        *,
        hint=None,
        retryable=False,
        error_class="internal",
        details=None,
        retry_after_ms=None,
    ):
        if not code or not message:
            raise ValueError("an error requires a code and message")
        if error_class not in _ERROR_CLASSES:
            raise ValueError(f"{error_class!r} is not an AFUI error class")
        if retry_after_ms is not None and (
            not isinstance(retry_after_ms, int) or retry_after_ms < 0
        ):
            raise ValueError("retry_after_ms must be a non-negative integer")
        super().__init__(message)
        self.code = code
        self.message = message
        self.hint = hint
        self.retryable = retryable
        self.error_class = error_class
        self.details = details
        self.retry_after_ms = retry_after_ms

    def to_json(self):
        """The error as the script protocol carries it."""
        body = {
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
            "class": self.error_class,
        }
        if self.hint is not None:
            body["hint"] = self.hint
        if self.details is not None:
            body["details"] = self.details
        if self.retry_after_ms is not None:
            body["retry_after_ms"] = self.retry_after_ms
        return body

    @classmethod
    def from_json(cls, body):
        """An error the script protocol carried."""
        return cls(
            body["code"],
            body["message"],
            hint=body.get("hint"),
            retryable=body.get("retryable", False),
            error_class=body.get("class", "internal"),
            details=body.get("details"),
            retry_after_ms=body.get("retry_after_ms"),
        )


class Audience:
    """Whom a value or a message is for: every participant, the participants watching a
    key, or one participant. Build one with `Audience.all()`,
    `Audience.watching(key)` or `Audience.participant(participant_id)`."""

    __slots__ = ("_wire",)

    def __init__(self, wire):
        self._wire = wire

    @classmethod
    def all(cls):
        """Every participant: the same as passing no audience."""
        return cls({"all": {}})

    @classmethod
    def watching(cls, key):
        """The participants watching `key`. For a value, `key` is the value's own key."""
        if not isinstance(key, str) or not key:
            raise ValueError("a watching audience names a key")
        return cls({"watching": {"key": key}})

    @classmethod
    def participant(cls, participant_id):
        """One participant."""
        if not isinstance(participant_id, str) or not participant_id:
            raise ValueError("a participant audience names a participant")
        return cls({"participant": {"participant_id": participant_id}})

    def to_json(self):
        """The audience as the script protocol carries it."""
        [(choice, body)] = self._wire.items()
        return {choice: dict(body)}

    def __eq__(self, other):
        return isinstance(other, Audience) and self._wire == other._wire

    def __hash__(self):
        return hash(repr(self._wire))

    def __repr__(self):
        return f"Audience({self._wire!r})"


class BytesSource:
    """Where offered bytes come from. Build one with `BytesSource.memory(data)`,
    `BytesSource.file(path)` or `BytesSource.growing(sequential=False)`."""

    __slots__ = ("_wire",)

    def __init__(self, wire):
        self._wire = wire

    @classmethod
    def memory(cls, data):
        """Bytes held whole."""
        return cls(
            {"memory": {"data_base64": base64.b64encode(bytes(data)).decode("ascii")}}
        )

    @classmethod
    def file(cls, path):
        """A file read by position, never whole, from an absolute path."""
        path = os.fspath(path)
        if not os.path.isabs(path):
            raise ValueError("a file source's path is absolute")
        return cls({"file": {"path": path}})

    @classmethod
    def growing(cls, sequential=False):
        """Bytes appended with `BytesOffer.append` until `BytesOffer.finish`.
        A sequential source releases what a reader has moved past."""
        return cls({"growing": {"sequential": bool(sequential)}})

    def to_json(self):
        """The source as the script protocol carries it."""
        return self._wire


class BytesRef(NamedTuple):
    """A reference to offered bytes, to put in a value, a message or an answer."""

    ref_id: str
    media_type: str
    size_bytes: int | None = None
    url: str | None = None

    @classmethod
    def from_json(cls, body):
        return cls(
            body["ref_id"], body["media_type"], body.get("size_bytes"), body.get("url")
        )

    def to_json(self):
        """The reference as the protocol carries it; absent fields left out."""
        return {
            name: value for name, value in self._asdict().items() if value is not None
        }


class BytesChunk(NamedTuple):
    """What one read returned: the bytes, and whether the source ends with them."""

    data: bytes
    end: bool


class BytesOffer:
    """Bytes this Provider offers the participants, made by `offer_bytes`.

    `reference` is what to hand a participant. `withdraw()` takes the offer away;
    leaving a `with` block does too. An offer made with `revoke_on_release`
    is withdrawn by the runtime when a reader releases it, and a
    `bytes_revoked` event carrying this `offer_id` says so.
    """

    def __init__(self, session, offer_id, reference, revoke_on_release):
        self._session = session
        self.offer_id = offer_id
        self.reference = reference
        self.revoke_on_release = revoke_on_release
        self._withdrawn = False

    def append(self, data):
        """Add bytes to a growing source."""
        self._session._send(
            "bytes_append",
            offer_id=self.offer_id,
            data_base64=base64.b64encode(bytes(data)).decode("ascii"),
        )

    def finish(self):
        """End a growing source."""
        self._session._send("bytes_finish", offer_id=self.offer_id)

    def withdraw(self):
        """Take the offer away. Does nothing the second time."""
        with self._session._condition:
            if self._withdrawn or self._session._closed:
                return
            self._withdrawn = True
            self._session._send("bytes_withdraw", offer_id=self.offer_id)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.withdraw()


class ParticipantRequest:
    """A request this Provider made to one participant, made by `request_participant`.

    `result()` waits for the participant's answer. `cancel()` withdraws the request:
    the participant is told, and `result()` raises `UiError` `ui_request_cancelled`.
    `request_id` is None while the request waits for one of the 32 open turns.
    """

    def __init__(self, session, participant_id, payload, timeout_ms, on_progress):
        self._session = session
        self.participant_id = participant_id
        self.request_id = None
        self._payload = payload
        self._timeout_ms = timeout_ms
        self._on_progress = on_progress
        # Progress payloads and the end, in the order they arrived; drained in
        # order on the worker pool, so the result follows every progress call.
        self._arrived = deque()
        self._draining = False
        self._outcome = None

    def result(self):
        """The participant's answer. Raises `UiError` when the request failed or was
        withdrawn, `RuntimeError` when the session closed first."""
        with self._session._condition:
            while self._outcome is None:
                if self._session._closed:
                    raise RuntimeError("the AFUI session is closed")
                self._session._condition.wait()
            outcome = self._outcome
        if isinstance(outcome, UiError):
            raise outcome
        return outcome[0]

    def cancel(self):
        """Withdraw the request. Returns False when it had already ended."""
        session = self._session
        with session._condition:
            if self._outcome is not None:
                return False
            self._outcome = UiError("ui_request_cancelled", "The request was withdrawn")
            self._arrived.clear()
            calls = session._participant_calls
            if self.request_id is None:
                calls.queue.remove(self)
            elif calls.open.pop(self.request_id, None) is not None:
                if not session._closed:
                    session._send("participant_cancel", request_id=self.request_id)
                session._start_participant_requests()
            session._condition.notify_all()
            return True

    def _arrive(self, item, pool):
        """Take a progress payload or the end; the session's lock is held."""
        if self._outcome is not None:
            return
        if item[0] == "progress" and self._on_progress is None:
            return
        self._arrived.append(item)
        if not self._draining:
            self._draining = True
            pool.submit(self._drain)

    def _drain(self):
        session = self._session
        while True:
            with session._condition:
                if not self._arrived or self._outcome is not None:
                    self._draining = False
                    return
                kind, body = self._arrived.popleft()
                if kind == "end":
                    self._outcome = (
                        UiError.from_json(body["error"])
                        if "error" in body
                        else (body.get("payload"),)
                    )
                    session._condition.notify_all()
                    continue
            try:
                self._on_progress(body)
            except Exception:  # noqa: BLE001 - caller code must not end the session
                session.log("error", "The Provider progress handler failed")


class _Calls:
    """One kind of numbered call the Provider makes: its ids rise, at most
    `limit` are open at once, and the rest wait their turn in order."""

    def __init__(self, limit=_OPEN_LIMIT):
        self.limit = limit
        self.queue = deque()
        self.open = {}
        self.last_id = 0

    def has_room(self):
        return self.limit is None or len(self.open) < self.limit


class RequestContext:
    """One Page request or View action."""

    def __init__(self, session, event):
        self._session = session
        self.request_id = event["request_id"]
        self.participant_id = event["participant_id"]
        self.payload = event["payload"]
        self.panel = event.get("panel")
        self.data_model = event.get("data_model")
        self.cancelled_event = threading.Event()
        self._finished = False

    @property
    def cancelled(self):
        return self.cancelled_event.is_set()

    def _reply(self, event, terminal=False, **fields):
        with self._session._condition:
            if self.cancelled or self._finished or self._session._closed:
                return False
            self._session._send(event, request_id=self.request_id, **fields)
            if terminal:
                self._finished = True
            return True

    def progress(self, payload):
        return self._reply("request_progress", payload=payload)

    def result(self, payload):
        return self._reply("request_result", terminal=True, payload=payload)

    def error(self, error):
        """Answer with a `UiError`."""
        if not isinstance(error, UiError):
            raise TypeError("a request is answered with a UiError")
        return self._reply("request_error", terminal=True, error=error.to_json())


class _Session:
    def __init__(self, *, workers=64, unknown_event=None):
        if workers < 1:
            raise ValueError("workers must be positive")
        self._workers = workers
        self._unknown_event = unknown_event
        self._condition = threading.Condition()
        self._write_lock = threading.Lock()
        self._handlers = {}
        self._requests = {}
        self._host_calls = _Calls()
        self._read_calls = _Calls()
        # Every offer is answered at once, so offers need no turn.
        self._offer_calls = _Calls(limit=None)
        self._participant_calls = _Calls()
        self._closed = False
        self._started = False
        self._failure = None
        self._output = None
        self._terminal = False

    def on(self, event, handler=None):
        """Register an event callback, directly or as a decorator."""
        if event not in self._events | _COMMON_EVENTS:
            raise ValueError(f"{event!r} is unavailable for this renderer")

        def register(callback):
            self._handlers[event] = callback
            return callback

        return register if handler is None else register(handler)

    def _write(self, event, *, terminal=False):
        line = encode(event)
        with self._write_lock:
            if self._terminal:
                return
            if self._output is None:
                raise RuntimeError("the AFUI session must be running")
            self._output.write(line)
            self._output.flush()
            self._terminal = terminal

    def _send(self, event, **fields):
        self._write(json_progress({"event": event, **fields}))

    def log(self, level, message, **fields):
        self._write(
            json_log(redacted_value({**fields, "level": level, "message": message}))
        )

    def set_waiting(self, waiting):
        self._send("session_waiting", waits_for_decision=waiting)

    def finish(self, payload):
        self._write(json_result(redacted_value(payload)), terminal=True)
        self.close()

    def fail(self, code, message, retryable=False):
        self._write(json_error(code, message).retryable_if(retryable), terminal=True)
        self.close()

    def request_host(self, method, body, timeout=30):
        """Ask a host, by method name and that method's body, and wait for its answer.

        Returns the method's result body. Raises `UiError` when the request
        failed, `ui_request_unsupported` when no host offers the method among
        them. After `timeout` seconds (None waits for ever) the request is
        withdrawn, the host is told, and `TimeoutError` is raised. At most 32
        host requests are open at once; more wait their turn, in order.
        """
        answer = self._call(
            self._host_calls,
            lambda request_id: self._send(
                "host_request", request_id=request_id, method={method: body}
            ),
            lambda request_id: self._send("host_cancel", request_id=request_id),
            timeout,
        )
        if "error" in answer:
            raise UiError.from_json(answer["error"])
        return answer["result"][method]

    def _call(self, calls, send, withdraw, timeout):
        """Take the next id of `calls` in turn, send it, and wait for its answer.

        When `timeout` seconds pass first, the call is withdrawn, so no answer
        follows and its turn frees, and `TimeoutError` is raised.
        """
        deadline = None if timeout is None else monotonic() + timeout
        slot = []
        ticket = object()
        with self._condition:
            calls.queue.append(ticket)
            try:
                while not (calls.queue[0] is ticket and calls.has_room()):
                    self._wait(deadline)
            finally:
                calls.queue.remove(ticket)
                self._condition.notify_all()

            if self._closed:
                raise RuntimeError("the AFUI session is closed")
            calls.last_id += 1
            call_id = calls.last_id
            send(call_id)
            calls.open[call_id] = slot
            try:
                while not slot:
                    self._wait(deadline)
            finally:
                if calls.open.pop(call_id, None) is not None:
                    self._condition.notify_all()
                    if not self._closed:
                        withdraw(call_id)
        return slot[0]

    def offer_bytes(self, source, media_type, *, revoke_on_release=False):
        """Offer bytes the participants can read, under the launch configuration's
        `bytes_policy`, and return the `BytesOffer` once the runtime holds it.

        `source` is a `BytesSource`. Raises `UiError` when the runtime refused
        the offer, such as `runtime_blob` when the launch set no `bytes_policy`.
        """
        if not isinstance(source, BytesSource):
            raise TypeError("an offer's source is a BytesSource")
        fields = {"media_type": media_type, "source": source.to_json()}
        if revoke_on_release:
            fields["revoke_on_release"] = True
        offer_id = []

        def send(call_id):
            offer_id.append(call_id)
            self._send("bytes_offer", offer_id=call_id, **fields)

        answer = self._call(
            self._offer_calls,
            send,
            lambda call_id: self._send("bytes_withdraw", offer_id=call_id),
            None,
        )
        if "error" in answer:
            raise UiError.from_json(answer["error"])
        return BytesOffer(
            self,
            offer_id[0],
            BytesRef.from_json(answer["reference"]),
            revoke_on_release,
        )

    def read_bytes(self, participant_id, ref_id, offset, max_len, timeout=30):
        """Read up to `max_len` bytes at `offset` of the bytes a participant offered,
        such as the `ref` of a file a FileInput holds, and return a `BytesChunk`.

        Raises `UiError` when the read failed; `ui_bytes_connection_lost` is
        retryable. After `timeout` seconds (None waits for ever) the read is
        withdrawn and `TimeoutError` is raised. At most 32 reads are open at
        once; more wait their turn, in order.
        """
        answer = self._call(
            self._read_calls,
            lambda read_id: self._send(
                "bytes_read",
                read_id=read_id,
                participant_id=participant_id,
                ref_id=ref_id,
                offset=offset,
                max_len=max_len,
            ),
            lambda read_id: self._send("bytes_read_cancel", read_id=read_id),
            timeout,
        )
        if "error" in answer:
            raise UiError.from_json(answer["error"])
        return BytesChunk(base64.b64decode(answer["data_base64"]), answer["end"])

    def read_all_bytes(self, participant_id, ref_id, *, max_len=65536, timeout=30):
        """Every byte a participant offered: `read_bytes` from offset 0 until the end,
        `max_len` at a time, each read within `timeout` seconds."""
        held = bytearray()
        while True:
            chunk = self.read_bytes(participant_id, ref_id, len(held), max_len, timeout)
            held += chunk.data
            if chunk.end:
                return bytes(held)

    def release_bytes(self, participant_id, ref_id):
        """Tell a participant this Provider is done with the bytes it offered."""
        self._send("bytes_release", participant_id=participant_id, ref_id=ref_id)

    def request_focus(self, values, panel=None, timeout=30):
        """Ask a host to take focus: `request_host` with the `focus` method.

        `panel` names the declared panel that asks; the default panel when
        None. Returns whether the host took focus.
        """
        body = {"values": values}
        if panel is not None:
            body["panel"] = panel
        return self.request_host("focus", body, timeout)["accepted"]

    def open_external(self, url, timeout=30):
        """Ask a host to open a plain http or https URL in the person's own
        browser: `request_host` with the `open_external` method."""
        self.request_host("open_external", {"url": url}, timeout)

    def _wait(self, deadline):
        if self._closed:
            raise RuntimeError("the AFUI session is closed")
        remaining = None if deadline is None else deadline - monotonic()
        if remaining is not None and remaining <= 0:
            raise TimeoutError("AFUI request timed out")
        self._condition.wait(remaining)

    def close(self):
        """Wake the reader and cancel outstanding callbacks."""
        with self._condition:
            if self._closed:
                return
            self._closed = True
            for context in self._requests.values():
                context.cancelled_event.set()
            self._condition.notify_all()
            if self._started and hasattr(self, "_wake"):
                self._wake.send(b"\0")

    def _handle_request(self, handler, context):
        try:
            if not context.cancelled:
                context.result(handler(context))
        except UiError as error:
            context.error(error)
        except Exception:  # noqa: BLE001 - caller code must not end the session
            context.error(
                UiError("provider_handler_failed", "The Provider handler failed")
            )
        finally:
            with self._condition:
                self._requests.pop(context.request_id, None)

    def _handle_event(self, handler, event):
        try:
            handler(event)
        except Exception:  # noqa: BLE001 - caller code must not end the session
            self.log("error", "The Provider event handler failed")

    def _dispatch(self, event, pool):
        body = event.get("progress")
        if not isinstance(body, dict):
            return
        kind = body.get("event")
        if not isinstance(kind, str):
            return
        handler = self._handlers.get(kind)
        with self._condition:
            if self._closed:
                return
            if kind == "cancel":
                context = self._requests.get(body["request_id"])
                if context is not None:
                    context.cancelled_event.set()
            elif kind in _ANSWERS:
                calls = getattr(self, _ANSWERS[kind][0])
                slot = calls.open.pop(body[_ANSWERS[kind][1]], None)
                if slot is not None:
                    slot.append(body)
                    self._condition.notify_all()
            elif kind in ("participant_progress", "participant_result"):
                calls = self._participant_calls
                request = calls.open.get(body["request_id"])
                if request is not None:
                    if kind == "participant_result":
                        del calls.open[body["request_id"]]
                        request._arrive(("end", body), pool)
                        self._start_participant_requests()
                    else:
                        request._arrive(("progress", body["payload"]), pool)
            elif kind == self._request_event:
                context = RequestContext(self, body)
                if context.request_id not in self._requests:
                    self._requests[context.request_id] = context
                    pool.submit(
                        self._handle_request,
                        handler or self._unhandled_request,
                        context,
                    )
            else:
                if kind not in self._events | _COMMON_EVENTS:
                    handler = self._unknown_event
                if handler is not None:
                    pool.submit(self._handle_event, handler, body)

    @staticmethod
    def _unhandled_request(context):
        context.error(
            UiError(
                "provider_request_unhandled",
                "The Provider has no handler",
                error_class="unsupported",
            )
        )

    def _read(self, wake, pool):
        data = bytearray()
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(0, selectors.EVENT_READ)
                selector.register(wake, selectors.EVENT_READ)
                while not self._closed:
                    for key, _ in selector.select():
                        if key.fileobj == wake:
                            return
                        chunk = os.read(0, 65536)
                        if not chunk:
                            if data:
                                self._dispatch(decode(data), pool)
                            return
                        data.extend(chunk)
                        lines = data.split(b"\n")
                        data = lines.pop()
                        if len(data) > MAX_FRAME_BYTES:
                            raise ValueError("AFUI frame exceeds 1048576 UTF-8 bytes")
                        for line in lines:
                            if self._closed:
                                return
                            self._dispatch(decode(line.removesuffix(b"\r")), pool)
        except Exception as error:  # noqa: BLE001 - caller code must not end the session
            self._failure = error
        finally:
            self.close()

    def run(self, startup=None):
        """Own the process protocol pipes until EOF or close()."""
        if not _PROCESS_PIPES.acquire(blocking=False):
            raise RuntimeError("another AFUI session owns the process pipes")
        try:
            self._run(startup)
        finally:
            _PROCESS_PIPES.release()

    def _run(self, startup):
        with self._condition:
            if self._started or self._closed:
                raise RuntimeError("an AFUI session can only run once")
            self._started = True

        with ExitStack() as stack:
            for fd, stream in ((1, sys.stdout), (2, sys.stderr)):
                stream.flush()
                saved = os.dup(fd)
                stack.callback(os.close, saved)
                stack.callback(os.dup2, saved, fd)
                if fd == 1:
                    self._output = stack.enter_context(os.fdopen(os.dup(saved), "wb"))
                    stack.callback(setattr, self, "_output", None)
                with open(os.devnull, "wb") as sink:
                    os.dup2(sink.fileno(), fd)

            stdout = LogStream(self.log, "info")
            stderr = LogStream(self.log, "error")
            stack.enter_context(redirect_stdout(stdout))
            stack.enter_context(redirect_stderr(stderr))
            stack.callback(stdout.flush)
            stack.callback(stderr.flush)
            root = logging.getLogger()
            handler = LogHandler(self.log)
            root.addHandler(handler)
            stack.callback(root.removeHandler, handler)

            wake, self._wake = socket.socketpair()
            stack.enter_context(wake)
            stack.enter_context(self._wake)
            with ThreadPoolExecutor(max_workers=self._workers) as pool:
                reader = threading.Thread(target=self._read, args=(wake, pool))
                reader.start()
                try:
                    if startup is not None:
                        startup(self)
                    reader.join()
                    if self._failure is not None:
                        self.fail(
                            "provider_input_failed",
                            "The Provider could not read host events",
                        )
                except Exception:  # noqa: BLE001 - caller code must not end the session
                    self.fail("provider_session_failed", "The Provider session failed")
                finally:
                    self.close()
                    reader.join()


class PageSession(_Session):
    _request_event = "request"
    _events = frozenset(
        (
            "request",
            "message",
            "participant_values",
            "participant_restarted",
            "participant_fell_behind",
            "watched",
        )
    )

    def on_request(self, handler=None):
        return self.on("request", handler)

    def publish_value(self, key, payload, *, audience=None):
        """Publish `payload` under `key`; None publishes JSON null. `audience` is an
        `Audience`, every participant when None; a watching audience names `key`."""
        self._send("value", key=key, payload=payload, **_audience(audience))

    def clear_value(self, key, *, audience=None):
        """Remove a published key for the given audience."""
        self._send("value_clear", key=key, **_audience(audience))

    def send_message(self, payload, *, audience=None):
        """Send an ordered message to an `Audience`, every participant when None."""
        self._send("message", payload=payload, **_audience(audience))

    def start_participant(self, participant_id, payload):
        """Hand a participant that started from nothing (`participant_restarted`) its full
        state as one ordered message, and open a gated session's gate for it."""
        self._send("start_participant", participant_id=participant_id, payload=payload)

    def request_participant(
        self, participant_id, payload, *, timeout_ms, on_progress=None
    ):
        """Ask one participant and return the `ParticipantRequest` that waits for its answer.

        The runtime ends the request with `ui_request_timeout` after
        `timeout_ms` milliseconds. `on_progress` is called with each progress
        payload the participant reports, in order, before `result()` returns. At
        most 32 requests to participants are open at once; more wait their turn, in
        order, and are sent as turns free.
        """
        if (
            not isinstance(timeout_ms, int)
            or isinstance(timeout_ms, bool)
            or timeout_ms < 1
        ):
            raise ValueError("timeout_ms must be a positive integer")
        request = ParticipantRequest(
            self, participant_id, payload, timeout_ms, on_progress
        )
        with self._condition:
            if self._closed:
                raise RuntimeError("the AFUI session is closed")
            self._participant_calls.queue.append(request)
            self._start_participant_requests()
        return request

    def _start_participant_requests(self):
        """Send the waiting requests to participants that have a turn; the lock is held."""
        calls = self._participant_calls
        while calls.queue and calls.has_room() and not self._closed:
            request = calls.queue.popleft()
            calls.last_id += 1
            request.request_id = calls.last_id
            try:
                self._send(
                    "participant_request",
                    request_id=request.request_id,
                    participant_id=request.participant_id,
                    payload=request._payload,
                    timeout_ms=request._timeout_ms,
                )
            except ValueError as error:
                request._outcome = UiError(
                    "provider_frame_too_large", str(error), error_class="too_large"
                )
                self._condition.notify_all()
                continue
            calls.open[request.request_id] = request


class ViewSession(_Session):
    _request_event = "action"
    _events = frozenset(("action", "edit", "view_rejected", "fault"))

    def on_action(self, handler=None):
        return self.on("action", handler)

    def send_view(self, messages, *, panel=None):
        fields = {} if panel is None else {"panel": panel}
        self._send("view", messages=messages, **fields)


def _audience(audience):
    if audience is None:
        return {}
    if not isinstance(audience, Audience):
        raise TypeError("an audience is an Audience")
    return {"audience": audience.to_json()}
