"""Light through glass, one photon at a time.

A path tracer finds caustics by luck, and a small bright light behind a lens
gives it very little. This tracer starts at the light instead. Every photon
has its own wavelength, bends through the solid from film/model.py with the
index of refraction for that color, and lands on a plane. The result is the
irradiance in watts per square unit, ready to add to a floor in Cycles.
"""

from pathlib import Path

import cv2
import moderngl
import numpy as np

ROOT = Path(__file__).resolve().parents[1]

VERTEX = """
#version 430
uniform sampler2D lens;      // gradient x, gradient y, squared half depth
uniform sampler2D tint;      // colored sheet through the middle of the solid
uniform vec2 origin, extent;
uniform float depth;
uniform mat4 model, inverse;
uniform vec3 light;
uniform float radius, intensity, area, soul;
uniform vec3 center, axisU, axisV, normal;
uniform vec2 cauchy;
uniform uint count, first;
flat out vec3 flux;

float unit(uint i, uint a) { return float(i * a) * 2.3283064365386963e-10; }
uint seed;
float dice() {
    seed = seed * 747796405u + 2891336453u;
    uint w = ((seed >> ((seed >> 28) + 4u)) ^ seed) * 277803737u;
    return float((w >> 22) ^ w) * 2.3283064365386963e-10;
}
vec3 at(vec2 p) { return texture(lens, (p - origin) / extent).rgb; }
float surface(vec3 p) { return p.z * p.z - at(p.xy).z; }
vec3 gradient(vec3 p) { return vec3(-at(p.xy).xy, 2.0 * p.z); }

// Gaussian fits to the display primaries, scaled so that an even spectrum
// adds up to white. The faint violet lobe in red closes the rainbow.
vec3 spectrum(float nm) {
    vec3 a = (nm - vec3(612.0, 541.0, 456.0)) / vec3(38.0, 36.0, 27.0);
    vec3 c = exp(-0.5 * a * a);
    c.r += 0.30 * exp(-0.5 * pow((nm - 432.0) / 17.0, 2.0));
    return c * vec3(2.70, 3.21, 4.29);
}

float fresnel(float c, float eta) {
    float g = eta * eta - 1.0 + c * c;
    if (g < 0.0) return 1.0;
    g = sqrt(g);
    float a = (g - c) / (g + c), b = (c * (g + c) - 1.0) / (c * (g - c) + 1.0);
    return 0.5 * a * a * (1.0 + b * b);
}

bool march(inout vec3 p, vec3 d, float side, float reach) {
    float t = 0.0, last = 0.0;
    for (int i = 0; i < 90 && t < reach; i++) {
        vec3 q = p + d * t;
        float f = surface(q) * side;
        if (f < 0.0) {
            float a = last, b = t;
            for (int k = 0; k < 14; k++) {
                float m = 0.5 * (a + b);
                if (surface(p + d * m) * side < 0.0) b = m; else a = m;
            }
            p += d * 0.5 * (a + b);
            return true;
        }
        last = t;
        t += clamp(0.55 * f / max(length(gradient(q)), 0.05), 0.035, 0.8);
    }
    return false;
}

void main() {
    uint i = uint(gl_VertexID) + first;
    // An additive recurrence covers the lens evenly at any photon count.
    // Hue and lamp position stay random: a second regular sequence would
    // beat against the first one and paint stripes into the rainbow.
    vec2 uv = vec2(unit(i, 3242174889u), unit(i, 2447445414u));
    seed = i * 1664525u + 1013904223u;
    dice();
    float hue = dice(), angle = 6.2831853 * dice(), ring = sqrt(dice());
    gl_Position = vec4(2.0, 2.0, 0.0, 1.0);
    flux = vec3(0.0);

    vec3 goal = (model * vec4(origin + uv * extent, 0.0, 1.0)).xyz;
    vec3 axis = normalize(goal - light);
    vec3 side = normalize(cross(axis, vec3(0.31, 0.92, 0.23)));
    vec3 from = light + radius * ring * (cos(angle) * side + sin(angle) * cross(axis, side));
    vec3 beam = goal - from;
    float r2 = dot(beam, beam);
    beam /= sqrt(r2);
    vec3 face = normalize(mat3(model) * vec3(0.0, 0.0, 1.0));
    float power = intensity * abs(dot(beam, face)) * area / (r2 * float(count));

    vec3 d = mat3(inverse) * beam;
    float toLocal = length(d);
    d /= toLocal;
    vec3 p = (inverse * vec4(goal, 1.0)).xyz - d * (1.7 * depth / max(abs(d.z), 0.12));
    if (!march(p, d, 1.0, 60.0)) return;

    float nm = mix(405.0, 675.0, hue);
    float ior = cauchy.x + cauchy.y / (nm * nm * 1e-6);
    vec3 n = normalize(gradient(p));
    float c = -dot(d, n);
    if (c <= 0.0) return;
    vec3 color = spectrum(nm) * (1.0 - fresnel(c, ior));
    d = refract(d, n, 1.0 / ior);

    bool out_ = false;
    for (int bounce = 0; bounce < 7; bounce++) {
        vec3 q = p + d * 0.02;
        if (!march(q, d, -1.0, 60.0)) return;
        if (soul > 0.0 && p.z * q.z < 0.0) {
            vec2 m = mix(p.xy, q.xy, p.z / (p.z - q.z));
            vec4 s = texture(tint, (m - origin) / extent);
            color *= mix(vec3(1.0), s.rgb, s.a * soul);
        }
        p = q;
        n = -normalize(gradient(p));
        c = -dot(d, n);
        float back = fresnel(max(c, 0.0), 1.0 / ior);
        if (back < 0.999) {
            color *= 1.0 - back;
            d = refract(d, n, ior);
            out_ = true;
            break;
        }
        d = reflect(d, n);
    }
    if (!out_) return;

    vec3 w = (model * vec4(p, 1.0)).xyz;
    vec3 v = normalize(mat3(model) * d);
    float fall = dot(v, normal);
    if (abs(fall) < 1e-4) return;
    float t = dot(center - w, normal) / fall;
    if (t <= 0.0) return;
    vec3 hit = w + v * t - center;
    vec2 xy = vec2(dot(hit, axisU) / dot(axisU, axisU), dot(hit, axisV) / dot(axisV, axisV));
    gl_Position = vec4(xy, 0.0, 1.0);
    flux = color * power;
}
"""

