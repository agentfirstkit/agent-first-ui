"""A script that writes exactly the lines it is told to, then waits for its input to close.

The first argument is a JSON list. A string is written as a line of its own, so a
test can send what is not JSON; any other item is an AFDATA progress event with
that body, except an object with a `kind`, which is written as it is.
"""

import json
import sys


def write(item):
    if isinstance(item, str):
        line = item
    elif "line_of_bytes" in item:
        # A line of this many bytes, for a test of the line limit.
        line = "x" * item["line_of_bytes"]
    elif "kind" in item:
        line = json.dumps(item)
    else:
        line = json.dumps({"kind": "progress", "progress": item, "trace": {}})
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


events = json.loads(sys.argv[1])
mirror_participants = any(
    isinstance(item, dict) and item.get("mirror_participants") for item in events
)
on_request = iter(
    item["on_request"]
    for item in events
    if isinstance(item, dict) and "on_request" in item
)
for item in events:
    if not isinstance(item, dict) or not any(
        key in item for key in ("on_request", "mirror_participants")
    ):
        write(item)
for line in sys.stdin:
    event = json.loads(line)["progress"]
    if event["event"] == "participants" and mirror_participants:
        write({"event": "value", "key": "roster", "payload": event["participants"]})
    elif event["event"] == "request":
        for item in next(on_request, []):
            write(item)
        write(
            {
                "event": "request_result",
                "request_id": event["request_id"],
                "payload": None,
            }
        )
