// CyberHand is a JSON-speaking computer-use CLI. Diagnostics never share stdout
// with the one result object consumed by an external agent.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"

	"cyberhand/internal/agent"
	"cyberhand/internal/config"
	"cyberhand/internal/desktop"
	"cyberhand/internal/session"
)

const usage = `CyberHand
  cyberhand run [--model PROFILE] [--vision continuous|single|on-demand]
                [--session ID | --continue] "TASK"
  cyberhand direct [--session ID | --continue] ACTION [ARGS...]

Actions use screen pixels, with positive scroll deltas going right/down.
  screenshot [new.jpg]      move X Y                 click X Y [left|right|middle]
  double X Y                drag X Y TO_X TO_Y       scroll DX DY
  press CTRL+L              text "hello"             wait MS

Without a selector each invocation creates a task. CYBERHAND_SESSION supplies
an explicit task ID when no selector is passed. JSON goes to stdout.`

type result struct {
	agent.Outcome
	Session string `json:"session,omitempty"`
	Error   string `json:"error,omitempty"`
	Width   int    `json:"width,omitempty"`
	Height  int    `json:"height,omitempty"`
	Image   []byte `json:"jpeg_base64,omitempty"`
	Path    string `json:"path,omitempty"`
}

func main() {
	if len(os.Args) == 1 || os.Args[1] == "--help" || os.Args[1] == "help" {
		fmt.Println(usage)
		return
	}
	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	var out result
	err := execute(ctx, os.Args[1:], &out)
	cancel()
	if err != nil {
		out.Status = "error"
		out.Error = err.Error()
	}
	if json.NewEncoder(os.Stdout).Encode(out) != nil || err != nil {
		os.Exit(1)
	}
}

func execute(ctx context.Context, args []string, out *result) (err error) {
	if len(args) == 0 || args[0] != "direct" && args[0] != "run" {
		return errors.New("expected run or direct; see cyberhand --help")
	}
	flags := flag.NewFlagSet(args[0], flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	sel := session.Selector{EnvID: os.Getenv("CYBERHAND_SESSION"), Caller: session.Caller(os.Getenv)}
	flags.StringVar(&sel.ID, "session", "", "CyberHand task ID")
	flags.BoolVar(&sel.Continue, "continue", false, "resume most recent task")
	var profile, vision string
	if args[0] == "run" {
		flags.StringVar(&profile, "model", "", "configured model profile")
		flags.StringVar(&vision, "vision", config.Continuous, "observation policy")
	}
	if err = flags.Parse(args[1:]); err != nil {
		return err
	}
	if flags.NArg() == 0 {
		return errors.New("missing action or task")
	}
	home, err := config.Home()
	if err != nil {
		return err
	}
	var a desktop.Action
	var path string
	var m config.Model
	if args[0] == "direct" {
		a, path, err = parseDirect(flags.Args())
	} else {
		m, err = config.Load(home, profile)
		if err == nil {
			_, err = m.Route(vision)
		}
	}
	if err != nil {
		return err
	}
	d, err := desktop.Open()
	if err != nil {
		return err
	}
	defer d.Close()
	out.Width, out.Height = d.Size().X, d.Size().Y
	s, err := session.Open(ctx, home, sel)
	if err != nil {
		return err
	}
	out.Session = s.ID
	defer func() { err = errors.Join(err, s.Close()) }()
	if args[0] == "run" {
		fmt.Fprintln(os.Stderr, "session", s.ID)
		return agent.Run(ctx, d, s, m, vision, strings.Join(flags.Args(), " "), &out.Outcome)
	}
	if a.Type == "screenshot" {
		err = takeScreenshot(d, path, out)
	} else {
		err = d.Do(ctx, a)
	}
	if err != nil {
		return err
	}
	out.Status = "ok"
	return s.Record("direct", a.Summary())
}

// The file option is only exposed to a local CLI caller. Model actions never
// choose an output path, and a screenshot cannot overwrite a preexisting file.
func takeScreenshot(d desktop.Device, path string, out *result) error {
	data, err := d.Capture()
	if err != nil {
		return err
	}
	if path == "" {
		out.Image = data
		return nil
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	_, err = f.Write(data)
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	out.Path = path
	return nil
}

func parseDirect(args []string) (desktop.Action, string, error) {
	a := desktop.Action{Type: args[0]}
	p := args[1:]
	invalid := errors.New("invalid action or arguments; see cyberhand --help")
	switch a.Type {
	case "screenshot":
		if len(p) == 0 {
			return a, "", nil
		}
		if len(p) == 1 && p[0] != "" {
			return a, p[0], nil
		}
		return a, "", invalid
	case "press", "text":
		if len(p) != 1 {
			return a, "", invalid
		}
		if a.Type == "press" {
			a.Key = p[0]
		} else {
			a.Text = p[0]
		}
		return a, "", nil
	case "click":
		if len(p) == 3 {
			a.Button = p[2]
			p = p[:2]
		}
	}
	n := map[string]int{"move": 2, "click": 2, "double": 2, "drag": 4, "scroll": 2, "wait": 1}[a.Type]
	if n == 0 || len(p) != n {
		return a, "", invalid
	}
	coords := make([]int, n)
	for i, s := range p {
		value, err := strconv.Atoi(s)
		if err != nil {
			return a, "", invalid
		}
		coords[i] = value
	}
	switch a.Type {
	case "wait":
		a.MS = coords[0]
	case "scroll":
		a.DX, a.DY = coords[0], coords[1]
	default:
		a.At = coords[:2]
		if n == 4 {
			a.To = coords[2:]
		}
	}
	return a, "", nil
}
