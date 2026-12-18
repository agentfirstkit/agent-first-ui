import queue
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor

from agent_first_ui import Audience, BytesRef, BytesSource, PageSession, UiError


def deliver(session, pool, event, **fields):
    session._dispatch({"progress": {"event": event, **fields}}, pool)


class Recorder:
    """A page session whose sent events land in a queue."""

    def __init__(self):
        self.session = PageSession()
        self.sent = queue.Queue()
        self.session._send = lambda event, **fields: self.sent.put((event, fields))

    def next(self):
        return self.sent.get(timeout=5)


class AudienceTests(unittest.TestCase):
    def test_value_and_message_to_the_watchers_of_a_key(self):
        page = Recorder()
        page.session.publish_value(
            "ticket", {"open": True}, audience=Audience.watching("ticket")
        )
        page.session.send_message(
            {"to": "ticket"}, audience=Audience.watching("ticket")
        )
        self.assertEqual(
            page.next(),
            (
                "value",
                {
                    "key": "ticket",
                    "payload": {"open": True},
                    "audience": {"watching": {"key": "ticket"}},
                },
            ),
        )
        self.assertEqual(
            page.next(),
            (
                "message",
                {
                    "payload": {"to": "ticket"},
                    "audience": {"watching": {"key": "ticket"}},
                },
            ),
        )

    def test_null_and_clear_use_separate_events(self):
        page = Recorder()
        selection = Audience.watching("selection")
        page.session.publish_value("selection", None, audience=selection)
        page.session.clear_value("selection", audience=selection)
        fields = {"key": "selection", "audience": {"watching": {"key": "selection"}}}
        self.assertEqual(page.next(), ("value", {**fields, "payload": None}))
        self.assertEqual(page.next(), ("value_clear", fields))

    def test_every_audience_has_one_key(self):
        self.assertEqual(Audience.all().to_json(), {"all": {}})
        self.assertEqual(
            Audience.participant("console").to_json(),
            {"participant": {"participant_id": "console"}},
        )
        page = Recorder()
        page.session.send_message({"all": True})
        self.assertEqual(page.next(), ("message", {"payload": {"all": True}}))
        with self.assertRaises(TypeError):
            page.session.send_message({}, audience="watching")


class ParticipantRequestTests(unittest.TestCase):
    def test_a_participant_request_reports_progress_then_its_answer(self):
        page = Recorder()
        progress = []
        with ThreadPoolExecutor(max_workers=4) as pool:
            asked = page.session.request_participant(
                "console",
                {"question": "answer"},
                timeout_ms=10000,
                on_progress=progress.append,
            )
            self.assertEqual(
                page.next(),
                (
                    "participant_request",
                    {
                        "request_id": 1,
                        "participant_id": "console",
                        "payload": {"question": "answer"},
                        "timeout_ms": 10000,
                    },
                ),
            )
            deliver(
                page.session,
                pool,
                "participant_progress",
                request_id=1,
                payload={"thinking": True},
            )
            deliver(
                page.session,
                pool,
                "participant_result",
                request_id=1,
                payload={"answer": "console"},
            )
            self.assertEqual(asked.result(), {"answer": "console"})
            self.assertEqual(progress, [{"thinking": True}])

    def test_a_failed_participant_request_raises_its_error(self):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            asked = page.session.request_participant("console", {}, timeout_ms=1)
            page.next()
            deliver(
                page.session,
                pool,
                "participant_result",
                request_id=1,
                error={
                    "code": "ui_request_timeout",
                    "message": "no answer",
                    "retryable": True,
                    "class": "unavailable",
                },
            )
            with self.assertRaises(UiError) as raised:
                asked.result()
            self.assertEqual(raised.exception.code, "ui_request_timeout")

    def test_a_withdrawn_participant_request_tells_the_host_and_hears_nothing_more(
        self,
    ):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            asked = page.session.request_participant(
                "console", {"question": "withdraw"}, timeout_ms=10000
            )
            page.next()
            self.assertTrue(asked.cancel())
            self.assertFalse(asked.cancel())
            self.assertEqual(page.next(), ("participant_cancel", {"request_id": 1}))
            deliver(
                page.session,
                pool,
                "participant_result",
                request_id=1,
                payload={"late": True},
            )
            with self.assertRaises(UiError) as raised:
                asked.result()
            self.assertEqual(raised.exception.code, "ui_request_cancelled")
            self.assertTrue(page.sent.empty())

    def test_participant_requests_past_the_window_wait_their_turn(self):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            asked = [
                page.session.request_participant("console", i, timeout_ms=10)
                for i in range(34)
            ]
            opened = [page.next() for _ in range(32)]
            self.assertEqual(
                [fields["request_id"] for _, fields in opened], list(range(1, 33))
            )
            self.assertTrue(page.sent.empty())
            # A queued request withdrawn before its turn is never sent.
            self.assertTrue(asked[32].cancel())
            deliver(
                page.session, pool, "participant_result", request_id=1, payload=None
            )
            event, fields = page.next()
            self.assertEqual(
                (event, fields["request_id"], fields["payload"]),
                ("participant_request", 33, 33),
            )
            self.assertIsNone(asked[0].result())


