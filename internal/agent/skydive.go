package agent

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"runtime"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/pion/webrtc/v4"
	"github.com/pion/webrtc/v4/pkg/media"
)

type answer struct {
	Session struct {
		ID string `json:"id"`
	} `json:"session"`
	Transport struct {
		Type string `json:"type"`
		SDP  string `json:"sdp"`
	} `json:"transport"`
}

func (t *turn) negotiate(ctx context.Context, pc *webrtc.PeerConnection) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 25*time.Second)
	defer cancel()
	offer, err := pc.CreateOffer(nil)
	if err != nil {
		return "", err
	}
	gathered := webrtc.GatheringCompletePromise(pc)
	if err = pc.SetLocalDescription(offer); err != nil {
		return "", err
	}
	select {
	case <-ctx.Done():
		return "", ctx.Err()
	case <-gathered:
	}
	// The screen is send-only. No webcam, microphone, or saved account data is
	// acquired. Credentials come solely from the selected model profile.
	body, _ := json.Marshal(map[string]any{
		"session": map[string]any{"type": "skydive", "model": t.model.Model, "computer": map[string]any{
			"platform": runtime.GOOS, "command_extensions": []string{"hangup"}, "inspect": true,
		}},
		"transport": map[string]any{"type": "webrtc", "dcid": 0, "sdp": pc.LocalDescription().SDP},
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, t.model.SkydiveURL, bytes.NewReader(body))
	if err != nil {
		return "", err
	}
	t.authorize(req)
	resp, err := client.Do(req)
	if err != nil {
		return "", fmt.Errorf("Skydive signaling: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return "", fmt.Errorf("Skydive signaling returned HTTP %d", resp.StatusCode)
	}
	var a answer
	err = json.NewDecoder(io.LimitReader(resp.Body, 2<<20)).Decode(&a)
	if err != nil || a.Session.ID == "" || a.Transport.Type != "answer" || a.Transport.SDP == "" {
		return "", errors.New("invalid Skydive signaling answer")
	}
	if err = pc.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: a.Transport.SDP}); err != nil {
		return "", errors.New("Skydive SDP negotiation failed")
	}
	return a.Session.ID, nil
}

func send(dc *webrtc.DataChannel, kind string, fields map[string]any) error {
	fields["type"] = kind
	fields["event_id"] = uuid.NewString()
	data, err := json.Marshal(fields)
	if err != nil {
		return err
	}
	if len(data) > 65536 {
		return errors.New("Skydive event exceeds 64 KiB")
	}
	return dc.SendText(string(data))
}

func (t *turn) skydive(ctx context.Context) error {
	return t.rtc(ctx, source(t.Size()))
}

func (t *turn) rtc(parent context.Context, input []string) error {
	ctx, cancel := context.WithCancelCause(parent)
	defer cancel(nil)
	pc, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		return err
	}
	defer pc.Close()
	track, err := webrtc.NewTrackLocalStaticSample(webrtc.RTPCodecCapability{
		MimeType: webrtc.MimeTypeH264, ClockRate: 90000,
		SDPFmtpLine: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
	}, "screen", "skydive")
	if err != nil {
		return err
	}
	tr, err := pc.AddTransceiverFromTrack(track, webrtc.RTPTransceiverInit{Direction: webrtc.RTPTransceiverDirectionSendonly})
	if err != nil {
		return err
	}
	// Restrict the offer to the codec the encoder actually produces.
	var codecs []webrtc.RTPCodecParameters
	for _, codec := range tr.Sender().GetParameters().Codecs {
		if codec.MimeType == webrtc.MimeTypeH264 && codec.SDPFmtpLine == track.Codec().SDPFmtpLine {
			codecs = append(codecs, codec)
		}
	}
	if len(codecs) == 0 {
		return errors.New("WebRTC has no compatible H.264 encoder profile")
	}
	if err = tr.SetCodecPreferences(codecs); err != nil {
		return err
	}
	go func() {
		// Reading RTCP is required for Pion's interceptors to handle feedback.
		buf := make([]byte, 1500)
		for {
			if _, _, err := tr.Sender().Read(buf); err != nil {
				return
			}
		}
	}()
	id, ordered, negotiated := uint16(0), true, true
	dc, err := pc.CreateDataChannel("", &webrtc.DataChannelInit{ID: &id, Ordered: &ordered, Negotiated: &negotiated})
	if err != nil {
		return err
	}
	events := make(chan []byte, 64)
	dc.OnMessage(func(m webrtc.DataChannelMessage) {
		if len(m.Data) > 65536 {
			cancel(errors.New("oversized Skydive event"))
			return
		}
		select {
		case events <- m.Data:
		default:
			cancel(errors.New("Skydive command queue overflow"))
		}
	})
	dc.OnClose(func() { cancel(errors.New("Skydive command channel closed")) })
	pc.OnConnectionStateChange(func(s webrtc.PeerConnectionState) {
		if s == webrtc.PeerConnectionStateFailed || s == webrtc.PeerConnectionStateDisconnected {
			cancel(errors.New("Skydive connection lost"))
		}
	})
	remote, err := t.negotiate(ctx, pc)
	if err != nil {
		return err
	}
	startup := time.NewTimer(25 * time.Second)
	defer startup.Stop()
	var frames atomic.Int64
	var started bool
	videoDone := make(chan struct{})
	defer func() {
		cancel(nil)
		if started {
			<-videoDone
		}
		t.result.Frames = int(frames.Load())
	}()
	commands := commandState{seen: make(map[string]commandResult)}
	for {
		select {
		case <-ctx.Done():
			return context.Cause(ctx)
		case <-startup.C:
			return errors.New("Skydive session did not become ready")
		case raw := <-events:
			var event serverEvent
			if json.Unmarshal(raw, &event) != nil {
				return errors.New("malformed Skydive event")
			}
			switch event.Type {
			case "session.created":
				if started || event.Session.ID != remote {
					return errors.New("unexpected Skydive session ID")
				}
				startup.Stop()
				started = true
				go func() {
					defer close(videoDone)
					cancel(streamVideo(ctx, input, func(sample media.Sample) error {
						if err := track.WriteSample(sample); err != nil {
							return err
						}
						frames.Add(1)
						return nil
					}))
				}()
				if err = send(dc, "input.text.append", map[string]any{"source": "typed", "submission_id": uuid.NewString(), "text": t.contextText()}); err != nil {
					return err
				}
			case "computer.commands":
				if !started {
					return errors.New("commands arrived before session creation")
				}
				results, err := commands.apply(ctx, t, event.Updates)
				if err != nil {
					return err
				}
				if len(results) > 0 {
					if err = send(dc, "computer.command.results", map[string]any{"results": results}); err != nil {
						return err
					}
				}
				if t.result.Status != "" {
					return nil
				}
			case "computer.safety.started":
				commands.paused = true
			case "computer.safety.finished":
				if event.Outcome != "allowed" {
					return errors.New("desktop action was not approved")
				}
				commands.paused = false
			case "error", "session.closed":
				return errors.New("Skydive session ended before task completion")
			}
		}
	}
}
