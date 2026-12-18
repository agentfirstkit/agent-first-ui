"""AFDATA framing and diagnostic streams."""

from __future__ import annotations

import io
import json
import logging
import threading

from agent_first_data import validate_protocol_event

MAX_FRAME_BYTES = 1048576


def encode(event):
    body = json.dumps(
        event.build().to_dict(),
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
    ).encode("utf-8")
    if len(body) > MAX_FRAME_BYTES:
        raise ValueError("AFUI frame exceeds 1048576 UTF-8 bytes")
    return body + b"\n"


def decode(line):
    if len(line) > MAX_FRAME_BYTES:
        raise ValueError("AFUI frame exceeds 1048576 UTF-8 bytes")
    event = json.loads(line.decode("utf-8"))
    validate_protocol_event(event)
    return event


class LogStream(io.TextIOBase):
    def __init__(self, log, level):
        self._log = log
        self._level = level
        self._local = threading.local()

    @property
    def encoding(self):
        return "utf-8"

    def write(self, text):
        content = getattr(self._local, "pending", "") + text
        lines = content.split("\n")
        self._local.pending = lines.pop()
        for line in lines:
            if line:
                self._log(self._level, line)
        if len(self._local.pending) > MAX_FRAME_BYTES // 4:
            self.flush()
        return len(text)

    def flush(self):
        pending = getattr(self._local, "pending", "")
        self._local.pending = ""
        if pending:
            self._log(self._level, pending)


class LogHandler(logging.Handler):
    def __init__(self, log):
        super().__init__()
        self._log = log

    def emit(self, record):
        self._log(record.levelname.lower(), record.getMessage(), logger=record.name)