FRAGMENT = """
#version 430
flat in vec3 flux;
out vec4 color;
void main() { color = vec4(flux, 1.0); }
"""


class Tracer:
    def __init__(self, solid="pointer", size=1536, ior=1.47, abbe=12.0, tint=None):
        self.gl = moderngl.create_standalone_context(require=430)
        self.program = self.gl.program(vertex_shader=VERTEX, fragment_shader=FRAGMENT)
        self.size = size
        data = np.load(ROOT / ".cache" / "mesh" / f"{solid}.npz")
        field, step = data["field"], float(data["step"])
        gy, gx = np.gradient(field, step)
        maps = np.dstack([gx, gy, field]).astype("f4")
        h, w = field.shape
        # Texel centers sit on the grid points, so pad the domain by half.
        self.origin = np.array([data["x0"], data["y0"]], float) - 0.5 * step
        self.extent = np.array([w, h], float) * step
        self.lens = self.gl.texture((w, h), 3, maps.tobytes(), dtype="f4")
        self.lens.repeat_x = self.lens.repeat_y = False
        if tint is None:
            tint = np.ones((4, 4, 4), "f4")
        self.tint = self.gl.texture(tint.shape[1::-1], 4, tint.astype("f4").tobytes(), dtype="f4")
        self.tint.repeat_x = self.tint.repeat_y = False
        self.depth = float(data["depth"])
        # Cauchy's two terms from the index at 588 nm and the Abbe number.
        b = (ior - 1) / abbe / (1 / 0.4861**2 - 1 / 0.6563**2)
        self.cauchy = (ior - b / 0.5876**2, b)
        self.target = self.gl.texture((size, size), 4, dtype="f4")
        self.fbo = self.gl.framebuffer([self.target])
        self.vao = self.gl.vertex_array(self.program, [])

    def trace(self, model, light, radius, intensity, center, u, v, photons=12_000_000, soul=1.0, blur=0.8):
        """Irradiance on the parallelogram center +- u +- v, row 0 at -v."""
        p = self.program
        model = np.asarray(model, float)
        u, v = np.asarray(u, float), np.asarray(v, float)
        cell = np.linalg.norm(np.cross(model[:3, 0], model[:3, 1]))
        self.lens.use(0)
        self.tint.use(1)
        batch = 4_000_000
        rounds = max(1, round(photons / batch))
        values = dict(
            lens=0, tint=1, origin=self.origin, extent=self.extent, depth=self.depth,
            light=light, radius=radius, intensity=intensity, area=cell * self.extent.prod(),
            soul=soul, center=center, axisU=u, axisV=v, cauchy=self.cauchy,
            normal=np.cross(u, v) / np.linalg.norm(np.cross(u, v)), count=batch * rounds,
        )
        for k, x in values.items():
            if k in p:
                p[k].value = tuple(map(float, x)) if np.ndim(x) else x
        p["model"].write(model.T.astype("f4").tobytes())
        p["inverse"].write(np.linalg.inv(model).T.astype("f4").tobytes())
        self.fbo.use()
        self.fbo.clear()
        self.gl.enable(moderngl.BLEND)
        self.gl.blend_func = moderngl.ONE, moderngl.ONE
        for i in range(rounds):
            p["first"].value = i * batch + 1
            self.vao.render(moderngl.POINTS, vertices=batch)
        raw = np.frombuffer(self.fbo.read(components=3, dtype="f4"), "f4")
        img = raw.reshape(self.size, self.size, 3)
        texel = 4 * np.linalg.norm(np.cross(u, v)) / self.size**2
        img = img / texel
        return cv2.GaussianBlur(img, (0, 0), blur) if blur else img


