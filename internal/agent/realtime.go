package agent

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"time"

	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
)

// A Realtime endpoint can accept JPEG messages while a response is running.
// Keep observation transmission independent of keyboard waits and of the model
// response clock. Only one response at a time owns the desktop.
func (t *turn) liveJPEG(parent context.Context) error {
	ctx, cancel := context.WithCancelCause(parent)
	defer cancel(nil)
	header := http.Header{}
	if t.key != "" {
		header.Set("Authorization", "Bearer "+t.key)
	}
	dial, stopDial := context.WithTimeout(ctx, 20*time.Second)
	conn, _, err := websocket.Dial(dial, t.model.JPEGStreamURL+"?model="+url.QueryEscape(t.model.Model),
		&websocket.DialOptions{HTTPHeader: header, HTTPClient: &http.Client{CheckRedirect: client.CheckRedirect}})
	stopDial()
	if err != nil {
		return fmt.Errorf("JPEG WebSocket: %w", err)
	}
	defer conn.CloseNow()
	conn.SetReadLimit(2 << 20)
	write := func(msg any) error {
		deadline, stop := context.WithTimeout(ctx, 15*time.Second)
		defer stop()
		return wsjson.Write(deadline, conn, msg)
	}
	if err = write(map[string]any{"type": "session.update", "session": map[string]any{
		"type": "realtime", "output_modalities": []string{"text"}, "instructions": t.guide(),
	}}); err != nil {
		return err
	}
	if err = write(messageItem("", "input_text", "text", t.contextText())); err != nil {
		return err
	}
	frames, stop := t.latest(ctx)
	defer stop()
	request := make(chan time.Time, 1)
	request <- time.Time{}
	sent := make(chan int, 1)
	defer func() { cancel(nil); t.result.Frames = <-sent }()
	go func() {
		n := 0
		defer func() { sent <- n }()
		var lastID string
		var after time.Time
		want := false
		for {
			select {
			case <-ctx.Done():
				return
			case f := <-frames:
				if f.err != nil {
					cancel(f.err)
					return
				}
				select {
				case after = <-request:
					want = true
				default:
				}
				id := fmt.Sprintf("frame_%d", n+1)
				if err := write(messageItem(id, "input_image", "image_url", imageURL(f.data))); err != nil {
					cancel(err)
					return
				}
				n++
				// A persistent conversation otherwise retains every full desktop image.
				if lastID != "" {
					if err := write(map[string]any{"type": "conversation.item.delete", "item_id": lastID}); err != nil {
						cancel(err)
						return
					}
				}
				lastID = id
				if want && !f.start.Before(after) {
					if err := write(map[string]any{"type": "response.create"}); err != nil {
						cancel(err)
						return
					}
					want = false
				}
			}
		}
	}()
	r := reply{turn: t}
	for {
		var event struct {
			Type, Delta string
			Response    struct{ Status string }
		}
		if err = wsjson.Read(ctx, conn, &event); err != nil {
			if ctx.Err() != nil {
				return context.Cause(ctx)
			}
			return errors.New("JPEG WebSocket closed before completion")
		}
		switch event.Type {
		case "response.output_text.delta":
			if err = r.feed(ctx, event.Delta, false); err != nil {
				return err
			}
		case "response.done":
			if event.Response.Status != "completed" {
				return errors.New("JPEG model response interrupted")
			}
			if err = r.finish(ctx); err != nil {
				return err
			}
			if t.result.Status != "" {
				return nil
			}
			r = reply{turn: t}
			select {
			case request <- time.Now():
			default:
				return errors.New("unexpected concurrent JPEG response")
			}
		case "error":
			return errors.New("JPEG provider rejected a realtime event")
		}
	}
}

func messageItem(id, kind, field, value string) map[string]any {
	item := map[string]any{"type": "message", "role": "user", "content": []any{map[string]string{"type": kind, field: value}}}
	if id != "" {
		item["id"] = id
	}
	return map[string]any{"type": "conversation.item.create", "item": item}
}
