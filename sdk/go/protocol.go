package socode

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
)

// Protocol and envelope versions this SDK speaks (protocol.md section 2, section 11).
const (
	ProtocolVersion = 1
	Envelope        = 1
)

// The SDK's name and version, sent in the init answer.
const (
	SDKName    = "socode-plugin-go"
	SDKVersion = "0.1.0"
)

// Message kinds.
const (
	KindRequest  = "req"
	KindResponse = "res"
	KindEvent    = "evt"
	KindCancel   = "cancel"
)

// Message is one protocol envelope (protocol.md section 2). Which fields are used
// depends on Kind: req carries ID, Method and Params; res carries ID and
// exactly one of Result and Error; evt carries Event and Payload; cancel
// carries ID. Encoding writes only the fields of the message's kind.
type Message struct {
	V       int             `json:"v"`
	Kind    string          `json:"kind"`
	ID      uint64          `json:"id"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params"`
	Result  json.RawMessage `json:"result"`
	Error   *Error          `json:"error"`
	Event   string          `json:"event"`
	Payload json.RawMessage `json:"payload"`
}

// MarshalJSON writes the fields of the message's kind only: the host
// refuses unknown fields.
func (m Message) MarshalJSON() ([]byte, error) {
	v := m.V
	if v == 0 {
		v = Envelope
	}
	switch m.Kind {
	case KindRequest:
		return json.Marshal(struct {
			V      int             `json:"v"`
			Kind   string          `json:"kind"`
			ID     uint64          `json:"id"`
			Method string          `json:"method"`
			Params json.RawMessage `json:"params,omitempty"`
		}{v, m.Kind, m.ID, m.Method, nonNull(m.Params)})
	case KindResponse:
		if m.Error != nil {
			return json.Marshal(struct {
				V     int    `json:"v"`
				Kind  string `json:"kind"`
				ID    uint64 `json:"id"`
				Error *Error `json:"error"`
			}{v, m.Kind, m.ID, m.Error})
		}
		// A null result reads as "no result" on the host, which refuses a
		// response with neither.
		result := nonNull(m.Result)
		if result == nil {
			result = json.RawMessage("{}")
		}
		return json.Marshal(struct {
			V      int             `json:"v"`
			Kind   string          `json:"kind"`
			ID     uint64          `json:"id"`
			Result json.RawMessage `json:"result"`
		}{v, m.Kind, m.ID, result})
	case KindEvent:
		return json.Marshal(struct {
			V       int             `json:"v"`
			Kind    string          `json:"kind"`
			Event   string          `json:"event"`
			Payload json.RawMessage `json:"payload,omitempty"`
		}{v, m.Kind, m.Event, nonNull(m.Payload)})
	case KindCancel:
		return json.Marshal(struct {
			V    int    `json:"v"`
			Kind string `json:"kind"`
			ID   uint64 `json:"id"`
		}{v, m.Kind, m.ID})
	default:
		return nil, fmt.Errorf("socode: unknown message kind %q", m.Kind)
	}
}

// isNull reports whether raw is empty or the JSON null.
func isNull(raw json.RawMessage) bool {
	trimmed := bytes.TrimSpace(raw)
	return len(trimmed) == 0 || bytes.Equal(trimmed, []byte("null"))
}

func nonNull(raw json.RawMessage) json.RawMessage {
	if isNull(raw) {
		return nil
	}
	return raw
}

// ErrorCode is one of the protocol's closed set of error codes (protocol.md
// section 3). A plugin sending another code has it rewritten to action_failed.
type ErrorCode string

const (
	CodeInvalidParams    ErrorCode = "invalid_params"
	CodeUnknownMethod    ErrorCode = "unknown_method"
	CodeCapabilityDenied ErrorCode = "capability_denied"
	CodeConsentRequired  ErrorCode = "consent_required"
	CodeNotPermitted     ErrorCode = "not_permitted"
	CodeNotFound         ErrorCode = "not_found"
	CodeConflict         ErrorCode = "conflict"
	CodeTimeout          ErrorCode = "timeout"
	CodeRateLimited      ErrorCode = "rate_limited"
	CodeTooLarge         ErrorCode = "too_large"
	CodeUnavailable      ErrorCode = "unavailable"
	CodeCancelled        ErrorCode = "cancelled"
	CodeActionFailed     ErrorCode = "action_failed"
)

// Valid reports whether c is in the closed set.
func (c ErrorCode) Valid() bool {
	switch c {
	case CodeInvalidParams, CodeUnknownMethod, CodeCapabilityDenied, CodeConsentRequired,
		CodeNotPermitted, CodeNotFound, CodeConflict, CodeTimeout, CodeRateLimited,
		CodeTooLarge, CodeUnavailable, CodeCancelled, CodeActionFailed:
		return true
	}
	return false
}

// Retryable reports whether an error with this code may succeed when
// retried.
func (c ErrorCode) Retryable() bool {
	switch c {
	case CodeConflict, CodeTimeout, CodeRateLimited, CodeUnavailable:
		return true
	}
	return false
}

// Error is a protocol error: what a refused host call returns, and what a
// handler may return to choose the code the host sees. Message is shown to
// the user, so keep internal details for the log.
type Error struct {
	Code         ErrorCode       `json:"code"`
	Message      string          `json:"message"`
	Retryable    bool            `json:"retryable"`
	RetryAfterMs uint64          `json:"retryAfterMs,omitempty"`
	Data         json.RawMessage `json:"data,omitempty"`
}

// NewError returns an error with the code's usual retryability.
func NewError(code ErrorCode, message string) *Error {
	return &Error{Code: code, Message: message, Retryable: code.Retryable()}
}

// Errorf is NewError with a formatted message.
func Errorf(code ErrorCode, format string, args ...any) *Error {
	return NewError(code, fmt.Sprintf(format, args...))
}

func (e *Error) Error() string {
	return fmt.Sprintf("%s (%s)", e.Message, e.Code)
}

// HasCode reports whether err is, or wraps, an *Error with the code.
func HasCode(err error, code ErrorCode) bool {
	var e *Error
	return errors.As(err, &e) && e.Code == code
}

// toWireError turns a handler's error into the error the host receives:
// an *Error is kept (an unknown code becomes action_failed), a cancelled or
// expired context becomes cancelled or timeout, anything else is
// action_failed with the error's text.
func toWireError(err error) *Error {
	var e *Error
	if errors.As(err, &e) {
		out := *e
		if !out.Code.Valid() {
			out.Code = CodeActionFailed
			out.Retryable = false
		}
		return &out
	}
	switch {
	case errors.Is(err, context.Canceled):
		return NewError(CodeCancelled, "Cancelled.")
	case errors.Is(err, context.DeadlineExceeded):
		return NewError(CodeTimeout, "The deadline passed.")
	}
	return NewError(CodeActionFailed, err.Error())
}
