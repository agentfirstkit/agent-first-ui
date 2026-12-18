"""Reference Provider for exercising the conformance relay."""

import json
import sys

from relay import LIMIT, frame


def send(event, **fields):
    encoded = frame(event, **fields)
    if len(encoded) - 1 > LIMIT:
        raise ValueError("frame too large")
    sys.stdout.buffer.write(encoded)
    sys.stdout.buffer.flush()


for line in sys.stdin.buffer:
    event = json.loads(line)["progress"]
    if event["event"] != "focus":
        continue
    assert event["future_field"] == {"probe": True}
    try:
        send("value", key="oversized", payload="界" * LIMIT)
    except ValueError:
        print(
            json.dumps(
                {
                    "kind": "log",
                    "log": {
                        "level": "info",
                        "message": "oversized frame rejected locally",
                    },
                    "trace": {},
                }
            ),
            flush=True,
        )
    else:
        raise AssertionError("oversized frame accepted")
    print(json.dumps({"kind": "result", "result": {"probe": "ok"}, "trace": {}}))
    break