def sequence(folder, name, frames=None, photons=40_000_000, size=1280):
    """Trace the poses that film/stage/run.py --dump recorded for a shot."""
    from concurrent.futures import ThreadPoolExecutor

    import OpenEXR

    from palette import stained

    rig = np.load(folder / f"{name}.npz")
    out = folder / name
    out.mkdir(exist_ok=True)
    tracer = Tracer(str(rig["solid"]), size=size, tint=None)
    soul = float(rig["soul"])
    if soul:
        tint = stained(tracer.origin, tracer.extent)
        tracer.tint = tracer.gl.texture(tint.shape[1::-1], 4, tint.tobytes(), dtype="f4")
        tracer.tint.repeat_x = tracer.tint.repeat_y = False
    far = 400.0
    head = {"type": OpenEXR.scanlineimage, "compression": OpenEXR.DWAA_COMPRESSION}

    def save(img, path):
        OpenEXR.File(head, {"RGB": np.ascontiguousarray(img[::-1].astype(np.float16))}).write(str(path))

    model, half = rig["model"], float(rig["half"])
    with ThreadPoolExecutor(8) as pool:
        for f in range(len(model)) if frames is None else frames:
            c = np.array([*rig["center"][f], 0.0])
            img = tracer.trace(
                model[f], c + rig["light"] * far, far * np.tan(np.radians(float(rig["angle"])) / 2),
                float(rig["strength"]) * far**2, c, (half, 0, 0), (0, half, 0), photons, soul,
            )
            pool.submit(save, img, out / f"{f:04d}.exr")


if __name__ == "__main__":
    import sys

    folder = ROOT / ".cache" / "caustic" / sys.argv[1]
    chosen = [int(x) for x in sys.argv[2].split(",")] if len(sys.argv) > 2 else None
    for rig in sorted(folder.glob("*.npz")):
        sequence(folder, rig.stem, chosen)
        print("caustic", sys.argv[1], rig.stem, flush=True)
