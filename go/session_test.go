package afui

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"
)

func TestFrameLimit(t *testing.T) {
	session := NewPageSession()
	output := new(bytes.Buffer)
	session.output = output
	err := session.PublishValue("state", strings.Repeat("界", 400000), All())
	if !errors.Is(err, ErrFrameTooLarge) || output.Len() != 0 {
		t.Fatalf("oversized frame reached writer: %v", err)
	}
}

func TestDecodePreservesUnknownFields(t *testing.T) {
	event, err := decode([]byte(`{"kind":"progress","trace":{},"progress":{"event":"request","request_id":9007199254740991,"extra":"你好"}}`))
	if err != nil || event.RequestID != 9007199254740991 || string(event.Fields["extra"]) != `"你好"` {
		t.Fatalf("unexpected decoded event: %+v, %v", event, err)
	}
}

func TestRequestTerminalAndCancellation(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	request := &RequestContext{session: page.session, ctx: context.Background(), RequestID: 1}
	if err := request.Result("done"); err != nil {
		t.Fatal(err)
	}
	if err := request.Error(&UIError{Code: "late", Message: "late reply"}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	cancelled := &RequestContext{session: page.session, ctx: ctx, RequestID: 2}
	if err := cancelled.Progress("late"); err != nil {
		t.Fatal(err)
	}
	lines := bytes.Split(bytes.TrimSpace(output.Bytes()), []byte("\n"))
	if len(lines) != 1 {
		t.Fatalf("expected one frame, got %d", len(lines))
	}
	event, err := decode(lines[0])
	if err != nil || event.Name != "request_result" || string(event.Payload) != `"done"` {
		t.Fatalf("unexpected result: %+v, %v", event, err)
	}
}

func TestDiagnosticRedaction(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	if err := page.Log("info", "safe fields", map[string]any{"credential_secret": "private-canary"}); err != nil {
		t.Fatal(err)
	}
	var event struct{ Log map[string]any }
	if err := json.Unmarshal(output.Bytes(), &event); err != nil || event.Log["credential_secret"] != "***" {
		t.Fatalf("unexpected log frame: %+v, %v", event, err)
	}
}

func TestRequestErrorCarriesEveryField(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	request := &RequestContext{session: page.session, ctx: context.Background(), RequestID: 1}
	failure := &UIError{
		Code: "demo_item_busy", Message: "The item is being edited", Hint: "Try again",
		Retryable: true, Class: ClassConflict, Details: map[string]any{"holder": "console"}, RetryAfterMs: 1500,
	}
	if err := request.Error(failure); err != nil {
		t.Fatal(err)
	}
	var frame struct {
		Progress struct {
			Event string          `json:"event"`
			Error json.RawMessage `json:"error"`
		} `json:"progress"`
	}
	if err := json.Unmarshal(bytes.TrimSpace(output.Bytes()), &frame); err != nil {
		t.Fatal(err)
	}
	want := `{"code":"demo_item_busy","message":"The item is being edited","hint":"Try again","retryable":true,"class":"conflict","details":{"holder":"console"},"retry_after_ms":1500}`
	if frame.Progress.Event != "request_error" || string(frame.Progress.Error) != want {
		t.Fatalf("unexpected frame: %s", output.String())
	}
	if err := request.Error(&UIError{Code: "x", Message: "y", Class: "busy"}); err == nil {
		t.Fatal("an unknown class is refused")
	}
}

// frames decodes every frame the session wrote.
func frames(t *testing.T, output *bytes.Buffer) []Event {
	t.Helper()
	var events []Event
	for _, line := range bytes.Split(bytes.TrimSpace(output.Bytes()), []byte("\n")) {
		event, err := decode(line)
		if err != nil {
			t.Fatal(err)
		}
		events = append(events, event)
	}
	return events
}

func TestHostRequestWithdrawnWhenItsContextEnds(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Millisecond)
	defer cancel()
	accepted, err := page.RequestFocus(ctx, map[string]any{"demo:item": "a"}, "inventory")
	if accepted || !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected the deadline, got %v, %v", accepted, err)
	}
	sent := frames(t, output)
	if len(sent) != 2 || sent[0].Name != "host_request" || sent[1].Name != "host_cancel" || sent[1].RequestID != 1 {
		t.Fatalf("expected a host request and its withdrawal, got %+v", sent)
	}
	if string(sent[0].Fields["method"]) != `{"focus":{"panel":"inventory","values":{"demo:item":"a"}}}` {
		t.Fatalf("unexpected method: %s", sent[0].Fields["method"])
	}
	if len(page.host.open) != 0 || len(page.host.slots) != 0 {
		t.Fatal("a withdrawn request keeps its turn")
	}
	// An answer that crossed the withdrawal changes nothing.
	page.dispatch(Event{Name: "host_result", RequestID: 1})
}

