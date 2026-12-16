package agent

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"image"
	"os"
	"os/exec"
	"runtime"
	"strconv"
	"time"

	"github.com/pion/webrtc/v4/pkg/media"
)

const videoFPS = 15

// Capture directly into the encoder. This keeps uncompressed desktop pixels
// out of the Go/WebRTC pipeline and avoids an intermediate JPEG encode/decode.
func source(size image.Point) []string {
	args := []string{"-f", "x11grab"}
	input := os.Getenv("DISPLAY")
	if runtime.GOOS == "windows" {
		args[1] = "gdigrab"
		input = "desktop"
		args = append(args, "-offset_x", "0", "-offset_y", "0")
	}
	return append(args, "-framerate", strconv.Itoa(videoFPS), "-video_size", fmt.Sprintf("%dx%d", size.X, size.Y), "-i", input)
}

// The H.264 encoder emits one access-unit delimiter before each encoded picture.
// Keep all slices, SPS/PPS and the IDR together. Sending individual NAL units
// as frames would advance the RTP timestamp several times for one picture.
var delimiter = []byte{0, 0, 0, 1, 9}

func splitAccessUnits(data []byte, eof bool) (int, []byte, error) {
	if len(data) > 1 {
		if n := bytes.Index(data[1:], delimiter); n >= 0 {
			return n + 1, data[:n+1], nil
		}
	}
	if eof && len(data) > 0 {
		return len(data), data, nil
	}
	return 0, nil, nil
}

func streamVideo(ctx context.Context, input []string, write func(media.Sample) error) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	args := append([]string{"-nostdin", "-hide_banner", "-loglevel", "error"}, input...)
	args = append(args, "-an", "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-pix_fmt", "yuv420p",
		"-c:v", "libx264", "-profile:v", "baseline", "-preset", "ultrafast", "-tune", "zerolatency",
		"-x264-params", "aud=1:repeat-headers=1", "-g", strconv.Itoa(videoFPS),
		"-b:v", "2500k", "-maxrate", "4M", "-bufsize", "1M", "-f", "h264", "pipe:1")
	cmd := exec.CommandContext(ctx, "ffmpeg", args...)
	pipe, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	if err = cmd.Start(); err != nil {
		return fmt.Errorf("start FFmpeg: %w", err)
	}
	scan := bufio.NewScanner(pipe)
	scan.Buffer(make([]byte, 128<<10), 16<<20)
	scan.Split(splitAccessUnits)
	for scan.Scan() {
		if err = write(media.Sample{Data: scan.Bytes(), Duration: time.Second / videoFPS}); err != nil {
			break
		}
	}
	if err == nil {
		err = scan.Err()
	}
	if err != nil {
		cancel()
	}
	wait := cmd.Wait()
	if err != nil {
		return err
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if wait != nil {
		return fmt.Errorf("screen encoder stopped (check display and FFmpeg libx264): %w", wait)
	}
	return errors.New("screen video ended unexpectedly")
}
