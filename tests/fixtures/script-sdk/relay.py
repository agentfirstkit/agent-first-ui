"""Relay the real host pipes and add forward-compatibility probes."""

import json
import os
import subprocess
import sys
import threading

LIMIT = 1048576


def frame(event, **fields):
    return (
        json.dumps(
            {
                "kind": "progress",
                "progress": {"event": event, **fields},
                "trace": {},
            }
        ).encode()
        + b"\n"
    )


def relay(command):
    with subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as child:

        def feed():
            try:
                # Use an independent input stream so interpreter shutdown never
                # contends with a read holding sys.stdin's buffered lock.
                with os.fdopen(os.dup(0), "rb") as source:
                    first = source.readline()
                    if not first:
                        return
                    child.stdin.write(frame("future_event", probe=True))
                    initial = json.loads(first)
                    initial["progress"]["future_field"] = {"probe": True}
                    child.stdin.write(json.dumps(initial).encode() + b"\n")
                    child.stdin.flush()
                    for line in source:
                        child.stdin.write(line)
                        child.stdin.flush()
            except BrokenPipeError:
                pass
            finally:
                child.stdin.close()

        threading.Thread(target=feed, daemon=True).start()
        for line in child.stdout:
            if len(line.rstrip(b"\r\n")) > LIMIT:
                child.kill()
                raise ValueError("provider emitted an oversized frame")
            event = json.loads(line)
            if not isinstance(event.get(event["kind"]), dict):
                child.kill()
                raise ValueError("provider emitted an invalid payload")  # noqa: TRY004 - callers handle ValueError
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
        return child.wait()


if __name__ == "__main__":
    sys.exit(relay(sys.argv[1:]))
