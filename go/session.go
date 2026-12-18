// Package afui implements Providers for the AFUI script protocol.
package afui

import (
	"bufio"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"maps"
	"path/filepath"
	"sync"
	"time"
	"unicode/utf8"

	afdata "github.com/agentfirstkit/agent-first-data/go"
)

const maxFrameBytes = 1048576

// openLimit is how many host requests, requests to participants or byte reads may
// be open at once, each kind on its own; more wait their turn.
const openLimit = 32

// readChunk is how many bytes ReadAllBytes asks for at a time.
const readChunk = 65536

var ErrFrameTooLarge = errors.New("AFUI frame exceeds 1048576 UTF-8 bytes")
var ErrClosed = errors.New("AFUI session is closed")
var processPipes sync.Mutex

// Participant is a participant in the current session roster.
type Participant struct {
	ParticipantID string          `json:"participant_id"`
	Role          ParticipantRole `json:"role"`
	Remote        bool            `json:"remote"`
	Connected     bool            `json:"connected"`
	Visibility    string          `json:"visibility"`
	Caller        string          `json:"caller"`
	Content       json.RawMessage `json:"content"`
}

// ParticipantRole has one populated member.
type ParticipantRole struct {
	Viewer *ViewerRendering `json:"viewer,omitempty"`
	Host   *HostOffer       `json:"host,omitempty"`
}

type ViewerRendering struct {
	Panel      *string         `json:"panel,omitempty"`
	Locale     *string         `json:"locale,omitempty"`
	Implements *RenderContract `json:"implements,omitempty"`
}

type RenderContract struct {
	Version    string            `json:"version"`
	Extensions map[string]string `json:"extensions,omitempty"`
}

type HostOffer struct {
	Focus        *FocusOffer `json:"focus,omitempty"`
	OpenExternal *struct{}   `json:"open_external,omitempty"`
}

type FocusOffer struct {
	Dispositions map[string][]string `json:"dispositions"`
}

type Event struct {
	Name          string                     `json:"event"`
	RequestID     uint64                     `json:"request_id"`
	OfferID       uint64                     `json:"offer_id"`
	ReadID        uint64                     `json:"read_id"`
	ParticipantID string                     `json:"participant_id"`
	Panel         string                     `json:"panel"`
	Participants  []Participant              `json:"participants,omitempty"`
	Payload       json.RawMessage            `json:"payload"`
	Result        map[string]json.RawMessage `json:"result"`
	DataModel     json.RawMessage            `json:"data_model"`
	Error         *UIError                   `json:"error"`
	Fields        map[string]json.RawMessage `json:"-"`
}

// ErrorClass is one of AFUI's request error classes.
type ErrorClass string

const (
	ClassInvalid       ErrorClass = "invalid"
	ClassDenied        ErrorClass = "denied"
	ClassNotFound      ErrorClass = "not_found"
	ClassConflict      ErrorClass = "conflict"
	ClassTooLarge      ErrorClass = "too_large"
	ClassInternal      ErrorClass = "internal"
	ClassUnprocessable ErrorClass = "unprocessable"
	ClassUnsupported   ErrorClass = "unsupported"
	ClassUnavailable   ErrorClass = "unavailable"
)

// UIError is why a request failed: AFUI's one error shape. Return it from a
// Handler, or pass it to RequestContext.Error, to answer the request with
// every field; RequestHost and the helpers built on it return it when the
// host request failed. An empty Class
// is internal; Details is any JSON value; RetryAfterMs zero gives no advice.
type UIError struct {
	Code         string     `json:"code"`
	Message      string     `json:"message"`
	Hint         string     `json:"hint,omitempty"`
	Retryable    bool       `json:"retryable"`
	Class        ErrorClass `json:"class,omitempty"`
	Details      any        `json:"details,omitempty"`
	RetryAfterMs uint64     `json:"retry_after_ms,omitempty"`
}

func (e *UIError) Error() string { return e.Message }

