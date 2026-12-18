package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"sort"
	"sync"
	"time"

	afui "github.com/agentfirstkit/agent-first-ui/go"
)

type object = map[string]any

func page() error {
	s := afui.NewPageSession()
	echoed := make(chan struct{})
	var echoOnce sync.Once
	publish := func(values any) error {
		return s.PublishValue("state", object{
			"items": []object{{"id": "item-1", "count": 8}}, "selection": values,
			"credential_received": os.Getenv("EXPLICIT_CREDENTIAL_SECRET") == "fixture-explicit-credential",
			"ambient_present":     os.Getenv("AFUI_PARENT_CANARY_SECRET") != "", "process_id": os.Getpid(),
		}, afui.All())
	}
	_ = s.On("focus", func(event afui.Event) { _ = publish(event.Fields["values"]) })
	// What the Provider has heard from participants, reported by the `heard` operation.
	var heardMu sync.Mutex
	heard := object{"participants": []string{}, "participant_values": []string{}, "message": nil}
	_ = s.On("participants", func(event afui.Event) {
		heardMu.Lock()
		heard["participants"] = event.Participants
		heardMu.Unlock()
	})
	_ = s.On("participant_values", func(event afui.Event) {
		var values map[string]json.RawMessage
		_ = json.Unmarshal(event.Fields["values"], &values)
		keys := []string{}
		for key := range values {
			keys = append(keys, key)
		}
		sort.Strings(keys)
		heardMu.Lock()
		heard["participant_values"] = keys
		heardMu.Unlock()
	})
	_ = s.On("message", func(event afui.Event) {
		heardMu.Lock()
		heard["message"] = event.Payload
		heardMu.Unlock()
	})
	for _, kind := range []string{"participant_restarted", "participant_fell_behind"} {
		_ = s.On(kind, func(event afui.Event) {
			_ = s.StartParticipant(event.ParticipantID, object{"started": event.ParticipantID})
		})
	}
	// The keys the participants watched last; a watched value is published when its key enters.
	var watchedMu sync.Mutex
	watched := map[string]bool{}
	_ = s.On("watched", func(event afui.Event) {
		var keys []string
		_ = json.Unmarshal(event.Fields["keys"], &keys)
		watchedMu.Lock()
		defer watchedMu.Unlock()
		now := map[string]bool{}
		for _, key := range keys {
			now[key] = true
		}
		if now["ticket"] && !watched["ticket"] {
			_ = s.PublishValue("ticket", object{"watched": "ticket"}, afui.Watching("ticket"))
		}
		watched = now
	})
	_ = s.On("bytes_revoked", func(afui.Event) { _ = s.PublishValue("revoked", true, afui.All()) })
	s.OnRequest(func(ctx context.Context, req *afui.RequestContext) (any, error) {
		var action struct {
			Operation string
			Payload   json.RawMessage
			RefID     string `json:"ref_id"`
		}
		if err := json.Unmarshal(req.Payload, &action); err != nil {
			return nil, err
		}
		switch action.Operation {
		case "defer":
			if err := req.Progress(object{"waiting": true}); err != nil {
				return nil, err
			}
			select {
			case <-ctx.Done():
				return nil, ctx.Err()
			case <-echoed:
			}
		case "echo":
			err := req.Result(action.Payload)
			echoOnce.Do(func() { close(echoed) })
			return nil, err
		case "refuse":
			return nil, &afui.UIError{
				Code: "fixture_refused", Message: "The fixture declined the request", Hint: "Try again",
				Retryable: true, Class: afui.ClassConflict, Details: object{"holder": "console"}, RetryAfterMs: 1500,
			}
		case "wait_cancel":
			if err := req.Progress(object{"waiting": true}); err != nil {
				return nil, err
			}
			<-ctx.Done()
			_ = req.Progress(object{"late": true})
			_ = req.Result(object{"late": true})
			return nil, s.SendMessage(object{"cancelled": req.RequestID}, afui.All())
		case "shelf":
			if err := s.PublishValue("shelf", object{"shared": true}, afui.All()); err != nil {
				return nil, err
			}
			if err := s.PublishValue("shelf", object{"watched": true}, afui.Watching("shelf")); err != nil {
				return nil, err
			}
			return object{"published": true}, nil
		case "heard":
			heardMu.Lock()
			defer heardMu.Unlock()
			return object{"participants": heard["participants"], "participant_values": heard["participant_values"], "message": heard["message"]}, nil
		case "link":
			var failure *afui.UIError
			if err := s.OpenExternal(ctx, "https://example.com/"); errors.As(err, &failure) {
				return object{"code": failure.Code, "class": failure.Class}, nil
			} else if err != nil {
				return nil, err
			}
			return object{"code": nil}, nil
		case "withdraw":
			held, cancel := context.WithTimeout(ctx, 3*time.Second)
			defer cancel()
			_, err := s.RequestFocus(held, object{"inspector:item": "item-0"}, "")
			return object{"withdrawn": errors.Is(err, context.DeadlineExceeded)}, nil
		case "notify":
			if err := s.SendMessage(object{"to": "ticket"}, afui.Watching("ticket")); err != nil {
				return nil, err
			}
			return object{"notified": true}, nil
		case "ask":
			progress := []json.RawMessage{}
			answer, err := s.RequestParticipant(ctx, req.ParticipantID, object{"question": "answer"}, 10*time.Second,
				func(payload json.RawMessage) { progress = append(progress, payload) })
			if err != nil {
				return nil, err
			}
			var reply map[string]any
			if err := json.Unmarshal(answer, &reply); err != nil {
				return nil, err
			}
			reply["progress"] = progress
			return reply, nil
		case "ask_withdraw":
			// The viewer never answers; ending the context withdraws the request.
			held, cancel := context.WithTimeout(ctx, time.Second)
			defer cancel()
			_, err := s.RequestParticipant(held, req.ParticipantID, object{"question": "withdraw"}, 10*time.Second, nil)
			return object{"withdrawn": errors.Is(err, context.DeadlineExceeded)}, nil
		case "offer":
			offer, err := s.OfferBytes(ctx, afui.MemoryBytes([]byte("hello bytes")), "text/plain", true)
			if err != nil {
				return nil, err
			}
			return object{"reference": offer.Reference}, nil
		case "read":
			data, err := s.ReadAllBytes(ctx, req.ParticipantID, action.RefID)
			if err != nil {
				return nil, err
			}
			if err := s.ReleaseBytes(req.ParticipantID, action.RefID); err != nil {
				return nil, err
			}
			return object{"text": string(data)}, nil
		case "navigate":
			if err := req.Result(object{"requested": true}); err != nil {
				return nil, err
			}
			replies := make(chan error, 40)
			for index := 1; index <= cap(replies); index++ {
				go func(index int) {
					accepted, err := s.RequestFocus(ctx, object{"inspector:item": fmt.Sprintf("item-%d", index)}, "")
					if !accepted && err == nil {
						err = fmt.Errorf("focus call %d was refused", index)
					}
					replies <- err
				}(index)
			}
			for index := 0; index < cap(replies); index++ {
				if err := <-replies; err != nil {
					_ = s.Fail("fixture_focus_failed", "A fixture focus call failed", false)
					return nil, err
				}
			}
			s.Close()
		}
		return action.Payload, nil
	})
	return s.Run(func() error { return publish(object{}) })
}

