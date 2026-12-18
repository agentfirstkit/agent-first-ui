"""A View Provider that runs a task and waits for someone to acknowledge it."""

from threading import Lock

from agent_first_ui import UiError, ViewSession


def main():
    session = ViewSession()
    lock = Lock()
    phase = "ready"

    def status(message):
        session.send_view(
            [{"update_data_model": {"path": "/status", "value": message}}]
        )

    def start(_):
        session.send_view(
            [
                {"update_data_model": {"value": {"status": "Ready"}}},
                {
                    "update_components": {
                        "components": [
                            {
                                "id": "task",
                                "component": "Section",
                                "title": "Background task",
                                "children": ["status", "submit", "confirm"],
                            },
                            {
                                "id": "status",
                                "component": "Text",
                                "text": {"@path": "/status"},
                            },
                            {
                                "id": "submit",
                                "component": "Button",
                                "label": "Run task",
                                "action": {"event": {"name": "submit"}},
                            },
                            {
                                "id": "confirm",
                                "component": "Button",
                                "label": "Confirm",
                                "action": {"event": {"name": "confirm"}},
                            },
                        ]
                    }
                },
                {"update_view": {"content": ["task"]}},
            ]
        )

    @session.on_action
    def action(request):
        nonlocal phase
        name = request.payload["name"]
        with lock:
            if name == "confirm" and phase == "waiting":
                phase = "ready"
                session.set_waiting(False)
                status("Confirmed")
                return {"code": "confirmed"}
            if name != "submit" or phase != "ready":
                request.error(
                    UiError(
                        "task_state_invalid",
                        "This action is unavailable in the current state",
                    )
                )
                return
            phase = "running"
        for completed in range(1, 4):
            if request.cancelled_event.wait(0.15):
                with lock:
                    phase = "ready"
                    status("Cancelled")
                return
            request.progress(
                {"code": "working", "detail": {"completed": completed, "total": 3}}
            )
        with lock:
            phase = "waiting"
            status("Task completed. Confirm to continue.")
            session.set_waiting(True)
            return {"code": "completed"}

    session.run(start)


if __name__ == "__main__":
    main()
