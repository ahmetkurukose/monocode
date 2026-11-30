package socode

import (
	"context"
	"fmt"
	"log/slog"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Log levels for Log.
const (
	LogDebug = "debug"
	LogInfo  = "info"
	LogWarn  = "warn"
	LogError = "error"
)

// maxLogBytes is the most a log message carries (protocol.md section 6).
const maxLogBytes = 8 << 10

// Log sends a log line to the plugin's log in SOCode (a `log` event).
// level is LogDebug, LogInfo, LogWarn or LogError (anything else is
// LogInfo). Messages over 8 KiB are cut. When the connection is closed the
// line goes to stderr, which SOCode also logs while the plugin runs.
func (h *Host) Log(level, msg string) {
	switch level {
	case LogDebug, LogInfo, LogWarn, LogError:
	default:
		level = LogInfo
	}
	msg = truncateUTF8(msg, maxLogBytes)
	payload := struct {
		Level   string `json:"level"`
		Message string `json:"message"`
	}{level, msg}
	if err := h.sendEvent("log", payload); err != nil {
		fmt.Fprintf(h.stderr, "%s: %s\n", level, msg)
	}
}

// Logf is Log with a formatted message.
func (h *Host) Logf(level, format string, args ...any) {
	h.Log(level, fmt.Sprintf(format, args...))
}

// Logger returns a structured logger that sends its records as log events
// (attributes are appended as key=value). Debug records are kept only for a
// plugin loaded from a development folder. To log to stderr instead, use
// slog.New(slog.NewTextHandler(os.Stderr, nil)): each stderr line is a log
// line too.
func (h *Host) Logger() *slog.Logger {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.logger == nil {
		h.logger = slog.New(&logHandler{h: h})
	}
	return h.logger
}

func truncateUTF8(s string, limit int) string {
	if len(s) <= limit {
		return s
	}
	cut := limit
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return s[:cut]
}

type logHandler struct {
	h      *Host
	attrs  string
	prefix string
}

func (l *logHandler) Enabled(_ context.Context, level slog.Level) bool {
	if l.h.info.Plugin.Development {
		return level >= slog.LevelDebug
	}
	return level >= slog.LevelInfo
}

func (l *logHandler) Handle(_ context.Context, r slog.Record) error {
	var b strings.Builder
	b.WriteString(r.Message)
	b.WriteString(l.attrs)
	r.Attrs(func(a slog.Attr) bool {
		appendAttr(&b, l.prefix, a)
		return true
	})
	l.h.Log(levelName(r.Level), b.String())
	return nil
}

func (l *logHandler) WithAttrs(attrs []slog.Attr) slog.Handler {
	var b strings.Builder
	b.WriteString(l.attrs)
	for _, a := range attrs {
		appendAttr(&b, l.prefix, a)
	}
	return &logHandler{h: l.h, attrs: b.String(), prefix: l.prefix}
}

func (l *logHandler) WithGroup(name string) slog.Handler {
	if name == "" {
		return l
	}
	return &logHandler{h: l.h, attrs: l.attrs, prefix: l.prefix + name + "."}
}

func levelName(level slog.Level) string {
	switch {
	case level >= slog.LevelError:
		return LogError
	case level >= slog.LevelWarn:
		return LogWarn
	case level >= slog.LevelInfo:
		return LogInfo
	default:
		return LogDebug
	}
}

func appendAttr(b *strings.Builder, prefix string, a slog.Attr) {
	a.Value = a.Value.Resolve()
	if a.Equal(slog.Attr{}) {
		return
	}
	if a.Value.Kind() == slog.KindGroup {
		inner := prefix
		if a.Key != "" {
			inner = prefix + a.Key + "."
		}
		for _, g := range a.Value.Group() {
			appendAttr(b, inner, g)
		}
		return
	}
	value := a.Value.String()
	if value == "" || strings.ContainsAny(value, " \t\r\n\"=") {
		value = strconv.Quote(value)
	}
	b.WriteByte(' ')
	b.WriteString(prefix)
	b.WriteString(a.Key)
	b.WriteByte('=')
	b.WriteString(value)
}