func (e *UIError) valid() error {
	if e.Code == "" || e.Message == "" {
		return errors.New("an AFUI error requires a code and message")
	}
	switch e.Class {
	case "", ClassInvalid, ClassDenied, ClassNotFound, ClassConflict, ClassTooLarge,
		ClassInternal, ClassUnprocessable, ClassUnsupported, ClassUnavailable:
		return nil
	}
	return fmt.Errorf("%q is not an AFUI error class", string(e.Class))
}

type Handler func(context.Context, *RequestContext) (any, error)

type RequestContext struct {
	RequestID     uint64
	ParticipantID string
	Panel         string
	Payload       json.RawMessage
	DataModel     json.RawMessage

	session  *session
	ctx      context.Context
	cancel   context.CancelFunc
	mu       sync.Mutex
	finished bool
}

func (r *RequestContext) Progress(payload any) error {
	return r.reply("request_progress", false, map[string]any{"payload": payload})
}

func (r *RequestContext) Result(payload any) error {
	return r.reply("request_result", true, map[string]any{"payload": payload})
}

// Error answers the request with failure.
func (r *RequestContext) Error(failure *UIError) error {
	if err := failure.valid(); err != nil {
		return err
	}
	return r.reply("request_error", true, map[string]any{"error": failure})
}

func (r *RequestContext) reply(event string, terminal bool, fields map[string]any) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.finished || r.ctx.Err() != nil {
		return nil
	}
	fields["request_id"] = r.RequestID
	if err := r.session.send(event, fields); err != nil {
		return err
	}
	r.finished = terminal
	return nil
}

type session struct {
	ctx   context.Context
	close context.CancelFunc

	requestEvent string
	handler      Handler
	events       map[string]func(Event)
	unknown      func(Event)
	jobs         sync.WaitGroup
	started      bool

	// mu guards requests and every exchange's ids and open answers.
	mu          sync.Mutex
	requests    map[uint64]*RequestContext
	host        *exchange
	participant *exchange
	offers      *exchange
	reads       *exchange

	outputMu sync.Mutex
	output   io.Writer
	terminal bool
}

func newSession(requestEvent string) *session {
	ctx, cancel := context.WithCancel(context.Background())
	return &session{
		ctx: ctx, close: cancel, requestEvent: requestEvent,
		events:      make(map[string]func(Event)),
		requests:    make(map[uint64]*RequestContext),
		host:        newExchange("request_id", "host_cancel", openLimit),
		participant: newExchange("request_id", "participant_cancel", openLimit),
		offers:      newExchange("offer_id", "bytes_withdraw", 0),
		reads:       newExchange("read_id", "bytes_read_cancel", openLimit),
	}
}

// exchange is one kind of thing the script numbers and the host answers:
// ids rise per kind, at most limit are open at once, and withdrawing an open
// one sends cancel with its id.
type exchange struct {
	idField string
	cancel  string
	next    uint64
	open    map[uint64]*inbox
	slots   chan struct{}
}

func newExchange(idField, cancel string, limit int) *exchange {
	e := &exchange{idField: idField, cancel: cancel, open: make(map[uint64]*inbox)}
	if limit > 0 {
		e.slots = make(chan struct{}, limit)
	}
	return e
}

func (e *exchange) free() {
	if e.slots != nil {
		<-e.slots
	}
}

// inbox holds the answers to one open exchange in arrival order, without
// ever blocking the reader that delivers them.
type inbox struct {
	mu     sync.Mutex
	events []Event
	ready  chan struct{}
}

func newInbox() *inbox { return &inbox{ready: make(chan struct{}, 1)} }

func (b *inbox) put(event Event) {
	b.mu.Lock()
	b.events = append(b.events, event)
	b.mu.Unlock()
	select {
	case b.ready <- struct{}{}:
	default:
	}
}

func (b *inbox) take() (Event, bool) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if len(b.events) == 0 {
		return Event{}, false
	}
	event := b.events[0]
	b.events = b.events[1:]
	return event, true
}