// answer waits for host request id to be open, then answers it with frame.
func answer(t *testing.T, page *PageSession, id uint64, frame string) {
	t.Helper()
	answerOn(t, page, page.host, id, frame)
}

// answerOn waits for id of kind to be open, then answers it with frame.
func answerOn(t *testing.T, page *PageSession, kind *exchange, id uint64, frame string) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for {
		page.mu.Lock()
		_, open := kind.open[id]
		page.mu.Unlock()
		if open {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("exchange %d never opened", id)
		}
		time.Sleep(time.Millisecond)
	}
	event, err := decode([]byte(frame))
	if err != nil {
		t.Fatal(err)
	}
	page.dispatch(event)
}

func TestEveryHostMethodGoesThroughTheOneRequest(t *testing.T) {
	page := NewPageSession()
	page.output = new(bytes.Buffer)
	opened := make(chan error, 1)
	go func() { opened <- page.OpenExternal(context.Background(), "https://example.com/") }()
	answer(t, page, 1, `{"kind":"progress","trace":{},"progress":{"event":"host_result","request_id":1,"result":{"open_external":{}}}}`)
	if err := <-opened; err != nil {
		t.Fatal(err)
	}
	focused := make(chan bool, 1)
	go func() {
		accepted, _ := page.RequestFocus(context.Background(), map[string]any{"demo:item": "a"}, "")
		focused <- accepted
	}()
	answer(t, page, 2, `{"kind":"progress","trace":{},"progress":{"event":"host_result","request_id":2,"result":{"focus":{"accepted":true}}}}`)
	if !<-focused {
		t.Fatal("the focus answer was lost")
	}
	go func() { opened <- page.OpenExternal(context.Background(), "https://example.com/") }()
	answer(t, page, 3, `{"kind":"progress","trace":{},"progress":{"event":"host_result","request_id":3,"error":{"code":"ui_request_unsupported","message":"no host answers it","retryable":false,"class":"unsupported"}}}`)
	var failure *UIError
	if err := <-opened; !errors.As(err, &failure) || failure.Code != "ui_request_unsupported" || failure.Class != ClassUnsupported {
		t.Fatalf("expected ui_request_unsupported, got %v", err)
	}
}

// progress wraps one host → script event in its frame.
func progress(event string) string {
	return `{"kind":"progress","trace":{},"progress":` + event + `}`
}

func TestAudienceShapeOnTheWire(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	if err := page.PublishValue("ticket", 1, Watching("ticket")); err != nil {
		t.Fatal(err)
	}
	if err := page.SendMessage(2, Watching("ticket")); err != nil {
		t.Fatal(err)
	}
	if err := page.SendMessage(3, ToParticipant("console")); err != nil {
		t.Fatal(err)
	}
	if err := page.SendMessage(4, All()); err != nil {
		t.Fatal(err)
	}
	if page.PublishValue("shelf", 5, Watching("ticket")) == nil || page.SendMessage(6, ToParticipant("")) == nil {
		t.Fatal("a mismatched or empty audience is refused")
	}
	want := []string{`{"watching":{"key":"ticket"}}`, `{"watching":{"key":"ticket"}}`, `{"participant":{"participant_id":"console"}}`, ``}
	sent := frames(t, output)
	if len(sent) != len(want) {
		t.Fatalf("expected %d frames, got %+v", len(want), sent)
	}
	for index, event := range sent {
		if string(event.Fields["audience"]) != want[index] {
			t.Fatalf("frame %d carries audience %s, want %s", index, event.Fields["audience"], want[index])
		}
	}
}

