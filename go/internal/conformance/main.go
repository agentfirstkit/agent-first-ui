// Command conformance runs SDK fixtures under the AFUI script host.
package main

import (
	"errors"
	"log"
	"os"
	"strings"

	afui "github.com/agentfirstkit/agent-first-ui/go"
)

func probe() error {
	session := afui.NewPageSession()
	err := session.On("focus", func(event afui.Event) {
		if string(event.Fields["future_field"]) != `{"probe": true}` {
			_ = session.Fail("fixture_missing_field", "The host probe was absent", false)
			return
		}
		if !errors.Is(session.PublishValue("oversized", strings.Repeat("界", 400000), afui.All()), afui.ErrFrameTooLarge) {
			_ = session.Fail("fixture_frame_limit", "The oversized frame was accepted", false)
			return
		}
		log.Print("oversized frame rejected locally")
		session.Logger().Print("structured logger")
		_ = session.Log("info", "safe fields", map[string]any{"credential_secret": "fixture-logging-canary"})
		_ = session.Finish(map[string]any{"probe": "ok"})
	})
	if err != nil {
		return err
	}
	return session.Run(nil)
}

func fail() error {
	session := afui.NewPageSession()
	_ = session.On("focus", func(_ afui.Event) {
		_ = session.Fail("fixture_failed", "Fixture requested failure", false)
	})
	return session.Run(nil)
}

func main() {
	if len(os.Args) != 2 {
		os.Exit(2)
	}
	run := map[string]func() error{"page": page, "view": view, "probe": probe, "fail": fail}[os.Args[1]]
	if run == nil || run() != nil {
		os.Exit(1)
	}
}