// open waits for a turn of kind, then sends event with fields and the kind's
// next id.
func (s *session) open(ctx context.Context, kind *exchange, event string, fields map[string]any) (uint64, *inbox, error) {
	if kind.slots != nil {
		select {
		case kind.slots <- struct{}{}:
		case <-ctx.Done():
			return 0, nil, ctx.Err()
		case <-s.ctx.Done():
			return 0, nil, ErrClosed
		}
	}
	box := newInbox()
	s.mu.Lock()
	kind.next++
	id := kind.next
	err := ctx.Err()
	if err == nil {
		fields[kind.idField] = id
		err = s.send(event, fields)
	}
	if err == nil {
		kind.open[id] = box
	}
	s.mu.Unlock()
	if err != nil {
		kind.free()
		return 0, nil, err
	}
	return id, box, nil
}

// await returns the next answer to an open exchange. When ctx ends first the
// exchange is withdrawn and ctx.Err() is returned.
func (s *session) await(ctx context.Context, kind *exchange, id uint64, box *inbox) (Event, error) {
	for {
		if event, ok := box.take(); ok {
			return event, nil
		}
		select {
		case <-box.ready:
		case <-ctx.Done():
			s.withdraw(kind, id)
			return Event{}, ctx.Err()
		case <-s.ctx.Done():
			return Event{}, ErrClosed
		}
	}
}

// withdraw ends an open exchange without its answer, unless the answer
// arrived first.
func (s *session) withdraw(kind *exchange, id uint64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, open := kind.open[id]; !open {
		return
	}
	delete(kind.open, id)
	kind.free()
	_ = s.send(kind.cancel, map[string]any{kind.idField: id})
}

// deliver hands an answer to its open exchange; a final one closes it. An
// answer to nothing open, such as one that crossed a withdrawal, is dropped.
func (s *session) deliver(kind *exchange, id uint64, event Event, final bool) {
	s.mu.Lock()
	box, open := kind.open[id]
	if open && final {
		delete(kind.open, id)
		kind.free()
	}
	s.mu.Unlock()
	if open {
		box.put(event)
	}
}

type PageSession struct{ *session }
type ViewSession struct{ *session }

func NewPageSession() *PageSession { return &PageSession{newSession("request")} }
func NewViewSession() *ViewSession { return &ViewSession{newSession("action")} }

func (s *PageSession) OnRequest(handler Handler) { s.handler = handler }
func (s *ViewSession) OnAction(handler Handler)  { s.handler = handler }

func (s *PageSession) On(event string, handler func(Event)) error {
	switch event {
	case "message", "participant_values", "participant_restarted", "participant_fell_behind", "watched":
		s.events[event] = handler
		return nil
	default:
		return s.onCommon(event, handler)
	}
}

func (s *ViewSession) On(event string, handler func(Event)) error {
	switch event {
	case "edit", "view_rejected", "fault":
		s.events[event] = handler
		return nil
	default:
		return s.onCommon(event, handler)
	}
}

func (s *session) onCommon(event string, handler func(Event)) error {
	switch event {
	case "focus", "participants", "participant_refused", "bytes_revoked":
		s.events[event] = handler
		return nil
	default:
		return fmt.Errorf("event %q is unavailable for this renderer", event)
	}
}

func (s *session) OnUnknown(handler func(Event)) { s.unknown = handler }

type audienceKind uint8

const (
	audienceAll audienceKind = iota
	audienceWatching
	audienceParticipant
)

// Audience is whom a value or a message is for: every participant (All, also the
// zero value), the participants watching a key (Watching), or one participant
// (ToParticipant).
type Audience struct {
	kind   audienceKind
	target string
}

// All addresses every participant.
func All() Audience { return Audience{} }

// Watching addresses the participants watching key. For a value, key is the
// value's own key.
func Watching(key string) Audience { return Audience{audienceWatching, key} }

// ToParticipant addresses one participant.
func ToParticipant(participantID string) Audience {
	return Audience{audienceParticipant, participantID}
}