func TestPublishingNullAndClearingUseSeparateEvents(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	if err := page.PublishValue("selection", nil, Watching("selection")); err != nil {
		t.Fatal(err)
	}
	if err := page.ClearValue("selection", Watching("selection")); err != nil {
		t.Fatal(err)
	}
	sent := frames(t, output)
	if len(sent) != 2 || sent[0].Name != "value" || string(sent[0].Fields["payload"]) != "null" ||
		sent[1].Name != "value_clear" || sent[1].Fields["payload"] != nil ||
		string(sent[1].Fields["audience"]) != string(sent[0].Fields["audience"]) {
		t.Fatalf("unexpected events: %+v", sent)
	}
	if page.ClearValue("selection", Watching("other")) == nil {
		t.Fatal("clearing a watched value requires the same key")
	}
}

func TestParticipantRequestReportsProgressThenItsAnswer(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	type reply struct {
		payload json.RawMessage
		err     error
	}
	replies := make(chan reply, 1)
	var heard []string
	go func() {
		payload, err := page.RequestParticipant(context.Background(), "console", map[string]any{"question": "answer"}, 10*time.Second,
			func(progress json.RawMessage) { heard = append(heard, string(progress)) })
		replies <- reply{payload, err}
	}()
	answerOn(t, page, page.participant, 1, progress(`{"event":"participant_progress","request_id":1,"payload":{"thinking":true}}`))
	page.dispatch(mustDecode(t, progress(`{"event":"participant_result","request_id":1,"payload":{"answer":"console"}}`)))
	got := <-replies
	if got.err != nil || string(got.payload) != `{"answer":"console"}` || len(heard) != 1 || heard[0] != `{"thinking":true}` {
		t.Fatalf("unexpected answer %s, %v, progress %v", got.payload, got.err, heard)
	}
	sent := frames(t, output)
	if len(sent) != 1 || sent[0].Name != "participant_request" || sent[0].RequestID != 1 || sent[0].ParticipantID != "console" ||
		string(sent[0].Fields["timeout_ms"]) != "10000" {
		t.Fatalf("unexpected request frame: %s", output.String())
	}

	go func() {
		payload, err := page.RequestParticipant(context.Background(), "console", nil, time.Second, nil)
		replies <- reply{payload, err}
	}()
	answerOn(t, page, page.participant, 2, progress(`{"event":"participant_result","request_id":2,"error":{"code":"ui_participant_left","message":"the viewer left","retryable":false,"class":"unavailable"}}`))
	var failure *UIError
	if got := <-replies; !errors.As(got.err, &failure) || failure.Code != "ui_participant_left" {
		t.Fatalf("expected ui_participant_left, got %v", got.err)
	}
}

func TestParticipantRequestWithdrawnWhenItsContextEnds(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Millisecond)
	defer cancel()
	if _, err := page.RequestParticipant(ctx, "console", map[string]any{"question": "withdraw"}, 10*time.Second, nil); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected the deadline, got %v", err)
	}
	sent := frames(t, output)
	if len(sent) != 2 || sent[0].Name != "participant_request" || sent[1].Name != "participant_cancel" || sent[1].RequestID != 1 {
		t.Fatalf("expected a request to a viewer and its withdrawal, got %s", output.String())
	}
	if len(page.participant.open) != 0 || len(page.participant.slots) != 0 {
		t.Fatal("a withdrawn request keeps its turn")
	}
	// Requests to participants count apart from host requests.
	if page.host.next != 0 {
		t.Fatal("a request to a viewer took a host request id")
	}
	if _, err := page.RequestParticipant(context.Background(), "console", nil, 0, nil); err == nil {
		t.Fatal("a request without a timeout is refused")
	}
}

