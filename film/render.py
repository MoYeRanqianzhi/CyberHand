"""Fixed-clock OpenGL film renderer. The first row in every texture is the top
of the photographed image, including textures read back for the video encoder.
"""

from pathlib import Path
import argparse
import subprocess
import time

import cv2
import moderngl as gl
import numpy as np
from PIL import Image, ImageDraw, ImageFont

from native import Native, ROOT
import ink
import choreography as edit
import media

HERE = Path(__file__).resolve().parent
CACHE = ROOT / ".cache"
SHOTS = CACHE / "shots"
SHOTS.mkdir(exist_ok=True, parents=True)
FPS = 60
DURATION = 60
VERTEX = """#version 430
out vec2 uv;
uniform vec2 jitter;
void main(){
    uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
    gl_Position=vec4(uv*2.-1.,0.,1.);
    uv+=jitter;
}
"""


def label(words, size=170, spacing=0, face="serif", weight=500, pigments=()):
    # Inter-glyph tracking is measured in thousandths of an em. Keep
    # transparent gutters on the atlas for the lens to defocus into.
    files = {
        "serif": "NotoSerifSC-VF.ttf",
        "sans": "NotoSansSC-VF.ttf",
        "mark": str(ROOT / "assets" / "Manrope.ttf"),
        "code": "consola.ttf",
    }
    font = ImageFont.truetype(files[face], size)
    if face != "code":
        font.set_variation_by_axes([weight])
    # Separate ordinary ink and two spot colours by coverage. A diagonal
    # keeps its pigment at every mip level, even in the nested preview.
    mode = "RGB" if pigments else "L"
    image = Image.new(mode, (int(size * (len(words) * 1.6 + 1)), size * 2))
    draw = ImageDraw.Draw(image)
    x = size * 0.25
    for char in words:
        fill = 255
        if pigments:
            fill = (255, 0, 0)
            if char in pigments[0]:
                fill = (0, 255, 0)
            elif char in pigments[1]:
                fill = (0, 0, 255)
        draw.text((x, size * 1.3), char, fill=fill, font=font, anchor="ls")
        x += font.getlength(char) + size * spacing / 1000
    box = image.getbbox()
    return np.asarray(image.crop((box[0] - 12, box[1] - 12, box[2] + 12, box[3] + 12)))