func (a Audience) fields(fields map[string]any) (map[string]any, error) {
	switch a.kind {
	case audienceWatching:
		if a.target == "" {
			return nil, errors.New("a watching audience requires a key")
		}
		fields["audience"] = map[string]any{"watching": map[string]any{"key": a.target}}
	case audienceParticipant:
		if a.target == "" {
			return nil, errors.New("a participant audience requires a participant id")
		}
		fields["audience"] = map[string]any{"participant": map[string]any{"participant_id": a.target}}
	}
	return fields, nil
}

// PublishValue sets key to payload for audience. A watching audience must
// name key itself.
func (s *PageSession) PublishValue(key string, payload any, audience Audience) error {
	return s.sendValue("value", key, audience, map[string]any{"payload": payload})
}

// ClearValue removes a published key for audience.
func (s *PageSession) ClearValue(key string, audience Audience) error {
	return s.sendValue("value_clear", key, audience, map[string]any{})
}

func (s *PageSession) sendValue(event string, key string, audience Audience, body map[string]any) error {
	if audience.kind == audienceWatching && audience.target != key {
		return fmt.Errorf("a watched value of %q must address the watchers of %q", key, key)
	}
	body["key"] = key
	fields, err := audience.fields(body)
	if err != nil {
		return err
	}
	return s.send(event, fields)
}

// SendMessage sends payload to audience as an ordered message.
func (s *PageSession) SendMessage(payload any, audience Audience) error {
	fields, err := audience.fields(map[string]any{"payload": payload})
	if err != nil {
		return err
	}
	return s.send("message", fields)
}

// StartParticipant hands a participant that started from nothing (participant_restarted)
// its full state as one ordered message and opens the gate for it. Without
// gated in the launch configuration it is an ordinary message to the participant.
func (s *PageSession) StartParticipant(participantID string, payload any) error {
	return s.send("start_participant", map[string]any{"participant_id": participantID, "payload": payload})
}

// RequestParticipant asks one participant and waits for its answer. onProgress, when
// set, receives each progress payload the participant reports, in order. The
// participant has timeout (at least a millisecond) to answer; a failed request
// returns a *UIError (ui_request_timeout, ui_participant_left, ...). When ctx
// ends first the request is withdrawn, the participant is told, and ctx.Err() is
// returned. At most 32 requests to participants are open at once; more wait their
// turn.
func (s *PageSession) RequestParticipant(ctx context.Context, participantID string, payload any, timeout time.Duration, onProgress func(json.RawMessage)) (json.RawMessage, error) {
	timeoutMs := timeout.Milliseconds()
	if timeoutMs < 1 {
		return nil, errors.New("a request to a participant requires a timeout of at least a millisecond")
	}
	id, box, err := s.open(ctx, s.participant, "participant_request", map[string]any{
		"participant_id": participantID, "payload": payload, "timeout_ms": timeoutMs,
	})
	if err != nil {
		return nil, err
	}
	for {
		event, err := s.await(ctx, s.participant, id, box)
		if err != nil {
			return nil, err
		}
		if event.Name == "participant_progress" {
			if onProgress != nil {
				onProgress(event.Payload)
			}
			continue
		}
		if event.Error != nil {
			return nil, event.Error
		}
		return event.Payload, nil
	}
}

// BytesRef is a reference to offered bytes, to put in a value, a message or
// an answer.
type BytesRef struct {
	RefID     string  `json:"ref_id"`
	MediaType string  `json:"media_type"`
	SizeBytes *uint64 `json:"size_bytes,omitempty"`
	URL       *string `json:"url,omitempty"`
}

type bytesSourceKind uint8

const (
	sourceMemory bytesSourceKind = iota
	sourceFile
	sourceGrowing
)

// BytesSource is where offered bytes come from: MemoryBytes, FileBytes or
// GrowingBytes.
type BytesSource struct {
	kind       bytesSourceKind
	data       []byte
	path       string
	sequential bool
}

