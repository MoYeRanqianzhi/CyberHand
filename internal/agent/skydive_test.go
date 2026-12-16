package agent

import (
	"context"
	"encoding/json"
	"fmt"
	"image"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	"cyberhand/internal/config"
	"cyberhand/internal/desktop"
	"cyberhand/internal/session"

	"github.com/pion/webrtc/v4"
)

type recorder struct {
	actions []desktop.Action
	shots   int
}

func (r *recorder) Size() image.Point { return image.Pt(640, 480) }
func (r *recorder) Do(ctx context.Context, a desktop.Action) error {
	if err := a.Validate(r.Size()); err != nil {
		return err
	}
	r.actions = append(r.actions, a)
	return ctx.Err()
}
func (r *recorder) Capture() ([]byte, error) {
	r.shots++
	return []byte{0xff, 0xd8, byte(r.shots), 0xff, 0xd9}, nil
}

func newTurn(t *testing.T) (*turn, *recorder) {
	t.Helper()
	s, err := session.Open(t.Context(), t.TempDir(), session.Selector{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.Close() })
	if err = s.Record("user", "test request"); err != nil {
		t.Fatal(err)
	}
	r := &recorder{}
	return &turn{Device: r, session: s, model: config.Model{Model: "gpt-6.1-terra", SupportsSkydive: true}, result: &Outcome{}}, r
}

func TestCommandBoundaries(t *testing.T) {
	run, r := newTurn(t)
	state := commandState{seen: make(map[string]commandResult)}
	u := update{CommandID: "c", Op: "ready", Command: &command{Type: "computer.click", At: json.RawMessage(`{"x":0.5,"y":0.25}`)}}
	if _, err := state.apply(t.Context(), run, []update{u, {ID: "x", Op: "ready"}}); err == nil || len(r.actions) != 0 {
		t.Fatal("partial batch executed")
	}
	for _, op := range []string{"begin", "delta", "ready", "ready"} {
		u.Op = op
		results, err := state.apply(t.Context(), run, []update{u})
		if err != nil {
			t.Fatal(err)
		}
		if op == "ready" && len(results) != 1 {
			t.Fatal("missing reply")
		}
	}
	if len(r.actions) != 1 || r.actions[0].At[0] != 320 || r.actions[0].At[1] != 120 {
		t.Fatal(r.actions)
	}
	u.CommandID = "b"
	if _, err := state.apply(t.Context(), run, []update{{ID: "b", Op: "cancelled"}, u}); err != nil || len(r.actions) != 1 {
		t.Fatal("cancelled action executed")
	}
	state.paused = true
	if _, err := state.apply(t.Context(), run, []update{u}); err == nil {
		t.Fatal("executed while paused")
	}
}

// Use a real SDP exchange, DTLS/SRTP, SCTP and H.264 encoder. The peer sends a
// desktop command only after receiving two complete video frames. No external
// service or account is involved, and desktop input is recorded in memory.
func TestSkydiveLoopback(t *testing.T) {
	if _, err := exec.LookPath("ffmpeg"); err != nil {
		t.Skip("FFmpeg required for media integration")
	}
	run, r := newTurn(t)
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Second)
	defer cancel()
	pc, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	defer pc.Close()
	id, yes := uint16(0), true
	dc, err := pc.CreateDataChannel("", &webrtc.DataChannelInit{ID: &id, Ordered: &yes, Negotiated: &yes})
	if err != nil {
		t.Fatal(err)
	}
	dc.OnOpen(func() { _ = dc.SendText(`{"type":"session.created","session":{"id":"test"}}`) })
	messages := make(chan []byte, 8)
	dc.OnMessage(func(m webrtc.DataChannelMessage) {
		select {
		case messages <- m.Data:
		case <-ctx.Done():
		}
	})
	video := make(chan string, 1)
	pc.OnTrack(func(tr *webrtc.TrackRemote, _ *webrtc.RTPReceiver) {
		count := 0
		for {
			p, _, err := tr.ReadRTP()
			if err != nil {
				return
			}
			if p.Marker && len(p.Payload) > 0 {
				count++
			}
			if count == 2 {
				video <- tr.Codec().MimeType
				return
			}
		}
	})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		var offer struct {
			Session   struct{ Type, Model string }
			Transport struct {
				Type, SDP string
				DCID      *int
			}
		}
		if json.NewDecoder(req.Body).Decode(&offer) != nil || offer.Session.Type != "skydive" || offer.Session.Model != run.model.Model || offer.Transport.DCID == nil || *offer.Transport.DCID != 0 {
			http.Error(w, "bad offer", 400)
			return
		}
		if err := pc.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeOffer, SDP: offer.Transport.SDP}); err != nil {
			http.Error(w, "bad SDP", 400)
			return
		}
		a, err := pc.CreateAnswer(nil)
		if err != nil {
			http.Error(w, "bad answer", 500)
			return
		}
		gathered := webrtc.GatheringCompletePromise(pc)
		if err = pc.SetLocalDescription(a); err != nil {
			http.Error(w, "offer", 500)
			return
		}
		select {
		case <-gathered:
		case <-ctx.Done():
			return
		}
		json.NewEncoder(w).Encode(map[string]any{"session": map[string]string{"id": "test"}, "transport": pc.LocalDescription()})
	}))
	defer server.Close()
	run.model.SkydiveURL = server.URL
	input := []string{"-re", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=15"}
	if os.Getenv("CYBERHAND_TEST_DESKTOP") == "1" {
		d, err := desktop.Open()
		if err != nil {
			t.Fatal(err)
		}
		defer d.Close()
		input = source(d.Size())
	}
	done := make(chan error, 1)
	go func() { done <- run.rtc(ctx, input) }()
	receive := func() string {
		t.Helper()
		select {
		case msg := <-messages:
			return string(msg)
		case err := <-done:
			t.Fatal("early exit", err)
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
		return ""
	}
	if msg := receive(); !strings.Contains(msg, "test request") || !strings.Contains(msg, "input.text.append") {
		t.Fatal(msg)
	}
	select {
	case codec := <-video:
		if codec != "video/H264" {
			t.Fatal(codec)
		}
	case err := <-done:
		t.Fatal("media failed", err)
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	for i := 0; i < 2; i++ {
		if err := dc.SendText(`{"type":"computer.commands","updates":[{"command_id":"a","op":"ready","command":{"type":"computer.click","x":40,"y":50}}]}`); err != nil {
			t.Fatal(err)
		}
		if msg := receive(); !strings.Contains(msg, "succeeded") || !strings.Contains(msg, "computer.command.results") {
			t.Fatal(msg)
		}
	}
	if err := dc.SendText(`{"type":"computer.commands","updates":[{"id":"end","op":"ready","command":{"type":"computer.task.finish","text":"complete"}}]}`); err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if len(r.actions) != 1 || run.result.Status != "done" || run.result.Frames < 2 {
		t.Fatal(fmt.Sprint(run.result), r.actions)
	}
	t.Logf("received H.264, sent %d frames, duplicate action executed once", run.result.Frames)
}
