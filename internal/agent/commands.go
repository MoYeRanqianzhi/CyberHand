package agent

import (
	"context"
	"encoding/json"
	"errors"
	"image"
	"math"
	"runtime"
	"strings"

	"cyberhand/internal/desktop"
)

type serverEvent struct {
	Type    string `json:"type"`
	Session struct {
		ID string `json:"id"`
	} `json:"session"`
	Outcome string   `json:"outcome"`
	Updates []update `json:"updates"`
}
type update struct {
	ID        string   `json:"id"`
	CommandID string   `json:"command_id"`
	Op        string   `json:"op"`
	Command   *command `json:"command"`
}

type command struct {
	Type                                      string `json:"type"`
	X, Y                                      *float64
	At, From, To                              json.RawMessage
	Button, Key, Character, Name, Text, Title string
	MS                                        int
	DX, DY                                    float64
	Absolute, Relative                        bool
}
type commandResult struct {
	ID     string         `json:"command_id"`
	Status string         `json:"status"`
	Code   string         `json:"code,omitempty"`
	Output map[string]any `json:"output,omitempty"`
}
type commandState struct {
	seen   map[string]commandResult
	paused bool
}

// Skydive emits point objects as well as pairs. Use pointer-valued fields so
// omitted coordinates never become a valid click at the origin.
func location(raw json.RawMessage, x, y *float64, size image.Point, absolute bool) ([]int, error) {
	if len(raw) > 0 {
		if raw[0] == '[' {
			var pair []*float64
			if json.Unmarshal(raw, &pair) != nil || len(pair) != 2 {
				return nil, errors.New("invalid point")
			}
			x, y = pair[0], pair[1]
		} else {
			var p struct{ X, Y *float64 }
			if json.Unmarshal(raw, &p) != nil {
				return nil, errors.New("invalid point")
			}
			x, y = p.X, p.Y
		}
	}
	if x == nil || y == nil {
		return nil, errors.New("incomplete screen position")
	}
	a, b := *x, *y
	if !absolute && a >= 0 && b >= 0 && a <= 1 && b <= 1 {
		a *= float64(size.X - 1)
		b *= float64(size.Y - 1)
	}
	if a < 0 || b < 0 || a >= float64(size.X) || b >= float64(size.Y) {
		return nil, errors.New("invalid screen position")
	}
	return []int{int(math.Round(a)), int(math.Round(b))}, nil
}

func (c command) action(size image.Point) (desktop.Action, error) {
	a := desktop.Action{Type: strings.TrimPrefix(c.Type, "computer."), Key: c.Key, Text: c.Text, Button: c.Button, MS: c.MS}
	if c.Relative {
		return a, errors.New("relative movement needs direct control")
	}
	var err error
	switch a.Type {
	case "move", "click":
		a.At, err = location(c.At, c.X, c.Y, size, c.Absolute)
	case "drag":
		a.At, err = location(c.From, c.X, c.Y, size, c.Absolute)
		if err == nil {
			a.To, err = location(c.To, nil, nil, size, c.Absolute)
		}
	case "scroll":
		if len(c.At) > 0 || c.X != nil || c.Y != nil {
			a.At, err = location(c.At, c.X, c.Y, size, c.Absolute)
		}
		a.DX, a.DY = int(math.Round(c.DX)), int(math.Round(c.DY))
	case "sleep":
		a.Type = "wait"
	case "hotkey", "press":
		a.Type = "press"
		if a.Key == "" {
			a.Key = c.Name
		}
		if a.Key == "" {
			a.Key = c.Character
		}
	}
	if err != nil {
		return a, err
	}
	return a, a.Validate(size)
}

func (state *commandState) apply(ctx context.Context, t *turn, updates []update) ([]commandResult, error) {
	if state.paused {
		return nil, errors.New("desktop control is paused for review")
	}
	// Validate the complete envelope before executing. In particular a malformed
	// later ready event must not leave half a batch of side effects.
	for i, u := range updates {
		if u.ID == "" {
			u.ID = u.CommandID
			updates[i].ID = u.ID
		}
		if u.ID == "" || len(u.ID) > 256 || u.CommandID != "" && u.CommandID != u.ID {
			return nil, errors.New("invalid command ID")
		}
		switch u.Op {
		case "ready":
			if u.Command == nil || u.Command.Type == "" {
				return nil, errors.New("missing ready command")
			}
		case "begin", "delta", "cancelled":
		default:
			return nil, errors.New("unknown command update")
		}
	}
	var results []commandResult
	for _, u := range updates {
		if u.Op == "cancelled" {
			if _, seen := state.seen[u.ID]; !seen {
				state.seen[u.ID] = commandResult{ID: u.ID, Status: "failed", Code: "cancelled"}
			}
			continue
		}
		if u.Op != "ready" {
			continue
		}
		if saved, ok := state.seen[u.ID]; ok {
			results = append(results, saved)
			continue
		}
		c := u.Command
		r := commandResult{ID: u.ID, Status: "succeeded"}
		switch strings.TrimPrefix(c.Type, "computer.") {
		case "inspect":
			size := t.Size()
			r.Output = map[string]any{"width": size.X, "height": size.Y, "os": runtime.GOOS}
		case "stop", "task.finish", "hangup":
			t.result.Status = "done"
			t.result.Message = c.Text
			if c.Text == "" {
				t.result.Message = c.Title
			}
		case "confirm":
			r.Status, r.Code = "failed", "needs_confirmation"
			t.result.Status, t.result.Message = "handoff", "The desktop task requires confirmation."
		case "task.activate", "task.dismiss":
			// Task metadata is advisory. The local task ID stays stable across a handoff.
		default:
			a, err := c.action(t.Size())
			if err != nil {
				r.Status, r.Code = "failed", "unsupported_action"
				t.result.Status, t.result.Message = "handoff", "The model requested an unsupported desktop action."
			} else if err = t.act(ctx, a); err != nil {
				// A partially injected action cannot be retried automatically.
				return nil, err
			}
		}
		state.seen[u.ID] = r
		results = append(results, r)
		if t.result.Status != "" {
			break
		}
	}
	return results, nil
}
