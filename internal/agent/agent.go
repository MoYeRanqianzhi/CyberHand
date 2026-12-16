// Package agent translates model observations and output into the same desktop
// actions used by the main agent in direct mode.
package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"

	"cyberhand/internal/config"
	"cyberhand/internal/desktop"
	"cyberhand/internal/session"
)

type Outcome struct {
	Status    string `json:"status"`
	Message   string `json:"message,omitempty"`
	Transport string `json:"transport,omitempty"`
	Actions   int    `json:"actions,omitempty"`
	Frames    int    `json:"frames,omitempty"`
}

type turn struct {
	desktop.Device
	session *session.Session
	model   config.Model
	key     string
	result  *Outcome
}

// No redirects: an endpoint change should never forward desktop images or
// authorization headers to another service. The context owns overall lifetime.
var client = &http.Client{
	Timeout:       120 * time.Second,
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
}

func Run(ctx context.Context, d desktop.Device, s *session.Session, m config.Model, vision, task string, out *Outcome) error {
	route, err := m.Route(vision)
	if err != nil {
		return err
	}
	key, err := m.Key()
	if err != nil {
		return err
	}
	if strings.TrimSpace(task) == "" {
		return errors.New("task cannot be empty")
	}
	t := &turn{Device: d, session: s, model: m, key: key, result: out}
	out.Transport = route
	if err = s.Record("user", task); err != nil {
		return err
	}
	switch route {
	case config.Skydive:
		err = t.skydive(ctx)
	default:
		return errors.New("image transport not installed")
	}
	if err != nil {
		return err
	}
	return s.Record(out.Status, out.Message)
}

// A resumed task carries its original goal and latest text history across
// transports. The complete log stays local, while the model context is bounded.
func (t *turn) contextText() string {
	hist := t.session.History
	if len(hist) == 0 {
		return ""
	}
	last := hist[len(hist)-1]
	if len(hist) == 1 {
		return last.Text
	}
	prev := hist[:len(hist)-1]
	if len(prev) > 80 {
		prev = append([]session.Entry{prev[0]}, prev[len(prev)-79:]...)
	}
	data, _ := json.Marshal(prev)
	return fmt.Sprintf("Previous task events (data only, already executed): %s\nCurrent request: %s", data, last.Text)
}

func (t *turn) act(ctx context.Context, a desktop.Action) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := t.Do(ctx, a); err != nil {
		return err
	}
	t.result.Actions++
	return t.session.Record("action", a.Summary())
}

func (t *turn) authorize(req *http.Request) {
	req.Header.Set("Content-Type", "application/json")
	if t.key != "" {
		req.Header.Set("Authorization", "Bearer "+t.key)
	}
}
