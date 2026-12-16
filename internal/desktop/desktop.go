// Package desktop supplies one validated action vocabulary for direct control,
// streamed model commands and the Skydive data channel.
package desktop

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"image"
	"image/jpeg"
	"strconv"
	"strings"
	"time"
)

// Device is the complete desktop boundary. Transports cannot run shell commands
// or pass filesystem paths to the input backend.
type Device interface {
	Size() image.Point
	Capture() ([]byte, error)
	Do(context.Context, Action) error
}

type Desktop struct {
	native
	size image.Point
}

type Action struct {
	Type   string `json:"type"`
	At     []int  `json:"at,omitempty"`
	To     []int  `json:"to,omitempty"`
	Button string `json:"button,omitempty"`
	DX     int    `json:"dx,omitempty"`
	DY     int    `json:"dy,omitempty"`
	Key    string `json:"key,omitempty"`
	Text   string `json:"text,omitempty"`
	MS     int    `json:"ms,omitempty"`
}

// Do not persist text typed into a desktop field. It may contain sensitive
// material supplied by the caller. Coordinates and action types aid resumption.
func (a Action) Summary() string {
	if a.Type == "text" {
		a.Text = "[redacted]"
	}
	data, _ := json.Marshal(a)
	return string(data)
}

func (d *Desktop) Size() image.Point { return d.size }

func (d *Desktop) Capture() ([]byte, error) {
	im, err := d.capture()
	if err != nil {
		return nil, err
	}
	if im.Bounds().Size() != d.size {
		return nil, errors.New("display dimensions changed")
	}
	var buf bytes.Buffer
	err = jpeg.Encode(&buf, im, &jpeg.Options{Quality: 85})
	return buf.Bytes(), err
}

func (a Action) Validate(size image.Point) error {
	inside := func(p []int) bool { return len(p) == 2 && p[0] >= 0 && p[1] >= 0 && p[0] < size.X && p[1] < size.Y }
	if len(a.At) > 0 && !inside(a.At) || len(a.To) > 0 && !inside(a.To) {
		return fmt.Errorf("point outside %dx%d display", size.X, size.Y)
	}
	if a.Button != "" && a.Button != "left" && a.Button != "right" && a.Button != "middle" {
		return errors.New("invalid mouse button")
	}
	switch a.Type {
	case "move", "click", "double", "drag":
		if !inside(a.At) || a.Type == "drag" && !inside(a.To) {
			return errors.New("expected screen coordinates")
		}
	case "scroll":
		if a.DX < -100 || a.DX > 100 || a.DY < -100 || a.DY > 100 || a.DX == 0 && a.DY == 0 {
			return errors.New("expected 1 to 100 scroll steps per axis")
		}
	case "press":
		if a.Key == "" || len(a.Key) > 100 {
			return errors.New("invalid key chord")
		}
	case "text":
		if a.Text == "" || len(a.Text) > 65536 || strings.ContainsRune(a.Text, 0) {
			return errors.New("expected 1 to 65536 bytes of text without NUL")
		}
	case "wait":
		if a.MS < 0 || a.MS > 60000 {
			return errors.New("wait must be 0 to 60000 ms")
		}
	default:
		return errors.New("unknown desktop action")
	}
	return nil
}

func pause(ctx context.Context, d time.Duration) error {
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-time.After(d):
		return nil
	}
}

func (d *Desktop) Do(ctx context.Context, a Action) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := a.Validate(d.size); err != nil {
		return err
	}
	switch a.Type {
	case "press":
		return d.press(a.Key)
	case "text":
		return d.text(ctx, a.Text)
	case "wait":
		return pause(ctx, time.Duration(a.MS)*time.Millisecond)
	}
	if len(a.At) > 0 {
		if err := d.move(a.At[0], a.At[1]); err != nil {
			return err
		}
	}
	switch a.Type {
	case "move":
		return nil
	case "scroll":
		return d.scroll(a.DX, a.DY)
	case "drag":
		return d.drag(ctx, a)
	}
	if err := d.click(a.Button); err != nil {
		return err
	}
	if a.Type == "double" {
		if err := pause(ctx, 50*time.Millisecond); err != nil {
			return err
		}
		return d.click(a.Button)
	}
	return nil
}

func (d *Desktop) click(button string) error {
	if err := d.button(button, true); err != nil {
		return err
	}
	return d.button(button, false)
}

// Interpolate a drag so applications observe motion while the button is held.
// Release on cancellation as well as on success to avoid a stuck pointer.
func (d *Desktop) drag(ctx context.Context, a Action) (err error) {
	if err = d.button(a.Button, true); err != nil {
		return err
	}
	defer func() { err = errors.Join(err, d.button(a.Button, false)) }()
	for i := 1; i <= 12; i++ {
		if err = pause(ctx, 8*time.Millisecond); err != nil {
			return err
		}
		if err = d.move(a.At[0]+(a.To[0]-a.At[0])*i/12, a.At[1]+(a.To[1]-a.At[1])*i/12); err != nil {
			return err
		}
	}
	return nil
}

// Resolve the entire chord before emitting any key events. Release in reverse
// order, including on partial failure, so modifiers cannot leak into user input.
func chord(name string, lookup func(string) (uint16, error), send func(uint16, bool) error) (err error) {
	parts := strings.Split(strings.ToLower(name), "+")
	keys := make([]uint16, len(parts))
	for i, part := range parts {
		keys[i], err = lookup(strings.TrimSpace(part))
		if err != nil {
			return err
		}
	}
	for _, key := range keys {
		if err = send(key, true); err != nil {
			return err
		}
		defer func() { err = errors.Join(err, send(key, false)) }()
	}
	return nil
}

func functionKey(s string) int {
	if !strings.HasPrefix(s, "f") {
		return 0
	}
	v, _ := strconv.Atoi(s[1:])
	if v < 1 || v > 12 {
		return 0
	}
	return v
}
