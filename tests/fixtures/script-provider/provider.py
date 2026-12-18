"""A neutral script provider: no third-party modules or ambient credentials."""

import base64
import json
import os
import sys
import threading

# Host requests withdrawn on a timer write from another thread.
writing = threading.Lock()


def send(event, **payload):
    with writing:
        print(
            json.dumps(
                {
                    "kind": "progress",
                    "progress": {"event": event, **payload},
                    "trace": {},
                }
            ),
            flush=True,
        )


state = {
    "items": [{"id": "item-1", "count": 8}],
    "selection": {},
    "credential_received": os.environ.get("EXPLICIT_CREDENTIAL_SECRET")
    == "fixture-explicit-credential",
    "ambient_present": "AFUI_PARENT_CANARY_SECRET" in os.environ,
    "process_id": os.getpid(),
}
send("value", key="state", payload=state)
# Every host request takes the next number, whatever its method.
host_id = 0
focus_sent = 0
focus_total = 40
focus_pending = set()
# Host requests whose answer a page request waits on: host request id -> page request id.
answer_to = {}
withdrawn = set()
# Requests to participants, byte reads and offers whose answer a page request waits
# on, each by the script's own number.
participant_id = 0
asking = {}
read_id = 0
reads = {}
offer_id = 0
offers = {}
watched = set()


def read_next(page_request, viewer, ref_id, held):
    global read_id
    read_id += 1
    reads[read_id] = (page_request, viewer, ref_id, held)
    send(
        "bytes_read",
        read_id=read_id,
        participant_id=viewer,
        ref_id=ref_id,
        offset=len(held),
        max_len=65536,
    )


def request_host(method, body):
    global host_id
    host_id += 1
    send("host_request", request_id=host_id, method={method: body})
    return host_id


def fill_focus_window():
    global focus_sent
    while len(focus_pending) < 32 and focus_sent < focus_total:
        focus_sent += 1
        focus_pending.add(
            request_host("focus", {"values": {"inspector:item": f"item-{focus_sent}"}})
        )


def withdraw(host_request, page_request):
    withdrawn.add(host_request)
    send("host_cancel", request_id=host_request)
    send("request_result", request_id=page_request, payload={"withdrawn": True})


