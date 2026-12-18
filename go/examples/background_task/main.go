// Command background_task shows a task and waits for acknowledgment.
package main

import (
	"context"
	"encoding/json"
	"os"
	"sync"
	"time"

	afui "github.com/agentfirstkit/agent-first-ui/go"
)

type object = map[string]any

func run() error {
	session := afui.NewViewSession()
	var mu sync.Mutex
	phase := "ready"
	status := func(text string) error {
		return session.SendView([]any{
			object{"update_data_model": object{"path": "/status", "value": text}},
		}, "")
	}
	session.OnAction(func(ctx context.Context, request *afui.RequestContext) (any, error) {
		var action struct{ Name string }
		if err := json.Unmarshal(request.Payload, &action); err != nil {
			return nil, err
		}
		mu.Lock()
		if action.Name == "confirm" && phase == "waiting" {
			defer mu.Unlock()
			phase = "ready"
			if err := session.SetWaiting(false); err != nil {
				return nil, err
			}
			return object{"code": "confirmed"}, status("Confirmed")
		}
		if action.Name != "submit" || phase != "ready" {
			mu.Unlock()
			return nil, &afui.UIError{Code: "task_state_invalid", Message: "This action is unavailable in the current state"}
		}
		phase = "running"
		mu.Unlock()

		ticker := time.NewTicker(150 * time.Millisecond)
		defer ticker.Stop()
		complete := false
		defer func() {
			if !complete {
				mu.Lock()
				phase = "ready"
				mu.Unlock()
			}
		}()
		for completed := 1; completed <= 3; completed++ {
			select {
			case <-ctx.Done():
				return nil, ctx.Err()
			case <-ticker.C:
				if err := request.Progress(object{"code": "working", "detail": object{"completed": completed, "total": 3}}); err != nil {
					return nil, err
				}
			}
		}
		mu.Lock()
		defer mu.Unlock()
		if err := status("Task completed. Confirm to continue."); err != nil {
			return nil, err
		}
		if err := session.SetWaiting(true); err != nil {
			return nil, err
		}
		phase, complete = "waiting", true
		return object{"code": "completed"}, nil
	})
	return session.Run(func() error {
		return session.SendView([]any{
			object{"update_data_model": object{"value": object{"status": "Ready"}}},
			object{"update_components": object{"components": []object{
				{"id": "task", "component": "Section", "title": "Background task", "children": []string{"status", "submit", "confirm"}},
				{"id": "status", "component": "Text", "text": object{"@path": "/status"}},
				{"id": "submit", "component": "Button", "label": "Run task", "action": object{"event": object{"name": "submit"}}},
				{"id": "confirm", "component": "Button", "label": "Confirm", "action": object{"event": object{"name": "confirm"}}},
			}}},
			object{"update_view": object{"content": []string{"task"}}},
		}, "")
	})
}

func main() {
	if run() != nil {
		os.Exit(1)
	}
}
