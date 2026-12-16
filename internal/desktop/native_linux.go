package desktop

import (
	"context"
	"errors"
	"fmt"
	"image"
	"os"
	"time"

	"github.com/jezek/xgb"
	"github.com/jezek/xgb/xproto"
	"github.com/jezek/xgb/xtest"
)

type native struct {
	conn    *xgb.Conn
	root    xproto.Window
	keys    map[xproto.Keysym]stroke
	spare   xproto.Keycode
	columns byte
}
type stroke struct {
	code  xproto.Keycode
	shift bool
}

func Open() (*Desktop, error) {
	if os.Getenv("XDG_SESSION_TYPE") == "wayland" {
		return nil, errors.New("native Wayland is not supported; select an X11 session")
	}
	if os.Getenv("DISPLAY") == "" {
		return nil, errors.New("DISPLAY is unset; start an X11 desktop or Xvfb")
	}
	conn, err := xgb.NewConn()
	if err != nil {
		return nil, err
	}
	if err = xtest.Init(conn); err != nil {
		conn.Close()
		return nil, fmt.Errorf("XTEST: %w", err)
	}
	setup := xproto.Setup(conn)
	root := setup.DefaultScreen(conn)
	if root.RootDepth != 24 && root.RootDepth != 32 || setup.ImageByteOrder != xproto.ImageOrderLSBFirst {
		conn.Close()
		return nil, errors.New("X11 requires a little-endian 24 or 32 bit desktop")
	}
	d := &Desktop{native: native{conn: conn, root: root.Root, keys: make(map[xproto.Keysym]stroke)}, size: image.Pt(int(root.WidthInPixels), int(root.HeightInPixels))}
	// The first two levels describe the unshifted/shifted key in group one.
	// Keep an unused keycode for characters absent from the active layout.
	mapping, err := xproto.GetKeyboardMapping(conn, setup.MinKeycode, byte(setup.MaxKeycode-setup.MinKeycode)+1).Reply()
	if err != nil {
		conn.Close()
		return nil, err
	}
	d.columns = mapping.KeysymsPerKeycode
	if d.columns == 0 {
		conn.Close()
		return nil, errors.New("empty X keyboard mapping")
	}
	for i := 0; i < len(mapping.Keysyms); i += int(d.columns) {
		code := setup.MinKeycode + xproto.Keycode(i/int(d.columns))
		empty := true
		for j, sym := range mapping.Keysyms[i : i+int(d.columns)] {
			if sym == 0 {
				continue
			}
			empty = false
			if j < 2 {
				if old, ok := d.keys[sym]; !ok || old.shift && j == 0 {
					d.keys[sym] = stroke{code, j == 1}
				}
			}
		}
		if empty {
			d.spare = code
		}
	}
	return d, nil
}
func (d *Desktop) Close() { d.conn.Close() }

func (d *Desktop) capture() (image.Image, error) {
	// The root includes all monitors. Reuse the connection and convert the X
	// server's BGRX reply in place instead of allocating a second screen buffer.
	frame, err := xproto.GetImage(d.conn, xproto.ImageFormatZPixmap, xproto.Drawable(d.root), 0, 0, uint16(d.size.X), uint16(d.size.Y), 0xffffffff).Reply()
	if err != nil {
		return nil, err
	}
	pixels := frame.Data
	if len(pixels) != 4*d.size.X*d.size.Y {
		return nil, errors.New("unexpected X11 pixel format")
	}
	for i := 0; i < len(pixels); i += 4 {
		pixels[i], pixels[i+2], pixels[i+3] = pixels[i+2], pixels[i], 255
	}
	return &image.RGBA{Pix: pixels, Stride: d.size.X * 4, Rect: image.Rectangle{Max: d.size}}, nil
}