// MemoryBytes offers data whole.
func MemoryBytes(data []byte) BytesSource { return BytesSource{kind: sourceMemory, data: data} }

// FileBytes offers the file at an absolute path, read by position, never whole.
func FileBytes(path string) BytesSource { return BytesSource{kind: sourceFile, path: path} }

// GrowingBytes offers bytes appended with BytesOffer.Append until
// BytesOffer.Finish; a sequential one releases what a reader has moved past.
func GrowingBytes(sequential bool) BytesSource {
	return BytesSource{kind: sourceGrowing, sequential: sequential}
}

func (b BytesSource) wire() (map[string]any, error) {
	switch b.kind {
	case sourceFile:
		if !filepath.IsAbs(b.path) {
			return nil, fmt.Errorf("offered file %q must be an absolute path", b.path)
		}
		return map[string]any{"file": map[string]any{"path": b.path}}, nil
	case sourceGrowing:
		return map[string]any{"growing": map[string]any{"sequential": b.sequential}}, nil
	default:
		return map[string]any{"memory": map[string]any{"data_base64": base64.StdEncoding.EncodeToString(b.data)}}, nil
	}
}

// BytesOffer is bytes the script offered: Reference is what a participant reads.
type BytesOffer struct {
	ID              uint64
	Reference       BytesRef
	RevokeOnRelease bool

	session *session
	growing bool
}

// Append adds data at the end of a growing offer.
func (o *BytesOffer) Append(data []byte) error {
	if !o.growing {
		return errors.New("only a growing offer takes appended bytes")
	}
	return o.session.send("bytes_append", map[string]any{
		"offer_id": o.ID, "data_base64": base64.StdEncoding.EncodeToString(data),
	})
}

// Finish ends a growing offer; readers at its end are answered.
func (o *BytesOffer) Finish() error {
	if !o.growing {
		return errors.New("only a growing offer is finished")
	}
	return o.session.send("bytes_finish", map[string]any{"offer_id": o.ID})
}

// Withdraw takes the offer back: its reference no longer resolves.
func (o *BytesOffer) Withdraw() error {
	return o.session.send("bytes_withdraw", map[string]any{"offer_id": o.ID})
}

// OfferBytes offers bytes the participants can read, under the launch
// configuration's bytes_policy, and waits for their reference. A refused
// offer returns a *UIError (runtime_blob, unsupported, without a
// bytes_policy). With revokeOnRelease the first reader's release withdraws
// the offer and a bytes_revoked event carrying its OfferID says so. When ctx
// ends first the offer is withdrawn and ctx.Err() is returned.
func (s *session) OfferBytes(ctx context.Context, source BytesSource, mediaType string, revokeOnRelease bool) (*BytesOffer, error) {
	wire, err := source.wire()
	if err != nil {
		return nil, err
	}
	fields := map[string]any{"media_type": mediaType, "source": wire}
	if revokeOnRelease {
		fields["revoke_on_release"] = true
	}
	id, box, err := s.open(ctx, s.offers, "bytes_offer", fields)
	if err != nil {
		return nil, err
	}
	event, err := s.await(ctx, s.offers, id, box)
	if err != nil {
		return nil, err
	}
	if event.Error != nil {
		return nil, event.Error
	}
	offer := &BytesOffer{ID: id, RevokeOnRelease: revokeOnRelease, session: s, growing: source.kind == sourceGrowing}
	if err := json.Unmarshal(event.Fields["reference"], &offer.Reference); err != nil {
		return nil, err
	}
	return offer, nil
}

// BytesChunk is one read's answer: the bytes, and whether the source ended
// with them.
type BytesChunk struct {
	Data []byte
	End  bool
}

