"""Python SDK Provider for the shared host scenarios."""

import logging
import os
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / "python"))
local_data = root.parent / "agent-first-data" / "python"
if (local_data / "agent_first_data").is_dir():
    sys.path.insert(0, str(local_data))

from agent_first_ui import Audience, BytesSource, PageSession, UiError, ViewSession


def page():
    session = PageSession()
    echoed = threading.Event()

    def publish(values):
        session.publish_value(
            "state",
            {
                "items": [{"id": "item-1", "count": 8}],
                "selection": values,
                "credential_received": os.environ.get("EXPLICIT_CREDENTIAL_SECRET")
                == "fixture-explicit-credential",
                "ambient_present": "AFUI_PARENT_CANARY_SECRET" in os.environ,
                "process_id": os.getpid(),
            },
        )

    @session.on("focus")
    def focused(event):
        publish(event["values"])

    # What the Provider has heard from participants, reported by the `heard` operation.
    heard = {"participants": [], "participant_values": [], "message": None}

    @session.on("participants")
    def listed(event):
        heard["participants"] = event["participants"]

    @session.on("participant_values")
    def valued(event):
        heard["participant_values"] = sorted(event["values"])

    @session.on("message")
    def told(event):
        heard["message"] = event["payload"]

    @session.on("participant_fell_behind")
    @session.on("participant_restarted")
    def restarted(event):
        session.start_participant(
            event["participant_id"], {"started": event["participant_id"]}
        )

    watched = set()

    @session.on("watched")
    def watching(event):
        nonlocal watched
        keys = set(event["keys"])
        if "ticket" in keys - watched:
            session.publish_value(
                "ticket", {"watched": "ticket"}, audience=Audience.watching("ticket")
            )
        watched = keys

    @session.on("bytes_revoked")
    def revoked(_event):
        session.publish_value("revoked", True)

    @session.on_request
    def request(context):
        action = context.payload
        operation = action["operation"]
        if operation == "defer":
            context.progress({"waiting": True})
            assert echoed.wait(10)
        elif operation == "echo":
            context.result(action.get("payload"))
            echoed.set()
        elif operation == "refuse":
            context.error(
                UiError(
                    "fixture_refused",
                    "The fixture declined the request",
                    hint="Try again",
                    retryable=True,
                    error_class="conflict",
                    details={"holder": "console"},
                    retry_after_ms=1500,
                )
            )
        elif operation == "wait_cancel":
            context.progress({"waiting": True})
            assert context.cancelled_event.wait(10)
            assert not context.progress({"late": True})
            assert not context.result({"late": True})
            session.send_message({"cancelled": context.request_id})
        elif operation == "shelf":
            session.publish_value("shelf", {"shared": True})
            session.publish_value(
                "shelf", {"watched": True}, audience=Audience.watching("shelf")
            )
            return {"published": True}
        elif operation == "notify":
            session.send_message({"to": "ticket"}, audience=Audience.watching("ticket"))
            return {"notified": True}
        elif operation == "ask":
            progress = []
            asked = session.request_participant(
                context.participant_id,
                {"question": "answer"},
                timeout_ms=10000,
                on_progress=progress.append,
            )
            return {**asked.result(), "progress": progress}
        elif operation == "ask_withdraw":
            asked = session.request_participant(
                context.participant_id, {"question": "withdraw"}, timeout_ms=10000
            )
            assert asked.cancel()
            try:
                asked.result()
            except UiError as error:
                return {"withdrawn": error.code == "ui_request_cancelled"}
            return {"withdrawn": False}
        elif operation == "offer":
            offer = session.offer_bytes(
                BytesSource.memory(b"hello bytes"), "text/plain", revoke_on_release=True
            )
            return {"reference": offer.reference.to_json()}
        elif operation == "read":
            data = session.read_all_bytes(context.participant_id, action["ref_id"])
            session.release_bytes(context.participant_id, action["ref_id"])
            return {"text": data.decode("utf-8")}
        elif operation == "heard":
            return dict(heard)
        elif operation == "link":
            try:
                session.open_external("https://example.com/")
            except UiError as error:
                return {"code": error.code, "class": error.error_class}
            return {"code": None}
        elif operation == "withdraw":
            try:
                session.request_focus({"inspector:item": "item-0"}, timeout=3)
            except TimeoutError:
                return {"withdrawn": True}
            return {"withdrawn": False}
        elif operation == "navigate":
            context.result({"requested": True})
            with ThreadPoolExecutor(max_workers=40) as pool:
                replies = [
                    pool.submit(
                        session.request_focus, {"inspector:item": f"item-{index}"}
                    )
                    for index in range(1, 41)
                ]
                assert all(reply.result() for reply in replies)
            session.close()
        return action.get("payload")

    session.run(lambda _: publish({}))


def view():
    session = ViewSession()

    def note(text):
        session.send_view([{"update_data_model": {"path": "/note", "value": text}}])

    def startup(_):
        session.send_view(
            [
                {"update_data_model": {"value": {"note": "ready", "field": ""}}},
                {
                    "update_components": {
                        "components": [
                            {
                                "id": "root",
                                "component": "Section",
                                "title": "Review",
                                "children": ["field"],
                            },
                            {
                                "id": "field",
                                "component": "TextInput",
                                "label": "Field",
                                "value": {"@path": "/field"},
                            },
                        ]
                    }
                },
                {"update_view": {"content": ["root"]}},
            ],
            panel="inventory",
        )

    @session.on_action
    def action(context):
        typed = context.payload["context"]["field"]
        note(f"heard {typed}")
        session.set_waiting(True)
        context.result(
            {"code": "heard", "detail": {"field": context.data_model["field"]}}
        )
        session.send_view(
            [{"update_data_model": {"path": "/x", "value": 1}}], panel="missing"
        )
        accepted = session.request_focus({"demo:item": "item-1"}, panel="inventory")
        note(f"focus {accepted}")

    @session.on("edit")
    def edit(event):
        note(f"edited {event['path']} to {event['value']}")

    @session.on("view_rejected")
    def rejected(_):
        note("rejected")

    @session.on("focus")
    def focused(event):
        selected = event["values"].get("demo:item")
        if selected:
            session.set_waiting(False)
            note(f"host focused {selected}")

    @session.on("fault")
    def fault(event):
        severity = "fatal" if event["fatal"] else "not fatal"
        note(
            f"fault {event['code']} {severity} at {event['path']!r} of {event['panel']}"
        )

    session.run(startup)


def probe():
    session = PageSession()

    @session.on("focus")
    def focused(event):
        assert event["future_field"] == {"probe": True}
        try:
            session.publish_value("oversized", "界" * 400000)
        except ValueError:
            print("oversized frame rejected locally")
            logging.warning("structured logger")  # noqa: LOG015 - the root logger is what is under test
            session.log(
                "info", "safe fields", credential_secret="fixture-logging-canary"
            )
            session.finish({"probe": "ok"})

    session.run()


def fail():
    session = PageSession()
    session.on(
        "focus", lambda _: session.fail("fixture_failed", "Fixture requested failure")
    )
    session.run()


if __name__ == "__main__":
    {"page": page, "view": view, "probe": probe, "fail": fail}[sys.argv[1]]()