func (d *Desktop) event(kind, detail byte, x, y int) error {
	return xtest.FakeInputChecked(d.conn, kind, detail, 0, d.root, int16(x), int16(y), 0).Check()
}
func (d *Desktop) move(x, y int) error { return d.event(xproto.MotionNotify, 0, x, y) }
func (d *Desktop) button(name string, down bool) error {
	id := byte(1)
	switch name {
	case "right":
		id = 3
	case "middle":
		id = 2
	}
	return d.mouse(id, down)
}
func (d *Desktop) mouse(id byte, down bool) error {
	if down {
		return d.event(xproto.ButtonPress, id, 0, 0)
	}
	return d.event(xproto.ButtonRelease, id, 0, 0)
}
func (d *Desktop) scroll(dx, dy int) error {
	for _, axis := range []struct {
		n  int
		id byte
	}{{dy, 4}, {dx, 6}} {
		steps, button := axis.n, axis.id
		if steps < 0 {
			steps = -steps
		} else {
			button++
		}
		for i := 0; i < steps; i++ {
			if err := d.mouse(button, true); err != nil {
				return err
			}
			if err := d.mouse(button, false); err != nil {
				return err
			}
		}
	}
	return nil
}
func (d *Desktop) keycode(s string) (uint16, error) {
	sym := map[string]xproto.Keysym{"ctrl": 0xffe3, "control": 0xffe3, "shift": 0xffe1, "alt": 0xffe9, "super": 0xffeb, "win": 0xffeb, "meta": 0xffeb, "enter": 0xff0d, "return": 0xff0d, "space": 0x20, "tab": 0xff09, "esc": 0xff1b, "escape": 0xff1b, "backspace": 0xff08, "delete": 0xffff, "insert": 0xff63, "up": 0xff52, "down": 0xff54, "left": 0xff51, "right": 0xff53, "home": 0xff50, "end": 0xff57, "pageup": 0xff55, "pagedown": 0xff56}[s]
	if len(s) == 1 {
		sym = xproto.Keysym(s[0])
	}
	if f := functionKey(s); f != 0 {
		sym = xproto.Keysym(0xffbd + f)
	}
	k, ok := d.keys[sym]
	if !ok || k.shift {
		return 0, errors.New("unknown X11 key or missing shift modifier")
	}
	return uint16(k.code), nil
}
func (d *Desktop) key(code uint16, down bool) error {
	if down {
		return d.event(xproto.KeyPress, byte(code), 0, 0)
	}
	return d.event(xproto.KeyRelease, byte(code), 0, 0)
}
func (d *Desktop) press(s string) error { return chord(s, d.keycode, d.key) }

func (d *Desktop) typeStroke(k stroke) (err error) {
	if k.shift {
		code, err := d.keycode("shift")
		if err != nil {
			return err
		}
		if err = d.key(code, true); err != nil {
			return err
		}
		defer func() { _ = d.key(code, false) }()
	}
	if err = d.key(uint16(k.code), true); err != nil {
		return err
	}
	return d.key(uint16(k.code), false)
}

// Temporarily assign an otherwise unmapped keysym without replacing CLIPBOARD.
// Allow X clients to consume MappingNotify before restoring the unused row.
func (d *Desktop) unicode(ctx context.Context, r rune) (err error) {
	if d.spare == 0 {
		return errors.New("no unused X11 keycode for Unicode input")
	}
	row := make([]xproto.Keysym, d.columns)
	row[0] = xproto.Keysym(r)
	if r > 255 {
		row[0] |= 0x01000000
	}
	set := func() error { return xproto.ChangeKeyboardMappingChecked(d.conn, 1, d.spare, d.columns, row).Check() }
	if err = set(); err != nil {
		return err
	}
	defer func() { clear(row); err = errors.Join(err, set()) }()
	if err = pause(ctx, 10*time.Millisecond); err != nil {
		return err
	}
	if err = d.typeStroke(stroke{d.spare, false}); err != nil {
		return err
	}
	return pause(ctx, 15*time.Millisecond)
}
func (d *Desktop) text(ctx context.Context, s string) error {
	for _, r := range s {
		if err := ctx.Err(); err != nil {
			return err
		}
		sym := xproto.Keysym(r)
		switch r {
		case '\n', '\r':
			sym = 0xff0d
		case '\t':
			sym = 0xff09
		}
		if k, ok := d.keys[sym]; ok && (r <= 255 || r == '\n' || r == '\r' || r == '\t') {
			if err := d.typeStroke(k); err != nil {
				return err
			}
		} else if err := d.unicode(ctx, r); err != nil {
			return err
		}
	}
	return nil
}