deferred = None
# What the script has heard from participants, reported by the `heard` operation.
heard = {"participants": [], "participant_values": [], "message": None}
for line in sys.stdin:
    frame = json.loads(line)
    message = frame["progress"]
    event = message["event"]
    if event == "focus":
        state["selection"] = message["values"]
        send("value", key="state", payload=state)
    elif event in ("participant_restarted", "participant_fell_behind"):
        send(
            "start_participant",
            participant_id=message["participant_id"],
            payload={"started": message["participant_id"]},
        )
    elif event == "watched":
        keys = set(message["keys"])
        if "ticket" in keys - watched:
            send(
                "value",
                key="ticket",
                audience={"watching": {"key": "ticket"}},
                payload={"watched": "ticket"},
            )
        watched = keys
    elif event == "participant_progress":
        asking[message["request_id"]][1].append(message["payload"])
    elif event == "participant_result":
        page_request, progress = asking.pop(message["request_id"])
        if "error" in message:
            send("request_error", request_id=page_request, error=message["error"])
        else:
            send(
                "request_result",
                request_id=page_request,
                payload={**message["payload"], "progress": progress},
            )
    elif event == "bytes_offered":
        send(
            "request_result",
            request_id=offers.pop(message["offer_id"]),
            payload={"reference": message["reference"]},
        )
    elif event == "bytes_revoked":
        send("value", key="revoked", payload=True)
    elif event == "bytes_chunk":
        page_request, viewer, ref_id, held = reads.pop(message["read_id"])
        held += base64.b64decode(message["data_base64"])
        if message["end"]:
            send("bytes_release", participant_id=viewer, ref_id=ref_id)
            send(
                "request_result",
                request_id=page_request,
                payload={"text": held.decode()},
            )
        else:
            read_next(page_request, viewer, ref_id, held)
    elif event == "participants":
        heard["participants"] = message["participants"]
    elif event == "participant_values":
        heard["participant_values"] = sorted(message["values"])
    elif event == "message":
        heard["message"] = message["payload"]
    elif event == "request":
        request_id = message["request_id"]
        action = message["payload"]
        if action["operation"] == "wait_cancel":
            send("request_progress", request_id=request_id, payload={"waiting": True})
        elif action["operation"] == "defer":
            deferred = (request_id, action.get("payload"))
            send("request_progress", request_id=request_id, payload={"waiting": True})
        elif action["operation"] == "refuse":
            send(
                "request_error",
                request_id=request_id,
                error={
                    "code": "fixture_refused",
                    "message": "The fixture declined the request",
                    "hint": "Try again",
                    "retryable": True,
                    "class": "conflict",
                    "details": {"holder": "console"},
                    "retry_after_ms": 1500,
                },
            )
        elif action["operation"] == "shelf":
            send("value", key="shelf", payload={"shared": True})
            send(
                "value",
                key="shelf",
                audience={"watching": {"key": "shelf"}},
                payload={"watched": True},
            )
            send("request_result", request_id=request_id, payload={"published": True})
        elif action["operation"] == "heard":
            send("request_result", request_id=request_id, payload=heard)
        elif action["operation"] == "link":
            answer_to[
                request_host("open_external", {"url": "https://example.com/"})
            ] = request_id
        elif action["operation"] == "withdraw":
            asked = request_host("focus", {"values": {"inspector:item": "item-0"}})
            # Long enough for the host to see it open, then withdrawn unanswered.
            threading.Timer(3, withdraw, (asked, request_id)).start()
        elif action["operation"] == "notify":
            send(
                "message",
                audience={"watching": {"key": "ticket"}},
                payload={"to": "ticket"},
            )
            send("request_result", request_id=request_id, payload={"notified": True})
        elif action["operation"] == "ask":
            participant_id += 1
            asking[participant_id] = (request_id, [])
            send(
                "participant_request",
                request_id=participant_id,
                participant_id=message["participant_id"],
                payload={"question": "answer"},
                timeout_ms=10000,
            )
        elif action["operation"] == "ask_withdraw":
            participant_id += 1
            send(
                "participant_request",
                request_id=participant_id,
                participant_id=message["participant_id"],
                payload={"question": "withdraw"},
                timeout_ms=10000,
            )
            send("participant_cancel", request_id=participant_id)
            send("request_result", request_id=request_id, payload={"withdrawn": True})
        elif action["operation"] == "offer":
            offer_id += 1
            offers[offer_id] = request_id
            send(
                "bytes_offer",
                offer_id=offer_id,
                media_type="text/plain",
                revoke_on_release=True,
                source={
                    "memory": {"data_base64": base64.b64encode(b"hello bytes").decode()}
                },
            )
        elif action["operation"] == "read":
            read_next(request_id, message["participant_id"], action["ref_id"], b"")
        elif action["operation"] == "navigate":
            fill_focus_window()
            send("request_result", request_id=request_id, payload={"requested": True})
        else:
            send("request_result", request_id=request_id, payload=action.get("payload"))
            if deferred is not None:
                earlier_id, earlier_payload = deferred
                deferred = None
                send("request_result", request_id=earlier_id, payload=earlier_payload)
    elif event == "cancel":
        # A queued late reply must not end the surface or resurrect the request.
        send(
            "request_progress", request_id=message["request_id"], payload={"late": True}
        )
        send("request_result", request_id=message["request_id"], payload={"late": True})
        send("message", payload={"cancelled": message["request_id"]})
    elif event == "host_result":
        answered = message["request_id"]
        if answered in withdrawn:
            raise RuntimeError("a withdrawn host request was answered")
        if answered in answer_to:
            error = message.get("error") or {}
            send(
                "request_result",
                request_id=answer_to.pop(answered),
                payload={"code": error.get("code"), "class": error.get("class")},
            )
            continue
        focus_pending.remove(answered)
        if message.get("result", {}).get("focus", {}).get("accepted") is not True:
            raise RuntimeError("the fixture focus request was declined")
        fill_focus_window()
        if not focus_pending:
            # Exiting, rather than a special provider API, ends this surface.
            break
