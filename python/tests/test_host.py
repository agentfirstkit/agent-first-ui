import queue
import unittest
from concurrent.futures import ThreadPoolExecutor

from agent_first_ui import PageSession, UiError


def answer(session, request_id, pool=None, **fields):
    session._dispatch(
        {"progress": {"event": "host_result", "request_id": request_id, **fields}}, pool
    )


class HostRequestTests(unittest.TestCase):
    def test_more_than_one_window_completes_in_order(self):
        session = PageSession()
        sent = queue.Queue()
        session._send = lambda event, **fields: sent.put((event, fields))
        with ThreadPoolExecutor(max_workers=40) as pool:
            calls = [
                pool.submit(session.request_focus, {"demo:item": i}) for i in range(40)
            ]
            try:
                first = [sent.get(timeout=5) for _ in range(32)]
                with self.assertRaises(queue.Empty):
                    sent.get(timeout=0.05)
                for i in range(1, 41):
                    event, fields = first[i - 1] if i <= 32 else sent.get(timeout=5)
                    self.assertEqual(event, "host_request")
                    self.assertEqual(fields["request_id"], i)
                    self.assertEqual(list(fields["method"]), ["focus"])
                    answer(session, i, pool, result={"focus": {"accepted": True}})
                self.assertTrue(all(call.result(timeout=5) for call in calls))
            finally:
                session.close()

    def test_a_timed_out_request_is_withdrawn_and_frees_its_turn(self):
        session = PageSession()
        sent = []
        session._send = lambda event, **fields: sent.append((event, fields))
        with self.assertRaises(TimeoutError):
            session.request_focus({"demo:item": 1}, panel="inventory", timeout=0)
        self.assertEqual(
            sent,
            [
                (
                    "host_request",
                    {
                        "request_id": 1,
                        "method": {
                            "focus": {"values": {"demo:item": 1}, "panel": "inventory"}
                        },
                    },
                ),
                ("host_cancel", {"request_id": 1}),
            ],
        )
        self.assertEqual(session._host_calls.open, {})

    def test_every_method_goes_through_the_one_request(self):
        session = PageSession()
        sent = queue.Queue()
        session._send = lambda event, **fields: sent.put((event, fields))
        with ThreadPoolExecutor(max_workers=2) as pool:
            try:
                opened = pool.submit(session.open_external, "https://example.com/")
                event, fields = sent.get(timeout=5)
                self.assertEqual(
                    (event, fields["method"]),
                    (
                        "host_request",
                        {"open_external": {"url": "https://example.com/"}},
                    ),
                )
                answer(
                    session, fields["request_id"], pool, result={"open_external": {}}
                )
                self.assertIsNone(opened.result(timeout=5))

                refused = pool.submit(
                    session.request_host,
                    "open_external",
                    {"url": "https://example.com/"},
                )
                _, fields = sent.get(timeout=5)
                answer(
                    session,
                    fields["request_id"],
                    pool,
                    error={
                        "code": "ui_request_unsupported",
                        "message": "no host answers it",
                        "retryable": False,
                        "class": "unsupported",
                    },
                )
                with self.assertRaises(UiError) as raised:
                    refused.result(timeout=5)
                self.assertEqual(raised.exception.code, "ui_request_unsupported")
                self.assertEqual(raised.exception.error_class, "unsupported")
                self.assertTrue(sent.empty(), "an answered request is not withdrawn")
            finally:
                session.close()


if __name__ == "__main__":
    unittest.main()