func TestOfferAnsweredWithItsReference(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	type reply struct {
		offer *BytesOffer
		err   error
	}
	replies := make(chan reply, 1)
	go func() {
		offer, err := page.OfferBytes(context.Background(), MemoryBytes([]byte("hello bytes")), "text/plain", true)
		replies <- reply{offer, err}
	}()
	answerOn(t, page, page.offers, 1, progress(`{"event":"bytes_offered","offer_id":1,"reference":{"ref_id":"ref-1","media_type":"text/plain","size_bytes":11}}`))
	got := <-replies
	if got.err != nil || got.offer.ID != 1 || got.offer.Reference.RefID != "ref-1" || got.offer.Reference.MediaType != "text/plain" ||
		got.offer.Reference.SizeBytes == nil || *got.offer.Reference.SizeBytes != 11 || got.offer.Reference.URL != nil {
		t.Fatalf("unexpected offer %+v, %v", got.offer, got.err)
	}
	if err := got.offer.Withdraw(); err != nil {
		t.Fatal(err)
	}
	sent := frames(t, output)
	if len(sent) != 2 || sent[0].Name != "bytes_offer" || string(sent[0].Fields["revoke_on_release"]) != "true" ||
		string(sent[0].Fields["source"]) != `{"memory":{"data_base64":"aGVsbG8gYnl0ZXM="}}` ||
		sent[1].Name != "bytes_withdraw" || sent[1].OfferID != 1 {
		t.Fatalf("unexpected offer frames: %s", output.String())
	}
	if got.offer.Append([]byte("more")) == nil {
		t.Fatal("a memory offer takes no appended bytes")
	}

	go func() {
		offer, err := page.OfferBytes(context.Background(), GrowingBytes(true), "text/plain", false)
		replies <- reply{offer, err}
	}()
	answerOn(t, page, page.offers, 2, progress(`{"event":"bytes_offered","offer_id":2,"error":{"code":"runtime_blob","message":"no bytes policy","retryable":false,"class":"unsupported"}}`))
	var failure *UIError
	if got := <-replies; !errors.As(got.err, &failure) || failure.Class != ClassUnsupported {
		t.Fatalf("expected the refusal, got %v", got.err)
	}
	if _, err := page.OfferBytes(context.Background(), FileBytes("relative.txt"), "text/plain", false); err == nil {
		t.Fatal("a relative file path is refused")
	}
}

func TestReadAnsweredWithDecodedBytes(t *testing.T) {
	page := NewPageSession()
	output := new(bytes.Buffer)
	page.output = output
	type reply struct {
		data []byte
		err  error
	}
	replies := make(chan reply, 1)
	go func() {
		data, err := page.ReadAllBytes(context.Background(), "console", "ref-9")
		replies <- reply{data, err}
	}()
	answerOn(t, page, page.reads, 1, progress(`{"event":"bytes_chunk","read_id":1,"data_base64":"ZnJvbSB0aGUg","end":false}`))
	answerOn(t, page, page.reads, 2, progress(`{"event":"bytes_chunk","read_id":2,"data_base64":"dmlld2Vy","end":true}`))
	got := <-replies
	if got.err != nil || string(got.data) != "from the viewer" {
		t.Fatalf("unexpected read %q, %v", got.data, got.err)
	}
	sent := frames(t, output)
	if len(sent) != 2 || sent[0].Name != "bytes_read" || string(sent[0].Fields["offset"]) != "0" ||
		sent[1].ReadID != 2 || string(sent[1].Fields["offset"]) != "9" || string(sent[1].Fields["ref_id"]) != `"ref-9"` {
		t.Fatalf("unexpected read frames: %s", output.String())
	}

	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Millisecond)
	defer cancel()
	if _, err := page.ReadBytes(ctx, "console", "ref-9", 0, 16); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("expected the deadline, got %v", err)
	}
	sent = frames(t, output)
	if last := sent[len(sent)-1]; last.Name != "bytes_read_cancel" || last.ReadID != 3 || len(page.reads.slots) != 0 {
		t.Fatalf("expected the read withdrawn, got %s", output.String())
	}
}

func mustDecode(t *testing.T, frame string) Event {
	t.Helper()
	event, err := decode([]byte(frame))
	if err != nil {
		t.Fatal(err)
	}
	return event
}
