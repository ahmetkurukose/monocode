package socode

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
	"strconv"
	"strings"
	"sync"
)

// MaxFrameBytes is the largest frame either side may send (protocol.md section 9):
// a result, an event or a host request.
const MaxFrameBytes = 1 << 20

// MaxRequestBytes is the largest frame a plugin may send with a request to
// the host; the host answers larger ones with too_large.
const MaxRequestBytes = 64 << 10

// ErrFrameTooLarge is returned for a frame over MaxFrameBytes.
var ErrFrameTooLarge = errors.New("socode: frame over 1 MiB")

// FrameReader reads Content-Length framed messages (like LSP). Headers other
// than Content-Length are skipped.
type FrameReader struct {
	r *bufio.Reader
}

// NewFrameReader reads frames from r.
func NewFrameReader(r io.Reader) *FrameReader {
	return &FrameReader{r: bufio.NewReader(r)}
}

// ReadFrame returns the body of the next frame. It returns io.EOF when the
// input ends between frames, and ErrFrameTooLarge for a frame over
// MaxFrameBytes (the connection is then unusable).
func (f *FrameReader) ReadFrame() ([]byte, error) {
	length := -1
	headers := false
	for {
		line, err := f.r.ReadSlice('\n')
		if err != nil {
			if errors.Is(err, io.EOF) {
				if len(line) == 0 && !headers {
					return nil, io.EOF
				}
				return nil, io.ErrUnexpectedEOF
			}
			if errors.Is(err, bufio.ErrBufferFull) {
				return nil, errors.New("socode: frame header line too long")
			}
			return nil, err
		}
		text := strings.TrimRight(string(line), "\r\n")
		if text == "" {
			if !headers {
				continue
			}
			break
		}
		headers = true
		name, value, ok := strings.Cut(text, ":")
		if !ok {
			return nil, fmt.Errorf("socode: bad frame header %q", text)
		}
		if strings.EqualFold(strings.TrimSpace(name), "Content-Length") {
			n, err := strconv.Atoi(strings.TrimSpace(value))
			if err != nil || n < 0 {
				return nil, fmt.Errorf("socode: bad Content-Length %q", strings.TrimSpace(value))
			}
			length = n
		}
	}
	if length < 0 {
		return nil, errors.New("socode: frame without Content-Length")
	}
	if length > MaxFrameBytes {
		return nil, ErrFrameTooLarge
	}
	body := make([]byte, length)
	if _, err := io.ReadFull(f.r, body); err != nil {
		if errors.Is(err, io.EOF) {
			err = io.ErrUnexpectedEOF
		}
		return nil, err
	}
	return body, nil
}

// FrameWriter writes Content-Length framed messages. It is safe for
// concurrent use: each frame is written whole, one at a time.
type FrameWriter struct {
	mu sync.Mutex
	w  io.Writer
}

// NewFrameWriter writes frames to w.
func NewFrameWriter(w io.Writer) *FrameWriter {
	return &FrameWriter{w: w}
}

// WriteFrame writes one frame. A body over MaxFrameBytes is refused with
// ErrFrameTooLarge and nothing is written.
func (f *FrameWriter) WriteFrame(body []byte) error {
	if len(body) > MaxFrameBytes {
		return ErrFrameTooLarge
	}
	var buf bytes.Buffer
	buf.Grow(len(body) + 32)
	fmt.Fprintf(&buf, "Content-Length: %d\r\n\r\n", len(body))
	buf.Write(body)
	f.mu.Lock()
	defer f.mu.Unlock()
	_, err := f.w.Write(buf.Bytes())
	return err
}