// ReadBytes reads up to maxLen bytes at offset of a reference a participant
// offered, such as the ref of a file a FileInput holds. A failed read
// returns a *UIError; ui_bytes_connection_lost is retryable. When ctx ends
// first the read is withdrawn and ctx.Err() is returned. At most 32 reads are
// open at once; more wait their turn.
func (s *session) ReadBytes(ctx context.Context, participantID, refID string, offset, maxLen uint64) (BytesChunk, error) {
	if maxLen == 0 {
		return BytesChunk{}, errors.New("a read requires a max_len of at least one byte")
	}
	id, box, err := s.open(ctx, s.reads, "bytes_read", map[string]any{
		"participant_id": participantID, "ref_id": refID, "offset": offset, "max_len": maxLen,
	})
	if err != nil {
		return BytesChunk{}, err
	}
	event, err := s.await(ctx, s.reads, id, box)
	if err != nil {
		return BytesChunk{}, err
	}
	if event.Error != nil {
		return BytesChunk{}, event.Error
	}
	var encoded string
	var chunk BytesChunk
	if err := json.Unmarshal(event.Fields["data_base64"], &encoded); err != nil {
		return BytesChunk{}, err
	}
	if err := json.Unmarshal(event.Fields["end"], &chunk.End); err != nil {
		return BytesChunk{}, err
	}
	if chunk.Data, err = base64.StdEncoding.DecodeString(encoded); err != nil {
		return BytesChunk{}, err
	}
	return chunk, nil
}

// ReadAllBytes reads a participant's reference from its start until it ends.
func (s *session) ReadAllBytes(ctx context.Context, participantID, refID string) ([]byte, error) {
	var held []byte
	for {
		chunk, err := s.ReadBytes(ctx, participantID, refID, uint64(len(held)), readChunk)
		if err != nil {
			return nil, err
		}
		held = append(held, chunk.Data...)
		if chunk.End {
			return held, nil
		}
	}
}

// ReleaseBytes tells a participant the script no longer needs a reference it
// offered.
func (s *session) ReleaseBytes(participantID, refID string) error {
	return s.send("bytes_release", map[string]any{"participant_id": participantID, "ref_id": refID})
}

func (s *ViewSession) SendView(messages []any, panel string) error {
	if messages == nil {
		messages = []any{}
	}
	fields := map[string]any{"messages": messages}
	if panel != "" {
		fields["panel"] = panel
	}
	return s.send("view", fields)
}

func (s *session) SetWaiting(waiting bool) error {
	return s.send("session_waiting", map[string]any{"waits_for_decision": waiting})
}

func (s *session) send(event string, fields map[string]any) error {
	fields["event"] = event
	return s.write(afdata.NewJSONProgress(fields).Build(), false)
}

func (s *session) write(event afdata.Event, terminal bool) error {
	line, err := event.MarshalJSON()
	if err != nil {
		return err
	}
	if len(line) > maxFrameBytes {
		return ErrFrameTooLarge
	}
	s.outputMu.Lock()
	defer s.outputMu.Unlock()
	if s.ctx.Err() != nil || s.terminal {
		return ErrClosed
	}
	if s.output == nil {
		return errors.New("the AFUI session must be running")
	}
	n, err := s.output.Write(append(line, '\n'))
	if err == nil && n != len(line)+1 {
		err = io.ErrShortWrite
	}
	if err == nil {
		s.terminal = terminal
	}
	return err
}

func (s *session) Log(level, message string, fields map[string]any) error {
	body := make(map[string]any, len(fields)+2)
	maps.Copy(body, fields)
	body["level"], body["message"] = level, message
	return s.write(afdata.NewJSONLog(afdata.RedactedValue(body)).Build(), false)
}

type logWriter struct{ session *session }

func (w logWriter) Write(p []byte) (int, error) {
	message := string(bytes.TrimSuffix(p, []byte("\n")))
	if err := w.session.Log("info", message, nil); err != nil {
		return 0, err
	}
	return len(p), nil
}

func (s *session) Logger() *log.Logger { return log.New(logWriter{s}, "", 0) }

func (s *session) Finish(payload any) error {
	err := s.write(afdata.NewJSONResult(afdata.RedactedValue(payload)).Build(), true)
	if err == nil {
		s.Close()
	}
	return err
}

