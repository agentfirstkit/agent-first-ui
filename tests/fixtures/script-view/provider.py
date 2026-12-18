"""View script fixture: one text, one field and one button, over AFDATA JSONL."""

import json
import sys


def emit(event, **body):
    print(
        json.dumps(
            {"kind": "progress", "progress": {"event": event, **body}, "trace": {}}
        ),
        flush=True,
    )


def view(*messages, panel=None):
    body = {} if panel is None else {"panel": panel}
    emit("view", messages=list(messages), **body)


view(
    {"update_data_model": {"value": {"note": "ready", "field": ""}}},
    {
        "update_components": {
            "components": [
                {
                    "id": "root",
                    "component": "Section",
                    "title": "Review",
                    "children": ["note", "field", "go"],
                },
                {"id": "note", "component": "Text", "text": {"@path": "/note"}},
                {
                    "id": "field",
                    "component": "TextInput",
                    "label": "Field",
                    "value": {"@path": "/field"},
                },
                {
                    "id": "go",
                    "component": "Button",
                    "label": "Go",
                    "action": {
                        "event": {
                            "name": "go",
                            "context": {"field": {"@path": "/field"}},
                        }
                    },
                },
            ]
        }
    },
    panel="inventory",
)

for line in sys.stdin:
    message = json.loads(line)["progress"]
    event = message["event"]
    if event == "participant_refused":
        assert message["participant_id"] == "undeclared-panel"
        error = message["error"]
        assert error["code"] == "ui_panel_undeclared"
        assert error["class"] == "not_found"
        assert not error["retryable"]
        assert error["details"]["panel"] == "undeclared"
    elif event == "edit":
        view(
            {
                "update_data_model": {
                    "path": "/note",
                    "value": f"edited {message['path']} to {message['value']}",
                }
            }
        )
    elif event == "action" and message["payload"]["name"] == "go":
        typed = message["payload"]["context"]["field"]
        view({"update_data_model": {"path": "/note", "value": f"heard {typed}"}})
        emit("session_waiting", waits_for_decision=True)
        emit(
            "request_result",
            request_id=message["request_id"],
            payload={
                "code": "heard",
                "detail": {"field": message["data_model"]["field"]},
            },
        )
        # Ask the host to focus an item from the panel that may request it.
        emit(
            "host_request",
            request_id=1,
            method={"focus": {"panel": "inventory", "values": {"demo:item": "item-1"}}},
        )
        # A batch for a panel nobody declared is refused, not fatal.
        view({"update_data_model": {"path": "/x", "value": 1}}, panel="missing")
    elif event == "fault":
        severity = "fatal" if message["fatal"] else "not fatal"
        view(
            {
                "update_data_model": {
                    "path": "/note",
                    "value": f"fault {message['code']} {severity} at {message['path']!r} of {message['panel']}",
                }
            }
        )
    elif event == "host_result":
        accepted = message.get("result", {}).get("focus", {}).get("accepted")
        view({"update_data_model": {"path": "/note", "value": f"focus {accepted}"}})
    elif event == "focus" and message["values"].get("demo:item"):
        emit("session_waiting", waits_for_decision=False)
        view(
            {
                "update_data_model": {
                    "path": "/note",
                    "value": "host focused " + message["values"]["demo:item"],
                }
            }
        )
    elif event == "view_rejected":
        view({"update_data_model": {"path": "/note", "value": "rejected"}})