class Set:
    def __init__(self, w, h, master=False, samples=1):
        self.w, self.h = w, h
        self.ctx = gl.create_standalone_context(require=430)
        print("OpenGL", self.ctx.info["GL_RENDERER"], w, h, flush=True)
        self.targets = {}
        self.programs = {}
        self.textures = {}
        self.native = {}
        self.base = (HERE / "gl/common.glsl").read_text("utf-8")
        self.depth = "f2" if master else "f1"
        self.target("frame", dtype=self.depth)
        self.samples = samples
        self.jitter = (0.0, 0.0)
        self.target("raw")
        self.target("glow", scale=2)
        self.noise = self.texture(
            "noise",
            np.random.default_rng(891).integers(0, 256, (512, 512), dtype=np.uint8),
            repeat=True,
        )
        self.t = 0.0

    def target(self, name, scale=1, dtype="f2", w=None, h=None):
        if name not in self.targets:
            tex = self.ctx.texture((w or self.w // scale, h or self.h // scale), 4, dtype=dtype)
            tex.repeat_x = tex.repeat_y = False
            self.targets[name] = self.ctx.framebuffer([tex])
        return self.targets[name].color_attachments[0]

    def texture(self, name, img, repeat=False, levels=True):
        if name not in self.textures:
            if callable(img):
                img = img()
            h, w = img.shape[:2]
            components = 1 if img.ndim == 2 else img.shape[2]
            img = np.ascontiguousarray(img)
            tex = self.ctx.texture(
                (w, h),
                components,
                img,
                dtype={np.dtype("uint8"): "f1", np.dtype("float16"): "f2", np.dtype("float32"): "f4"}[
                    img.dtype
                ],
            )
            tex.repeat_x = tex.repeat_y = repeat
            if levels:
                tex.build_mipmaps()
                tex.anisotropy = 4.0
            self.textures[name] = tex
        return self.textures[name]

    def plate(self, name, index):
        if name not in self.native:
            self.native[name] = Native(name)
        item = self.native[name]
        if item.at != index:
            img = item.read(index)
            if name in self.textures:
                self.textures[name].write(img)
                self.textures[name].build_mipmaps()
            else:
                self.texture(name, img)
        return self.textures[name]

    def title(self, words, *args):
        return self.texture((words, args), lambda: label(words, *args))

    def art(self, name, folder="art"):
        def load():
            path = CACHE / folder / (name + ".png")
            image = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
            return cv2.cvtColor(
                image, cv2.COLOR_BGRA2RGBA if image.shape[2] == 4 else cv2.COLOR_BGR2RGB
            )

        return self.texture(name, load)

    def monitor(self, index):
        if getattr(self, "index", -1) != index:
            bgr = cv2.imread(str(media.filename(index)))
            img = cv2.cvtColor(bgr, cv2.COLOR_BGR2RGB)
            # Only the two bookends reach full-screen. Pool one texture
            # per resolution and update it once per source exposure.
            key = ("monitor", img.shape[1])
            if key in self.textures:
                self.textures[key].write(img)
                self.textures[key].build_mipmaps()
            self.picture = self.texture(key, img)
            self.index = index
        return self.picture

    def draw(self, dest, shader, **values):
        if shader not in self.programs:
            text = (HERE / "gl" / f"{shader}.glsl").read_text("utf-8")
            program = self.ctx.program(
                vertex_shader=VERTEX,
                fragment_shader="#version 430\n" + self.base + "\n#line 1\n" + text,
            )
            self.programs[shader] = (program, self.ctx.vertex_array(program, []))
        program, vao = self.programs[shader]
        fb = self.targets[dest]
        fb.use()
        inputs = {
            "time": self.t,
            "res": fb.size,
            "noiseMap": self.noise,
            "jitter": self.jitter if dest == "raw" else (0.0, 0.0),
            **values,
        }
        unit = 0
        for name, value in inputs.items():
            if name not in program:
                continue
            if isinstance(value, gl.Texture):
                value.use(unit)
                value = unit
                unit += 1
            if isinstance(value, np.ndarray):
                program[name].write(np.asarray(value, dtype="f4").tobytes())
            else:
                program[name].value = value
        vao.render(mode=gl.TRIANGLES, vertices=3)
        return fb.color_attachments[0]

    def scene(self, t):
        self.t = t
        if t < 4.8:
            self.draw("raw", "jewel", brand=self.title("CyberHand", 320, -49, "mark", 560))
            return 0.21
        if t < 13.2:
            self.target("silk")
            cloth = self.draw("silk", "silk")
            cloth.build_mipmaps(max_level=6)
            self.draw(
                "raw",
                "voice",
                desk=cloth,
                glass=self.plate("voice", max(0, min(503, round((t - 4.8) * 60)))),
                wake=self.title("一声唤醒", 224, 121, "serif", 555),
                request=self.title(
                    "「画一幅青绿山水，添一叶红帆」", 192, 39, "serif", 570, ("青绿", "红帆")
                ),
                done=self.title("说完，自动提交", 224, 48, "serif", 555),
            )
            return 0.13
        if t < 24.8:
            self.draw(
                "raw",
                "paint",
                ground=self.art("draft"),
                longScroll=self.art("finished"),
                boat=self.art("junk"),
                tip=tuple(ink.position(ink.solo(), t)),
                nib=self.plate("pointer", min(719, round((t - 13.2) * 60))),
                contact=self.texture(
                    "strokes", lambda: np.load(CACHE / "art" / "ink.npy"), levels=False
                ),
                caption=self.title("一笔一画", 200, 138, "serif", 565),
            )
            return 0.075
        if t < 35.6:
            cam, angles = edit.lens(t)
            index = edit.frame(int(t * FPS + 1.0e-5) / FPS)
            self.draw(
                "raw",
                "edit",
                suite=self.art("suite", "edit"),
                cards=self.art("rack", "edit"),
                cursors=self.art("agents", "edit"),
                footage=self.monitor(index),
                headline=self.title("十个光标，同屏协作", 208, 49, "serif", 535),
                cam=cam,
                angles=angles,
                players=edit.crew(t),
                clips=edit.inserts(t),
                grade=edit.color(t),
                knobs=edit.levels(t),
                tc=index,
            )
            return 0.073
        if t < 41.6:
            self.draw(
                "raw",
                "die",
                code=self.art("assembly"),
                pcb=self.art("routing"),
                craft=self.title("手写汇编", 212, 106, "serif", 555),
                purpose=self.title("只为追求极致性能", 212, 51, "serif", 555),
            )
            return 0.248
        if t < 46.4:
            self.draw(
                "raw",
                "proof",
                leaves=self.spindle(),
                scroll=self.art("draft"),
            )
            return 0.18
        # The same reference lens carries the mountain silhouettes and
        # the boat. A positive distance to the sheet keeps the foreground
        # needles moving faster than the successive ridges in the mist.
        shot = edit.path(
            t,
            (46.4, 1220, 310, 540, 0.0),
            (46.55, 1220, 310, 540, 0.0),
            (47.6, 1106, 332, 519, -0.063),
            (48.48, 969, 490, 594, -0.11),
            (49.37, 998, 647, 521, 0.035),
            (50.11, 1086, 681, 488, 0.087),
            (51.12, 1160, 682, 532, 0.018),
            (52.22, 1125, 595, 709, -0.061),
            (53.3, 1005, 550, 942, -0.024),
            (54.94, 958, 537, 1056, 0.0),
            (56.32, 960, 540, 1080, 0.0),
            (60.0, 960, 540, 1080, 0.0),
        )
        self.draw(
            "raw",
            "river",
            lens=tuple(shot),
            sky=self.art("sky"),
            peaks0=self.art("ridge0"),
            peaks1=self.art("ridge1"),
            peaks2=self.art("ridge2"),
            peaks3=self.art("ridge3"),
            waves=self.art("currents"),
            shore=self.art("bank"),
            redSail=self.art("junk"),
            pine=self.art("pine"),
            brand=self.title("CyberHand", 384, -49, "mark", 620),
            line=self.title("让 AI 自如操作电脑", 200, 58, "serif", 565),
            nib=self.plate("pointer", max(0, min(719, round((t - 54.6) * 60)))),
        )
        return 0.105

    def spindle(self):
        # The comparison table needs a depth buffer. Numbered leaves
        # approach the lens independently and pass in front of each other.
        name = "spindle"
        if name not in self.programs:
            program = self.ctx.program(
                vertex_shader=(HERE / "gl/spindle.vert").read_text("utf-8"),
                fragment_shader=(HERE / "gl/spindle.frag").read_text("utf-8"),
            )
            self.programs[name] = (program, self.ctx.vertex_array(program, []))
            size = (self.w, self.h)
            self.targets[name] = self.ctx.framebuffer(
                [self.ctx.texture(size, 4, dtype="f2")], self.ctx.depth_renderbuffer(size)
            )
        target = self.targets[name]
        program, vao = self.programs[name]
        program["time"].value = self.t
        program["jitter"].value = self.jitter
        with self.ctx.scope(framebuffer=target, enable_only=gl.DEPTH_TEST):
            target.clear()
            self.art("negatives").use(0)
            vao.render(mode=gl.TRIANGLES, vertices=36, instances=228 * 15)
        return target.color_attachments[0]

    def render(self, i):
        t = i / FPS
        src = self.target("raw")
        if self.samples == 1:
            strength = self.scene(t)
        else:
            # A short virtual shutter keeps the wordmark tack sharp and
            # resolves moving bevels, rigging and threads between pixels.
            src = self.target("exposed")
            self.targets["exposed"].clear()
            points = {
                2: [(-0.23, 0.21), (0.23, -0.21)],
                4: [(-0.39, -0.13), (0.13, -0.39), (-0.13, 0.39), (0.39, 0.13)],
            }
            strength = 0
            for j, (x, y) in enumerate(points[self.samples]):
                self.jitter = (x / self.w, y / self.h)
                strength += self.scene(t + 0.48 * (j + 0.5) / (self.samples * FPS)) / self.samples
                with self.ctx.scope(framebuffer=self.targets["exposed"], enable_only=gl.BLEND):
                    self.ctx.blend_func = gl.ONE, gl.ONE
                    self.draw("exposed", "sample", src=self.target("raw"), weight=1 / self.samples)
        src.build_mipmaps(max_level=5)
        bloom = self.draw("glow", "halo", scene=src)
        bloom.build_mipmaps()
        cut = min(1, 0.11 + t * 4.6, max(0, (DURATION - t - 0.1) * 1.85))
        self.draw(
            "frame", "resolve", scene=src, bloom=bloom, phase=float(i % 512), glow=strength, cut=cut
        )
        return self.targets["frame"].read(components=3, alignment=1, dtype=self.depth)

    def close(self):
        for plate in self.native.values():
            plate.close()
        for program, vao in self.programs.values():
            vao.release()
            program.release()
        for f in self.targets.values():
            f.color_attachments[0].release()
            if f.depth_attachment is not None:
                f.depth_attachment.release()
            f.release()
        for tex in self.textures.values():
            tex.release()
        self.ctx.release()


def movie(render, path, start, stop):
    # Encode one edit at a time. All masters share a 60 Hz timebase and
    # identical 10-bit 4:4:4 settings, allowing a straight packet join.
    master = render.depth == "f2"
    codec = (
        [
            "-c:v",
            "prores_ks",
            "-profile:v",
            "4",
            "-pix_fmt",
            "yuv444p10le",
            "-bsf:v",
            "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        ]
        if master
        else ["-c:v", "libx264", "-preset", "veryfast", "-crf", "15", "-pix_fmt", "yuv420p"]
    )
    cmd = [
        "ffmpeg",
        "-loglevel",
        "error",
        "-n",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgbf16le" if master else "rgb24",
        "-video_size",
        f"{render.w}x{render.h}",
        "-framerate",
        str(FPS),
        "-i",
        "-",
        "-an",
        "-filter_threads",
        "3",
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-colorspace",
        "bt709",
        *codec,
        "-threads",
        "8",
        str(path),
    ]
    clock = time.monotonic()
    with subprocess.Popen(cmd, stdin=subprocess.PIPE) as output:
        a, b = round(start * FPS), round(stop * FPS)
        for i in range(a, b):
            output.stdin.write(render.render(i))
            if (i + 1 - a) % 60 == 0 or i + 1 == b:
                rate = (i + 1 - a) / (time.monotonic() - clock)
                print(f"{i+1-a} / {b-a}   {rate:.2f} fps", flush=True)
        output.stdin.close()
        if output.wait():
            raise RuntimeError("Encoder failed")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("-w", "--width", type=int, default=1280)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--stills", nargs="+", type=float)
    mode.add_argument("--movie", type=Path)
    p.add_argument("--range", nargs=2, type=float, default=(0, DURATION))
    p.add_argument("--samples", type=int, default=1, choices=[1, 2, 4])
    args = p.parse_args()
    w = args.width
    assert w % 16 == 0
    h = w * 9 // 16
    render = Set(w, h, args.movie and args.movie.suffix == ".mov", args.samples)
    try:
        if args.movie:
            movie(render, args.movie, *args.range)
            return
        for t in args.stills:
            frame = round(t * FPS)
            img = render.render(frame)
            path = SHOTS / f"{frame:04d}.png"
            Image.frombytes("RGB", (w, h), img).save(path, compress_level=2)
            print(path.name, flush=True)
    finally:
        render.close()


if __name__ == "__main__":
    main()
