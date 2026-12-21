"""Use the C ABI from Python. Pass an absolute library path.

Only read pixels. Use a private task directory and discard image bytes
before returning. No CLI or Python packages are required.
"""
import ctypes as c
import json
from pathlib import Path
import sys
import tempfile

ABI = 1
OK, STOPPED, CANCELLED, ERROR, PANIC = 0, 1, 2, -1, -2
Ptr = c.c_void_p
Size = c.c_size_t
Status = c.c_int32


class Bytes(c.Structure):
    _fields_ = [("data", Ptr), ("len", Size)]

    def copy(self):
        return c.string_at(self.data, self.len) if self.len else b""


class Frame(c.Structure):
    _fields_ = [("pixels", Bytes), ("stride", Size), ("width", c.c_uint32),
                ("height", c.c_uint32), ("x", c.c_int32), ("y", c.c_int32)]


def load(path):
    # CDLL releases the GIL during a blocking operation. Another Python
    # thread may call ch_cancel without accessing a desktop handle.
    library = c.CDLL(str(Path(path).resolve(strict=True)))

    def bind(name, result, *args):
        fn = getattr(library, name)
        fn.restype, fn.argtypes = result, list(args)

    bind("ch_abi_version", c.c_uint32)
    if library.ch_abi_version() != ABI:
        raise RuntimeError("Incompatible CyberHand ABI")
    for name in ("ch_open", "ch_capture_open"):
        bind(name, Ptr, c.c_uint32, c.c_char_p, Size, c.POINTER(Ptr))
    bind("ch_capture_next", Status, Ptr, c.POINTER(Frame))
    bind("ch_execute", Ptr, Ptr, c.c_char_p, Size, Ptr)
    bind("ch_result_status", Status, Ptr)
    bind("ch_result_json", Bytes, Ptr)
    bind("ch_result_jpeg", Bytes, Ptr)
    bind("ch_cancel_new", Ptr)
    for name in ("ch_close", "ch_capture_close", "ch_result_free", "ch_cancel", "ch_cancel_free"):
        bind(name, Status, Ptr)
    return library


def unpack(lib, receipt, expected=OK):
    try:
        status = lib.ch_result_status(receipt)
        data = json.loads(lib.ch_result_json(receipt).copy())
        if status != expected:
            raise RuntimeError(status, data)
        # Keep a Python copy only if it must survive ch_result_free.
        return data, lib.ch_result_jpeg(receipt).copy()
    finally:
        lib.ch_result_free(receipt)


def execute(lib, pc, action, options=None, signal=None, expected=OK):
    data = json.dumps({"action": action, "options": options or {}}).encode()
    return unpack(lib, lib.ch_execute(pc, data, len(data), signal), expected)


def example(lib, directory):
    pc, capture = Ptr(), Ptr()
    home = str(directory).encode()
    try:
        unpack(lib, lib.ch_open(ABI, home, len(home), c.byref(pc)))
        info, jpeg = execute(lib, pc, {"kind": "screenshot"}, {"no_cursor": True})
        options = {"session": info["session"], "display": info["display"], "no_cursor": True}
        crop = {"kind": "screenshot-region", "action": {"at": [0, 0], "size": [32, 32]}}
        tile, small = execute(lib, pc, crop, options)
        assert jpeg.startswith(b"\xff\xd8") and small.startswith(b"\xff\xd8")
        assert tile["width"] == tile["height"] == 32 and tile["session"] == info["session"]
        print("JPEG sizes", len(jpeg), len(small))

        request = json.dumps({"display": info["display"]}).encode()
        stream, _ = unpack(lib, lib.ch_capture_open(ABI, request, len(request), c.byref(capture)))
        frame = Frame()
        for _ in range(2):
            if lib.ch_capture_next(capture, c.byref(frame)) != OK:
                raise RuntimeError("capture failed, check display layout")
            assert frame.pixels.len == frame.stride * frame.height
            assert [frame.x, frame.y] == stream["origin"]
            print("BGRA", frame.width, frame.height)
    finally:
        lib.ch_capture_close(capture)
        lib.ch_close(pc)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as state:
        example(load(sys.argv[1]), state)
