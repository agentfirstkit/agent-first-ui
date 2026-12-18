import io
import unittest

from agent_first_data import json_progress

from agent_first_ui import PageSession, RequestContext, UiError, ViewSession
from agent_first_ui._wire import decode, encode


class SessionTests(unittest.TestCase):
    def setUp(self):
        self.page = PageSession()
        self.page._output = io.BytesIO()
        self.context = RequestContext(
            self.page,
            {
                "request_id": 1,
                "participant_id": "guest",
                "payload": {"text": "你好"},
            },
        )

    def frames(self):
        return [decode(line) for line in self.page._output.getvalue().splitlines()]

    def test_unicode_frame_and_unknown_field(self):
        event = {"event": "focus", "values": {"demo:item": "你好"}, "future": {}}
        self.assertEqual(
            decode(encode(json_progress(event)).rstrip(b"\n"))["progress"], event
        )

    def test_oversized_frame_never_reaches_writer(self):
        with self.assertRaises(ValueError):
            self.page.publish_value("state", "界" * 400000)
        self.assertEqual(self.frames(), [])

    def test_only_one_terminal_reply(self):
        self.assertTrue(self.context.progress({"waiting": True}))
        self.assertTrue(self.context.result({"done": True}))
        self.assertFalse(self.context.error(UiError("duplicate", "Duplicate response")))
        self.assertFalse(self.context.progress({"late": True}))
        self.assertEqual(
            [frame["progress"]["event"] for frame in self.frames()],
            ["request_progress", "request_result"],
        )

    def test_an_error_answers_with_every_field(self):
        error = UiError(
            "demo_item_busy",
            "The item is being edited",
            hint="Try again",
            retryable=True,
            error_class="conflict",
            details={"holder": "console"},
            retry_after_ms=1500,
        )
        self.assertTrue(self.context.error(error))
        [frame] = self.frames()
        self.assertEqual(
            frame["progress"],
            {
                "event": "request_error",
                "request_id": 1,
                "error": {
                    "code": "demo_item_busy",
                    "message": "The item is being edited",
                    "hint": "Try again",
                    "retryable": True,
                    "class": "conflict",
                    "details": {"holder": "console"},
                    "retry_after_ms": 1500,
                },
            },
        )
        again = UiError.from_json(frame["progress"]["error"])
        self.assertEqual(again.to_json(), error.to_json())

    def test_a_raised_error_answers_the_request(self):
        def handler(_context):
            raise UiError("demo_denied", "Not yours", error_class="denied")

        self.page._handle_request(handler, self.context)
        [frame] = self.frames()
        self.assertEqual(frame["progress"]["error"]["class"], "denied")
        self.assertEqual(frame["progress"]["error"]["code"], "demo_denied")

    def test_an_error_class_must_be_one_of_afui_s(self):
        with self.assertRaises(ValueError):
            UiError("code", "message", error_class="busy")

    def test_cancelled_request_suppresses_late_reply(self):
        self.context.cancelled_event.set()
        self.assertFalse(self.context.result(None))
        self.assertFalse(self.context.progress(None))
        self.assertEqual(self.frames(), [])

    def test_modes_register_separate_handlers(self):
        with self.assertRaises(ValueError):
            self.page.on("action")
        with self.assertRaises(ValueError):
            ViewSession().on("request")

    def test_structured_log_fields_are_redacted(self):
        self.page.log("info", "ready", credential_secret="canary")
        self.assertEqual(self.frames()[0]["log"]["credential_secret"], "***")
