"""Read the bytes of a file chosen in the live View."""

import base64
import json
import sys


def emit(event, **body):
    print(
        json.dumps(
            {"kind": "progress", "trace": {}, "progress": {"event": event, **body}}
        ),
        flush=True,
    )


emit(
    "view",
    messages=[
        {
            "update_components": {
                "components": [
                    {
                        "id": "file",
                        "component": "FileInput",
                        "label": "Report",
                        "value": {"@path": "/files"},
                    },
                    {"id": "status", "component": "Text", "text": {"@path": "/status"}},
                ]
            }
        },
        {"update_view": {"content": ["file", "status"]}},
    ],
)
for line in sys.stdin:
    message = json.loads(line)["progress"]
    if message["event"] == "edit" and message["path"] == "/files":
        (entry,) = message["value"]
        assert set(entry) == {"name", "ref"}
        assert entry["name"] == "report.txt"
        reference = entry["ref"]
        assert reference["media_type"] == "text/plain"
        assert reference["size_bytes"] == len(b"bytes from the browser")
        emit(
            "bytes_read",
            read_id=1,
            participant_id=message["participant_id"],
            ref_id=reference["ref_id"],
            offset=0,
            max_len=4096,
        )
    elif message["event"] == "bytes_chunk":
        assert message["read_id"] == 1 and message["end"]
        emit(
            "view",
            messages=[
                {
                    "update_data_model": {
                        "path": "/status",
                        "value": base64.b64decode(message["data_base64"]).decode(),
                    }
                }
            ],
        )