func (s *session) Fail(code, message string, retryable bool) error {
	event, err := afdata.NewJSONError(code, message).RetryableIf(retryable).Build()
	if err != nil {
		return err
	}
	if err := s.write(event, true); err != nil {
		return err
	}
	s.Close()
	return nil
}

func (s *session) Close() { s.close() }

// RequestHost asks a host, by method name and that method's body, and waits
// for its answer: the method's result body. A failed request returns a
// *UIError, ui_request_unsupported when no host offers the method. When ctx
// ends first the request is withdrawn, the host is told, and ctx.Err() is
// returned. At most 32 host requests are open at once; more wait their turn.
func (s *session) RequestHost(ctx context.Context, method string, body map[string]any) (map[string]any, error) {
	id, box, err := s.open(ctx, s.host, "host_request", map[string]any{"method": map[string]any{method: body}})
	if err != nil {
		return nil, err
	}
	event, err := s.await(ctx, s.host, id, box)
	if err != nil {
		return nil, err
	}
	if event.Error != nil {
		return nil, event.Error
	}
	var result map[string]any
	if err := json.Unmarshal(event.Result[method], &result); err != nil {
		return nil, err
	}
	return result, nil
}

// RequestFocus asks a host to take focus from panel (the default panel when
// empty) and reports whether it did: RequestHost with the focus method.
func (s *session) RequestFocus(ctx context.Context, values map[string]any, panel string) (bool, error) {
	body := map[string]any{"values": values}
	if panel != "" {
		body["panel"] = panel
	}
	result, err := s.RequestHost(ctx, "focus", body)
	if err != nil {
		return false, err
	}
	accepted, _ := result["accepted"].(bool)
	return accepted, nil
}

// OpenExternal asks a host to open a plain http or https URL in the person's
// own browser: RequestHost with the open_external method.
func (s *session) OpenExternal(ctx context.Context, url string) error {
	_, err := s.RequestHost(ctx, "open_external", map[string]any{"url": url})
	return err
}

func decode(line []byte) (Event, error) {
	var event Event
	if len(line) > maxFrameBytes {
		return event, ErrFrameTooLarge
	}
	if !utf8.Valid(line) {
		return event, errors.New("AFUI frame is not UTF-8")
	}
	var frame map[string]any
	if err := json.Unmarshal(line, &frame); err != nil {
		return event, err
	}
	if err := afdata.ValidateProtocolEvent(frame, true); err != nil {
		return event, err
	}
	if frame["kind"] != "progress" {
		return event, nil
	}
	var envelope struct{ Progress json.RawMessage }
	if err := json.Unmarshal(line, &envelope); err != nil {
		return event, err
	}
	if err := json.Unmarshal(envelope.Progress, &event.Fields); err != nil {
		return event, err
	}
	_ = json.Unmarshal(event.Fields["event"], &event.Name)
	switch event.Name {
	case "request", "action", "cancel", "host_result", "message", "participant_values",
		"participant_restarted", "participant_fell_behind", "participants", "participant_refused", "focus", "edit", "view_rejected", "fault",
		"value", "view", "request_progress", "request_result", "request_error", "session_waiting",
		"host_request", "host_cancel", "watched", "start_participant", "participant_request", "participant_progress",
		"participant_result", "participant_cancel", "bytes_offer", "bytes_offered", "bytes_append", "bytes_finish",
		"bytes_withdraw", "bytes_revoked", "bytes_read", "bytes_chunk", "bytes_read_cancel", "bytes_release":
		err := json.Unmarshal(envelope.Progress, &event)
		return event, err
	default:
		return event, nil
	}
}

