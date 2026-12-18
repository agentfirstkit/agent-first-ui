import { setTimeout } from "node:timers/promises";
import { createViewSession, UiError } from "../src/index.js";

const session = createViewSession();
let phase: "ready" | "running" | "waiting" = "ready";

function status(message: string): void {
  session.sendView([{update_data_model: {path: "/status", value: message}}]);
}

session.onAction(async (request) => {
  const payload = request.payload;
  const action = payload && typeof payload === "object" && !Array.isArray(payload)
    ? payload.name : undefined;
  if (action === "confirm" && phase === "waiting") {
    phase = "ready";
    session.setWaiting(false);
    status("Confirmed");
    return {code: "confirmed"};
  }
  if (action !== "submit" || phase !== "ready") {
    throw new UiError("task_state_invalid", "This action is unavailable in the current state");
  }

  phase = "running";
  try {
    for (let completed = 1; completed <= 3; completed++) {
      await setTimeout(150, undefined, {signal: request.signal});
      request.progress({code: "working", detail: {completed, total: 3}});
    }
    status("Task completed. Confirm to continue.");
    session.setWaiting(true);
    phase = "waiting";
    return {code: "completed"};
  } finally {
    if (phase === "running") phase = "ready";
  }
});

await session.run(() => session.sendView([
  {update_data_model: {value: {status: "Ready"}}},
  {update_components: {components: [
    {id: "task", component: "Section", title: "Background task", children: ["status", "submit", "confirm"]},
    {id: "status", component: "Text", text: {"@path": "/status"}},
    {id: "submit", component: "Button", label: "Run task", action: {event: {name: "submit"}}},
    {id: "confirm", component: "Button", label: "Confirm", action: {event: {name: "confirm"}}},
  ]}},
  {update_view: {content: ["task"]}},
]));
