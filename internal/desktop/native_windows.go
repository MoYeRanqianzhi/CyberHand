package desktop

import (
	"context"
	"errors"
	"image"
	"unicode/utf16"
	"unsafe"

	"github.com/kbinani/screenshot"
	"github.com/lxn/win"
	"golang.org/x/sys/windows"
)

type native struct{}

func Open() (*Desktop, error) {
	// Win32 otherwise virtualizes cursor coordinates on scaled displays, while
	// the captured bitmap always uses physical pixels.
	user := windows.NewLazySystemDLL("user32.dll")
	user.NewProc("SetProcessDPIAware").Call()
	size := screenshot.GetDisplayBounds(0).Size()
	if size.X < 1 || size.Y < 1 {
		return nil, errors.New("an interactive Windows desktop is required")
	}
	return &Desktop{size: size}, nil
}
func (d *Desktop) Close()                        {}
func (d *Desktop) capture() (image.Image, error) { return screenshot.Capture(0, 0, d.size.X, d.size.Y) }

func (d *Desktop) move(x, y int) error {
	if !win.SetCursorPos(int32(x), int32(y)) {
		return errors.New("SetCursorPos failed")
	}
	return nil
}

func mouse(flags uint32, data int) error {
	input := win.MOUSE_INPUT{Type: win.INPUT_MOUSE, Mi: win.MOUSEINPUT{DwFlags: flags, MouseData: uint32(data)}}
	if win.SendInput(1, unsafe.Pointer(&input), int32(unsafe.Sizeof(input))) != 1 {
		return errors.New("Windows rejected mouse input")
	}
	return nil
}

func (d *Desktop) button(name string, down bool) error {
	flags := uint32(win.MOUSEEVENTF_LEFTDOWN)
	switch name {
	case "right":
		flags = win.MOUSEEVENTF_RIGHTDOWN
	case "middle":
		flags = win.MOUSEEVENTF_MIDDLEDOWN
	}
	if !down {
		flags <<= 1
	}
	return mouse(flags, 0)
}
func (d *Desktop) scroll(dx, dy int) error {
	if dx != 0 {
		if err := mouse(win.MOUSEEVENTF_HWHEEL, 120*dx); err != nil {
			return err
		}
	}
	if dy != 0 {
		return mouse(win.MOUSEEVENTF_WHEEL, -120*dy)
	}
	return nil
}

func virtualKey(s string) (uint16, error) {
	if len(s) == 1 && (s[0] >= 'a' && s[0] <= 'z' || s[0] >= '0' && s[0] <= '9') {
		if s[0] >= 'a' {
			return uint16(s[0] - 'a' + 'A'), nil
		}
		return uint16(s[0]), nil
	}
	if f := functionKey(s); f != 0 {
		return uint16(win.VK_F1 + f - 1), nil
	}
	vk := map[string]uint16{"ctrl": win.VK_CONTROL, "control": win.VK_CONTROL, "shift": win.VK_SHIFT, "alt": win.VK_MENU, "super": win.VK_LWIN, "win": win.VK_LWIN, "meta": win.VK_LWIN, "enter": win.VK_RETURN, "return": win.VK_RETURN, "space": win.VK_SPACE, "tab": win.VK_TAB, "esc": win.VK_ESCAPE, "escape": win.VK_ESCAPE, "backspace": win.VK_BACK, "delete": win.VK_DELETE, "insert": win.VK_INSERT, "up": win.VK_UP, "down": win.VK_DOWN, "left": win.VK_LEFT, "right": win.VK_RIGHT, "home": win.VK_HOME, "end": win.VK_END, "pageup": win.VK_PRIOR, "pagedown": win.VK_NEXT, "-": 0xbd, "=": 0xbb, ",": 0xbc, ".": 0xbe, "/": 0xbf, ";": 0xba, "[": 0xdb, "]": 0xdd, "\\": 0xdc, "'": 0xde, "`": 0xc0}[s]
	if vk == 0 {
		return 0, errors.New("unknown Windows key")
	}
	return vk, nil
}

func sendKeys(inputs []win.KEYBD_INPUT) error {
	if win.SendInput(uint32(len(inputs)), unsafe.Pointer(&inputs[0]), int32(unsafe.Sizeof(inputs[0]))) != uint32(len(inputs)) {
		return errors.New("Windows rejected keyboard input")
	}
	return nil
}
func (d *Desktop) press(name string) error {
	return chord(name, virtualKey, func(vk uint16, down bool) error {
		var flags uint32
		if !down {
			flags = win.KEYEVENTF_KEYUP
		}
		if vk >= win.VK_PRIOR && vk <= win.VK_DOWN || vk == win.VK_INSERT || vk == win.VK_DELETE || vk == win.VK_LWIN {
			flags |= win.KEYEVENTF_EXTENDEDKEY
		}
		return sendKeys([]win.KEYBD_INPUT{{Type: win.INPUT_KEYBOARD, Ki: win.KEYBDINPUT{WVk: vk, DwFlags: flags}}})
	})
}

// UTF-16 input handles non-Latin text without replacing the user's clipboard.
func (d *Desktop) text(ctx context.Context, s string) error {
	var batch []win.KEYBD_INPUT
	for _, r := range s {
		if err := ctx.Err(); err != nil {
			return err
		}
		for _, unit := range utf16.Encode([]rune{r}) {
			for _, flags := range []uint32{win.KEYEVENTF_UNICODE, win.KEYEVENTF_UNICODE | win.KEYEVENTF_KEYUP} {
				batch = append(batch, win.KEYBD_INPUT{Type: win.INPUT_KEYBOARD, Ki: win.KEYBDINPUT{WScan: unit, DwFlags: flags}})
			}
		}
		if len(batch) >= 128 {
			if err := sendKeys(batch); err != nil {
				return err
			}
			batch = batch[:0]
		}
	}
	if len(batch) > 0 {
		return sendKeys(batch)
	}
	return nil
}