func (s *session) dispatch(event Event) {
	switch event.Name {
	case "cancel":
		s.mu.Lock()
		request := s.requests[event.RequestID]
		s.mu.Unlock()
		if request != nil {
			request.mu.Lock()
			request.cancel()
			request.mu.Unlock()
		}
	case "host_result":
		s.deliver(s.host, event.RequestID, event, true)
	case "participant_progress":
		s.deliver(s.participant, event.RequestID, event, false)
	case "participant_result":
		s.deliver(s.participant, event.RequestID, event, true)
	case "bytes_offered":
		s.deliver(s.offers, event.OfferID, event, true)
	case "bytes_chunk":
		s.deliver(s.reads, event.ReadID, event, true)
	case s.requestEvent:
		s.mu.Lock()
		if _, exists := s.requests[event.RequestID]; exists {
			s.mu.Unlock()
			return
		}
		ctx, cancel := context.WithCancel(s.ctx)
		request := &RequestContext{
			RequestID: event.RequestID, ParticipantID: event.ParticipantID, Panel: event.Panel,
			Payload: event.Payload, DataModel: event.DataModel, session: s, ctx: ctx, cancel: cancel,
		}
		s.requests[event.RequestID] = request
		s.mu.Unlock()
		s.jobs.Add(1)
		go s.handle(request)
	case "":
	default:
		handler := s.events[event.Name]
		if handler == nil {
			handler = s.unknown
		}
		if handler != nil {
			s.jobs.Add(1)
			go func() {
				defer s.jobs.Done()
				defer func() {
					if recover() != nil {
						_ = s.Log("error", "The Provider event handler failed", nil)
					}
				}()
				handler(event)
			}()
		}
	}
}

func (s *session) handle(request *RequestContext) {
	defer s.jobs.Done()
	defer request.cancel()
	defer func() {
		s.mu.Lock()
		delete(s.requests, request.RequestID)
		s.mu.Unlock()
	}()
	defer func() {
		if recover() != nil {
			_ = request.Error(handlerFailed())
		}
	}()
	if s.handler == nil {
		_ = request.Error(&UIError{
			Code: "provider_request_unhandled", Message: "The Provider has no handler", Class: ClassUnsupported,
		})
		return
	}
	payload, err := s.handler(request.ctx, request)
	if err == nil {
		if err = request.Result(payload); err == nil {
			return
		}
	}
	var failure *UIError
	if !errors.As(err, &failure) || failure.valid() != nil {
		failure = handlerFailed()
	}
	_ = request.Error(failure)
}

func handlerFailed() *UIError {
	return &UIError{Code: "provider_handler_failed", Message: "The Provider handler failed"}
}

func (s *session) read(input io.Reader) error {
	scanner := bufio.NewScanner(input)
	scanner.Buffer(make([]byte, 4096), maxFrameBytes+2)
	for s.ctx.Err() == nil && scanner.Scan() {
		event, err := decode(scanner.Bytes())
		if err != nil {
			return err
		}
		s.dispatch(event)
	}
	return scanner.Err()
}

// Run owns the process pipes until host EOF or Close. Register handlers before Run.
func (s *session) Run(startup func() error) error {
	if !processPipes.TryLock() {
		return errors.New("another AFUI session owns the process pipes")
	}
	defer processPipes.Unlock()
	if s.started || s.ctx.Err() != nil {
		return errors.New("an AFUI session can only run once")
	}
	s.started = true
	input, output, restore, err := openPipes()
	if err != nil {
		return err
	}
	defer restore()
	s.output = output
	logger := log.Default()
	writer, flags := logger.Writer(), logger.Flags()
	logger.SetOutput(logWriter{s})
	logger.SetFlags(0)
	defer logger.SetOutput(writer)
	defer logger.SetFlags(flags)

	read := make(chan error, 1)
	go func() {
		read <- s.read(input)
	}()
	if startup != nil {
		err = startup()
	}
	if err == nil {
		select {
		case err = <-read:
			read = nil
		case <-s.ctx.Done():
		}
	}
	if err != nil && s.ctx.Err() == nil {
		_ = s.Fail("provider_session_failed", "The Provider session failed", false)
	}
	s.Close()
	_ = input.Close()
	if read != nil {
		<-read
	}
	s.jobs.Wait()
	return err
}
