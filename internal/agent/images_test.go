package agent

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"cyberhand/internal/config"
	"cyberhand/internal/desktop"
	"github.com/coder/websocket"
	"github.com/coder/websocket/wsjson"
)

func response(w http.ResponseWriter, text string) {
	json.NewEncoder(w).Encode(map[string]any{"choices": []any{map[string]any{"message": map[string]string{"content": text}, "finish_reason": "stop"}}})
}

func TestImagePolicies(t *testing.T) {
	for _, mode := range []string{config.Single, config.OnDemand, config.Continuous} {
		t.Run(mode, func(t *testing.T) {
			run, r := newTurn(t)
			run.model.SupportsSkydive = false
			var counts []int
			var lock sync.Mutex
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
				lock.Lock()
				defer lock.Unlock()
				data, _ := io.ReadAll(req.Body)
				s := string(data)
				counts = append(counts, strings.Count(s, "data:image/jpeg;base64,"))
				if (mode == config.OnDemand) != strings.Contains(s, `"tools"`) {
					t.Error("wrong tools")
				}
				switch len(counts) {
				case 1:
					if mode == config.OnDemand {
						w.Header().Set("Content-Type", "text/event-stream")
						fmt.Fprint(w, `data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call1","type":"function","function":{"name":"screenshot","arguments":"{"}}]}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls"}]}

data: [DONE]

`)
						return
					}
					if mode == config.Continuous {
						time.Sleep(480 * time.Millisecond)
					}
					response(w, "{\"type\":\"click\",\"at\":[3,4]}\n{\"type\":\"press\",\"key\":\"enter\"}")
				case 2:
					if mode == config.OnDemand {
						if !strings.Contains(s, `"tool_call_id":"call1"`) {
							t.Error("tool response missing")
						}
						response(w, "{\"type\":\"click\",\"at\":[3,4]}\n{\"type\":\"press\",\"key\":\"enter\"}")
					} else {
						response(w, `{"type":"done","text":"ok"}`)
					}
				case 3:
					response(w, `{"type":"done","text":"ok"}`)
				default:
					http.Error(w, "extra inference", 500)
				}
			}))
			defer server.Close()
			run.model.ImageURL = server.URL
			ctx, cancel := context.WithTimeout(t.Context(), 6*time.Second)
			defer cancel()
			if err := Run(ctx, r, run.session, run.model, mode, "finish", run.result); err != nil {
				t.Fatal(err)
			}
			lock.Lock()
			defer lock.Unlock()
			expected := []int{1, 1}
			if mode == config.OnDemand {
				expected = []int{0, 1, 0}
			}
			if !reflect.DeepEqual(counts, expected) || run.result.Actions != 2 || run.result.Status != "done" {
				t.Fatal(counts, run.result)
			}
			if mode == config.Single && r.shots != 2 || mode == config.OnDemand && r.shots != 1 || mode == config.Continuous && r.shots < 3 {
				t.Fatal("wrong capture count", r.shots)
			}
			t.Logf("images per request %v, actions %d, captured %d", counts, len(r.actions), r.shots)
		})
	}
}

type notifyDevice struct {
	*recorder
	acted chan struct{}
}

func (d *notifyDevice) Do(ctx context.Context, a desktop.Action) error {
	err := d.recorder.Do(ctx, a)
	close(d.acted)
	return err
}

func TestStreamingActionBeforeResponseEnds(t *testing.T) {
	run, r := newTurn(t)
	d := &notifyDevice{r, make(chan struct{})}
	run.Device = d
	run.result.Transport = config.Single
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		emit := func(text string) {
			payload, _ := json.Marshal(map[string]any{"choices": []any{map[string]any{"delta": map[string]string{"content": text}}}})
			fmt.Fprintf(w, "data: %s\n\n", payload)
			w.(http.Flusher).Flush()
		}
		emit(`{"type":"click","at":[`)
		emit("10,20]}\n")
		select {
		case <-d.acted:
		case <-time.After(3 * time.Second):
			t.Error("command waited for end of response")
		}
		emit(`{"type":"done","text":"passed"}`)
		fmt.Fprint(w, "data: [DONE]\n\n")
	}))
	defer server.Close()
	run.model.ImageURL = server.URL
	if err := run.images(t.Context()); err != nil || run.result.Message != "passed" {
		t.Fatal(err, run.result)
	}
}

func TestInterruptedReplyDoesNotReplay(t *testing.T) {
	run, r := newTurn(t)
	run.result.Transport = config.Single
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		fmt.Fprintln(w, `data: {"choices":[{"delta":{"content":"{\"type\":\"click\",\"at\":[4,5]}\n{\"type\":\"press\""}}]}`)
	}))
	defer server.Close()
	run.model.ImageURL = server.URL
	if err := run.images(t.Context()); err == nil || len(r.actions) != 1 || r.shots != 1 {
		t.Fatal("stream failure", err, r)
	}
}

// The first response stays open until a second JPEG arrives. This catches an
// implementation that only sends one picture at an inference boundary.
func TestJPEGWebSocket(t *testing.T) {
	run, r := newTurn(t)
	ctx, cancel := context.WithTimeout(t.Context(), 8*time.Second)
	defer cancel()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		c, err := websocket.Accept(w, req, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer c.CloseNow()
		c.SetReadLimit(2 << 20)
		frames, requests := 0, 0
		for {
			_, body, err := c.Read(ctx)
			if err != nil {
				return
			}
			s := string(body)
			if strings.Contains(s, "input_image") {
				frames++
			}
			if strings.Contains(s, "response.create") {
				requests++
			}
			if frames >= 2 && requests == 1 {
				wsjson.Write(ctx, c, map[string]string{"type": "response.output_text.delta", "delta": `{"type":"done","text":"saw frames"}`})
				wsjson.Write(ctx, c, map[string]any{"type": "response.done", "response": map[string]string{"status": "completed"}})
				_, _, _ = c.Read(ctx)
				return
			}
		}
	}))
	defer server.Close()
	run.model.SupportsSkydive = false
	run.model.JPEGStreamURL = "ws" + strings.TrimPrefix(server.URL, "http")
	if err := Run(ctx, r, run.session, run.model, config.Continuous, "watch", run.result); err != nil {
		t.Fatal(err)
	}
	if run.result.Frames < 2 || run.result.Message != "saw frames" {
		t.Fatal(run.result)
	}
}