func view() error {
	s := afui.NewViewSession()
	note := func(text string) {
		_ = s.SendView([]any{object{"update_data_model": object{"path": "/note", "value": text}}}, "")
	}
	_ = s.On("edit", func(e afui.Event) {
		note(fmt.Sprintf("edited %s to %s", text(e.Fields["path"]), text(e.Fields["value"])))
	})
	_ = s.On("view_rejected", func(_ afui.Event) { note("rejected") })
	_ = s.On("focus", func(e afui.Event) {
		var values map[string]string
		if json.Unmarshal(e.Fields["values"], &values) == nil && values["demo:item"] != "" {
			_ = s.SetWaiting(false)
			note("host focused " + values["demo:item"])
		}
	})
	_ = s.On("fault", func(e afui.Event) {
		severity := "not fatal"
		if string(e.Fields["fatal"]) == "true" {
			severity = "fatal"
		}
		note(fmt.Sprintf("fault %s %s at '%s' of %s", text(e.Fields["code"]), severity, text(e.Fields["path"]), e.Panel))
	})
	s.OnAction(func(ctx context.Context, req *afui.RequestContext) (any, error) {
		var action struct{ Context map[string]string }
		if err := json.Unmarshal(req.Payload, &action); err != nil {
			return nil, err
		}
		var model object
		if err := json.Unmarshal(req.DataModel, &model); err != nil {
			return nil, err
		}
		note("heard " + action.Context["field"])
		if err := s.SetWaiting(true); err != nil {
			return nil, err
		}
		if err := req.Result(object{"code": "heard", "detail": object{"field": model["field"]}}); err != nil {
			return nil, err
		}
		if err := s.SendView([]any{object{"update_data_model": object{"path": "/x", "value": 1}}}, "missing"); err != nil {
			return nil, err
		}
		focus, cancel := context.WithTimeout(ctx, 10*time.Second)
		defer cancel()
		accepted, err := s.RequestFocus(focus, object{"demo:item": "item-1"}, "inventory")
		if err != nil {
			return nil, err
		}
		if accepted {
			note("focus True")
		}
		return nil, nil
	})
	return s.Run(func() error {
		return s.SendView([]any{
			object{"update_data_model": object{"value": object{"note": "ready", "field": ""}}},
			object{"update_components": object{"components": []object{
				{"id": "root", "component": "Section", "title": "Edit", "children": []string{"field"}},
				{"id": "field", "component": "TextInput", "label": "Field", "value": object{"@path": "/field"}},
			}}},
			object{"update_view": object{"content": []string{"root"}}},
		}, "inventory")
	})
}

func text(raw json.RawMessage) string {
	var value string
	_ = json.Unmarshal(raw, &value)
	return value
}