class BytesTests(unittest.TestCase):
    def test_an_offer_is_answered_with_its_reference(self):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            offering = pool.submit(
                page.session.offer_bytes,
                BytesSource.memory(b"hello bytes"),
                "text/plain",
                revoke_on_release=True,
            )
            self.assertEqual(
                page.next(),
                (
                    "bytes_offer",
                    {
                        "offer_id": 1,
                        "media_type": "text/plain",
                        "revoke_on_release": True,
                        "source": {"memory": {"data_base64": "aGVsbG8gYnl0ZXM="}},
                    },
                ),
            )
            reference = {"ref_id": "b1", "media_type": "text/plain", "size_bytes": 11}
            deliver(
                page.session, pool, "bytes_offered", offer_id=1, reference=reference
            )
            offer = offering.result(timeout=5)
            self.assertEqual(offer.offer_id, 1)
            self.assertEqual(offer.reference, BytesRef("b1", "text/plain", 11))
            self.assertEqual(offer.reference.to_json(), reference)
            with offer:
                pass
            offer.withdraw()
            self.assertEqual(page.next(), ("bytes_withdraw", {"offer_id": 1}))
            self.assertTrue(page.sent.empty())

    def test_a_refused_offer_raises_its_error(self):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            offering = pool.submit(
                page.session.offer_bytes, BytesSource.growing(), "text/plain"
            )
            page.next()
            deliver(
                page.session,
                pool,
                "bytes_offered",
                offer_id=1,
                error={
                    "code": "runtime_blob",
                    "message": "no bytes policy",
                    "retryable": False,
                    "class": "unsupported",
                },
            )
            with self.assertRaises(UiError) as raised:
                offering.result(timeout=5)
            self.assertEqual(raised.exception.error_class, "unsupported")

    def test_a_read_is_answered_with_decoded_bytes(self):
        page = Recorder()
        with ThreadPoolExecutor(max_workers=2) as pool:
            reading = pool.submit(
                page.session.read_all_bytes, "console", "b7", max_len=4
            )
            for read_id, offset, data, end in (
                (1, 0, "ZnJvbQ==", False),
                (2, 4, "IHZpZXdlcg==", True),
            ):
                self.assertEqual(
                    page.next(),
                    (
                        "bytes_read",
                        {
                            "read_id": read_id,
                            "participant_id": "console",
                            "ref_id": "b7",
                            "offset": offset,
                            "max_len": 4,
                        },
                    ),
                )
                deliver(
                    page.session,
                    pool,
                    "bytes_chunk",
                    read_id=read_id,
                    data_base64=data,
                    end=end,
                )
            self.assertEqual(reading.result(timeout=5), b"from viewer")

    def test_a_timed_out_read_is_withdrawn(self):
        page = Recorder()
        with self.assertRaises(TimeoutError):
            page.session.read_bytes("console", "b7", 0, 16, timeout=0)
        self.assertEqual(page.next()[0], "bytes_read")
        self.assertEqual(page.next(), ("bytes_read_cancel", {"read_id": 1}))

    def test_a_revoked_offer_reaches_its_handler(self):
        page = Recorder()
        revoked = threading.Event()
        page.session.on(
            "bytes_revoked",
            lambda event: revoked.set() if event["offer_id"] == 3 else None,
        )
        with ThreadPoolExecutor(max_workers=2) as pool:
            deliver(page.session, pool, "bytes_revoked", offer_id=3)
            self.assertTrue(revoked.wait(5))


if __name__ == "__main__":
    unittest.main()
