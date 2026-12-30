// Distances are in logical pixels. The narrow specular edges and caret use
// the physical pixel size so they stay sharp at fractional desktop scales.
struct Item {
    center: vec2f, halfWidth: f32, kind: f32,
    angle: f32, lift: f32, photo: f32, card: f32,
}

struct Frame {
    pixels: vec2f, scale: f32, time: f32,
    caret: f32, anchor: f32, blink: f32, hover: f32,
    filled: f32, voice: f32, composition: vec2f,
    action: f32, desktopBlend: f32, textOrigin: vec2f,
    centerY: f32, shadow: f32, halfHeight: f32, corner: f32,
    inset: f32, buttonRadius: f32, rise: f32, fileHover: f32,
    ripple: f32, cardSide: f32, info: vec2f,
    textWidth: f32, speechOffset: f32, wave: vec2f,
    exhibit: vec4f, gesture: vec4f,
    light: vec3f, stale: f32,
    viewport: vec2f, matte: f32, pageTop: f32,
    backdropUV: vec4f, // scale and offset in the original desktop sample
    pages: vec4f, // visible cells, local selection, overflow bits, pitch
    toolbar: vec4f, // inset, history navigation end, optional player center, action half-width
    lights: vec4f, // first center in card points, pitch and visible count
    lightState: vec4f, // hovered, keyboard-focused, pressed (one-based), zoomed
    uniformText: f32, frosted: f32, darkTheme: f32, activation: f32,
    bars: array<vec4f, 8>,
    items: array<Item, 76>,
}
@group(0) @binding(0) var<uniform> u: Frame;
@group(0) @binding(1) var ink: texture_2d<f32>;
@group(0) @binding(2) var field: texture_2d<f32>;
@group(0) @binding(3) var linear: sampler;
@group(0) @binding(4) var photos: texture_2d<f32>;

// Match Frame::SNIP and Frame::SHEET. Positive info.x values remain
// ordinary popup insets and zero belongs to the input capsule.
const SNIP: f32 = -1.;
const SHEET: f32 = -2.;

// The first instance covers the window. A second draw adds tightly
// bounded quads for inline chips and the stack across the lower lip.
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) instance: u32,
}

@vertex
fn vertex(@builtin(vertex_index) i: u32, @builtin(instance_index) instance: u32) -> Vertex {
    if instance == 0u {
        let xy = vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
        return Vertex(vec4f(xy, 0., 1.), 0u);
    }
    let item = u.items[instance - 1u];
    let corner = vec2f(select(-1., 1., i == 1u || i >= 4u), select(-1., 1., i == 2u || i == 3u || i == 5u));
    let radius = select(vec2f(item.halfWidth + 1., 12.), vec2f(32.), item.card > 0.);
    let xy = vec2f(0., u.centerY) + u.scale * (item.center + radius * corner);
    let unit = xy / u.pixels * 2. - 1.;
    return Vertex(vec4f(unit.x, -unit.y, 0., 1.), instance);
}

fn box(p: vec2f, halfSize: vec2f, r: f32) -> f32 {
    let q = abs(p) - halfSize + r;
    return length(max(q, vec2f(0.))) + min(max(q.x, q.y), 0.) - r;
}

fn inside(d: f32) -> f32 {
    return 1. - smoothstep(-0.65, 0.65, d * u.scale);
}

fn bell(x: f32) -> f32 {
    return exp2(-x * x);
}

fn luminance(c: vec3f) -> f32 {
    return dot(c, vec3f(.2126, .7152, .0722));
}

// In the default adaptive mode a single glyph or icon may deliberately
// be partly white and partly dark. With no solid text background a stroke
// can cross from a bright window into a dark one. A color chosen for the
// whole control would hide part of the stroke. Use the same .47 midpoint
// as the live desktop contrast brush. Smooth the mask edges independently
// so thin strokes need not fade through gray at a background boundary.
fn uniformInk() -> bool { return u.uniformText > .5; }
fn themeInk() -> vec3f {
    return select(vec3f(.035, .053, .099), vec3f(.975, .987, 1.), u.darkTheme > .5);
}
fn popupInk(transmitted: vec3f) -> vec3f {
    if uniformInk() { return themeInk(); }
    return select(vec3f(.99, .99, 1.), vec3f(.04, .065, .14), luminance(transmitted) > .47);
}

// DirectComposition puts a live blur below the surface and consumes a
// strip of glyph coverage. ScreenCaptureKit supplies a clean texture, so
// Metal can use the same inline contrast and refraction as sampled X11.
// Never add a system material underneath the sample. An active AppKit
// material would turn a dark background gray even on a flat, clear face.
fn hostBlur() -> bool { return u.desktopBlend == 1.; }
fn separateInk() -> bool { return !uniformInk() && hostBlur(); }

// A live sample can replace sharp desktop detail with the same colors
// after diffusion. The older pre-map snapshots must leave more of the
// real window visible in case its contents change while a menu is open.
// Share this weight across the card and the detached controls above it.
fn panelTransmission() -> f32 {
    if hostBlur() || u.stale > .5 { return 0.; }
    if u.matte > .5 && u.info.x == SHEET { return .68; }
    return select(.88, .985, u.desktopBlend == 2.);
}

fn behind(uv: vec2f) -> vec3f {
    // A compositor that owns placement cannot supply a pre-map sample.
    // Use a light tint of known brightness to keep text legible over
    // both dark and light windows without requesting a screen share.
    if u.matte > .5 { return vec3f(.89, .93, 1.); }
    // A moved or expired patch must not even influence the choice of
    // foreground ink. The fallback text has an opposing outline.
    if u.stale > .5 { return vec3f(.5); }
    // Transform after refraction so displacement stays in physical
    // pixels when a picker shrinks toward either edge of its editor.
    return textureSampleLevel(field, linear, uv * u.backdropUV.xy + u.backdropUV.zw, 0.).rgb;
}

// Every coat reduces the transmitted desktop light by its own coverage.
// Keep the result premultiplied all the way to the compositor.
fn coat(base: vec4f, color: vec3f, opacity: f32) -> vec4f {
    return mix(base, vec4f(color, 1.), opacity);
}

// X11 without a compositor ignores window alpha. Resolve transmitted
// light here, before the attachment pass, and retain geometric coverage
// in alpha. The premultiplied source-over blend still puts each thumbnail
// over the correct desktop color on both sides of the lower lip.
fn resolveGlass(layer: vec4f, uv: vec2f, coverage: f32) -> vec4f {
    if u.desktopBlend < 0. {
        return vec4f(layer.rgb + behind(uv) * (1. - layer.a), coverage);
    }
    return layer;
}

// A shallow convex face magnifies the desktop about the optical center
// of the capsule. Only the last few pixels roll down to the edge. The
// surface slope there bends light back along the local normal, including
// around the circular ends. All distances here are logical pixels.
fn refractDesktop(p: vec2f, uv: vec2f, normal: vec2f, d: f32, radius: f32) -> vec4f {
    if u.matte > .5 { return vec4f(behind(uv), 1.) * .72; }
    if u.stale > .5 || (u.frosted > .5 && hostBlur()) { return vec4f(0.); }
    let band = min(14., radius * .46);
    let roll = clamp(1. + d / band, 0., 1.);
    let slope = roll * roll;
    // For normal viewing, sin(incidence) equals the lateral component
    // of the surface normal. Snell's law gives the slope of the ray
    // inside the glass. Limit the grazing angle to avoid sharp folds.
    let s = .94 * slope;
    let c = sqrt(1. - s * s);
    let transmitted = s / 1.46;
    let inner = s * sqrt(1. - transmitted * transmitted) - c * transmitted;
    let turn = inner * inverseSqrt(1. - inner * inner);
    let pixel = u.scale / u.pixels;
    let curve = normal * (turn * band * 1.18);
    let delta = curve + p * (1. - 1. / 1.026);
    let sampleAt = uv - delta * pixel;
    var bent = behind(sampleAt);
    if roll > .0 {
        // The red and blue rays diverge by a fraction of a pixel except
        // near grazing incidence. There is no fringe on a flat desktop.
        let spread = curve * .055 * pixel;
        bent.r = behind(sampleAt + spread).r;
        bent.b = behind(sampleAt - spread).b;
    }
    // Replace the entire blurred footprint of a displaced edge. Fading
    // just at the silhouette exposes the wider native blur next to it,
    // producing a second bright or dark band. Uniform areas stay clear.
    let original = behind(uv);
    let dx = vec2f(pixel.x * 13., 0.);
    let dy = vec2f(0., pixel.y * 13.);
    let nearby = .25 * (behind(uv - dx) + behind(uv + dx) + behind(uv - dy) + behind(uv + dy));
    let diff = max(abs(bent - original), abs(nearby - original));
    let detail = smoothstep(.003, .055, max(diff.x, max(diff.y, diff.z)));
    // Only DirectComposition has already blurred the desktop under the
    // window. Sampled surfaces need a little diffusion even on a patch
    // whose fine detail disappeared during reduction, without adding tint.
    let amount = mix(select(.50, 0., hostBlur()), .985, detail);
    return vec4f(bent, 1.) * amount;
}

// Scatter through the backing, before rim reflections, photos or ink.
// The live contrast mask sees the original desktop. Keep the neutral
// frost near its crossover so black and white stay readable on either
// side. Uniform ink can take a denser, theme-matched backing. Anchor the
// fine grain to physical pixels so idle glass never needs an animation.
fn backing(base: vec4f, p: vec2f) -> vec4f {
    if u.frosted < .5 { return base; }
    let pos = floor(p * u.scale);
    let grain = fract(52.982 * fract(dot(pos, vec2f(.06711, .005837)))) - .5;
    let tint = select(vec3f(.61,.65,.72), vec3f(.28,.32,.39), u.darkTheme > .5);
    let paper = select(vec3f(.935,.955,.985), vec3f(.085,.105,.16), u.darkTheme > .5);
    let tone = select(tint, paper, uniformInk()) + .039 * grain;
    return coat(base, tone, select(.40,.62,uniformInk()));
}

// A thin dark return and two opposing highlights make a rounded edge
// readable on both light and dark desktops. The pointer changes where
// the light catches the rim, never the shape or its hit targets.
fn polishedRim(surface: vec4f, p: vec2f, n: vec2f, d: f32, light: vec3f) -> vec4f {
    let base = backing(surface, p);
    if d < -12. { return base; }
    let r = p - light.xy;
    let proximity = light.z * exp2(-dot(r, r) / 7800.);
    let axis = normalize(vec2f(-.62, -.78) - proximity * r * .011);
    let facing = dot(axis, n);
    let diagonal = facing * facing;
    let shine = diagonal * diagonal * diagonal;
    // Only the editor has an animation clock. Popups redraw on demand
    // and should not jump between phases when a cursor enters or leaves.
    let travel = p.x * .013 + p.y * .019 - select(u.time, 0., u.info.x != 0.) * .68;
    let beam = bell(3.3 * sin(travel));
    let flash = min(1., shine + .34 * beam + .62 * proximity);
    let split = .5 + .5 * sin(travel + 1.1);
    let hue = mix(vec3f(.50, .91, 1.), vec3f(.93, .77, 1.), split);
    let glint = mix(vec3f(.95, .98, 1.), hue, .18 + .42 * beam);
    let under = vec3f(.055, .075, .135);
    let foot = max(-facing, 0.);
    let shadow = (.057 + .112 * foot) * bell((d + 2.7) / 2.65);
    var layer = coat(base, under, shadow);
    let caustic = (.034 + .13 * foot + .12 * flash) * bell((d + 3.8) / 2.7);
    layer = coat(layer, hue, caustic);
    let seam = (.30 - .19 * flash) * bell((d + 1.38) / .70);
    layer = coat(layer, under, seam);
    let arc = (.18 + .66 * flash) * bell((d + .64) / .65);
    let pool = (.08 + .17 * flash) * bell((d + 1.28) / 1.7);
    return coat(layer, glint, min(1., arc + pool));
}

// The launch glints travel in lens coordinates behind the controls and
// text. Three staggered rays diverge at the pointer and reunite at Send.
// The moving core is narrow enough to keep the center transparent, even
// on the short voice capsule. Nothing outside the lens changes opacity.
fn ultrahandLight(base: vec4f, p: vec2f, d: f32, span: f32, t: f32) -> vec4f {
    let phase = smoothstep(0., 1., t);
    let fade = smoothstep(0., .13, t) * (1. - smoothstep(.72, 1., t));
    let along = clamp(.5 + p.x / (2. * span), 0., 1.);
    let split = sin(3.141593 * along);
    let rim = bell((d + 2.) / 3.8);
    var result = base;
    for (var i = 0; i < 3; i++) {
        let k = f32(i) - 1.;
        let head = mix(-.06, 1.19, phase) + k * .075 * split;
        let delta = along - head;
        let wave = k * 6. * sin(6.283185 * along + phase * 3.2);
        let height = (k * 19. + wave) * split;
        let dy = p.y - height;
        let color = mix(mix(vec3f(.06, .82, .97), vec3f(.32, .34, 1.), 1. - abs(k)),
                        vec3f(.92, .33, .93), max(k, 0.));
        let wake = bell(delta / select(.19, .022, delta > 0.));
        let tip = bell(delta * span / 3.5);
        let ribbon = .19 * bell(dy / 6.) + .45 * bell(dy / 1.05);
        result = coat(result, color, fade * wake * (ribbon + rim * .42));
        let star = tip * bell(dy / 2.) + .55 * bell(delta * span / 1.05) * bell(dy / 5.);
        result = coat(result, vec3f(.92, 1., 1.), fade * min(1., star));
    }
    return result;
}

// A single bright caustic follows the polished edge clockwise from the
// pointer, with a longer violet wake and a fine mint reflection. Use
// distance along the rounded rectangle, not the polar angle around its
// center: a polar sweep races down the long edges of the text editor
// and lingers at its ends. The path also handles taller multiline drafts.
fn persistentLight(base: vec4f, p: vec2f, d: f32, halfSize: vec2f, radius: f32, t: f32) -> vec4f {
    if d < -22. { return base; }
    let flat = max(halfSize - radius, vec2f(0.));
    let q = abs(p);
    let arc = atan2(max(q.x - flat.x, 0.), max(q.y - flat.y, .0001)) * radius;
    let s = min(q.x, flat.x) + arc + max(flat.y - q.y, 0.);
    let quarter = flat.x + flat.y + 1.57079633 * radius;
    let path = 4. * quarter;
    let top = quarter + select(-s, s, p.x >= 0.);
    let position = select(top, path - top, p.y > 0.) / path;
    // Wrap the tail, including at the left seam. Its leading spark
    // remains the same physical size on the compact voice input.
    let head = mix(t, smoothstep(0., 1., t), .42);
    let delta = fract(head - position + .5) - .5;
    let fade = smoothstep(0., .10, t) * (1. - smoothstep(.80, 1., t));
    let trail = bell(delta / select(.012, .175, delta > 0.));
    let hue = clamp(delta * 5.6, 0., 1.);
    let tint = mix(mix(vec3f(.12, 1., .83), vec3f(.14, .57, 1.), smoothstep(0., .52, hue)),
                   vec3f(.80, .28, 1.), smoothstep(.34, 1., hue));
    let core = bell((d + 1.55) / 1.05);
    let pool = bell((d + 2.4) / 8.);
    var result = coat(base, tint, fade * trail * (.78 * core + .22 * pool));
    let echo = bell((d + 4.2 + 2.4 * hue) / .85) * bell((delta - .053) / .050);
    result = coat(result, vec3f(.57, 1., .98), fade * .34 * echo);
    let px = delta * path;
    let spark = bell(px / 9.) * core + .6 * bell(px / 2.1) * pool;
    return coat(result, vec3f(.94, 1., 1.), fade * min(1., spark));
}

// Fold the pointer around its shaft. The short return below the wing
// leaves a clear notch even at the smallest desktop scale.
fn segment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
    let ab = b - a;
    return length(p - a - ab * clamp(dot(p - a, ab) / dot(ab, ab), 0., 1.));
}

fn pointer(p: vec2f) -> f32 {
    let q = vec2f(abs(p.x), p.y);
    let tip = vec2f(0., -12.);
    let wing = vec2f(8.2, 5.5);
    let notch = vec2f(1.9, 3.25);
    let tail = vec2f(1.9, 11.2);
    let edge = min(segment(q, tip, wing), segment(q, wing, notch));
    let stem = min(segment(q, notch, tail), segment(q, tail, vec2f(0., tail.y)));
    let head = (q.y - tip.y) * wing.x >= q.x * (wing.y - tip.y)
        && (q.y - notch.y) * (wing.x - notch.x) <= max(0., q.x - notch.x) * (wing.y - notch.y);
    let shaft = q.x <= tail.x && q.y >= notch.y && q.y <= tail.y;
    return select(1., -1., head || shaft) * min(edge, stem) - 1.35;
}

// Anchor the contact to the desktop while the lens moves into it. A
// running task taps once per cycle. Pausing freezes the light as well.
fn emblem(point: vec2f, t: f32) -> vec4f {
    let running = u.action == 2. || u.action == 3.;
    let time = select(t, 0., u.action == 4.);
    let phase = fract(time * .68);
    let tap = max(select(0., bell((phase - .18) / .095), running), u.ripple * u.ripple);
    let pulse = select(0., max(phase - .18, 0.) / .82, running);
    let axis = vec2f(.839, .544);
    let origin = point - vec2f(1.6, 1.4);
    let local = vec2f(dot(origin, vec2f(axis.x, -axis.y)), dot(origin, axis.yx));
    let r = length(local + vec2f(0., 16.));
    let p = local + vec2f(0., 2.7 * tap);
    let d = pointer(p);
    let cyan = vec3f(.12, .91, 1.);
    let blue = vec3f(.13, .36, .97);
    let violet = vec3f(.73, .39, 1.);
    let pearl = vec3f(.95, 1., 1.);
    let wave = (1. - pulse) * smoothstep(0., .09, pulse);
    let ring = inside(abs(r - 4. - 8. * pulse) - .72) * wave;
    let glow = bell(r / 4.4) * (.39 + .36 * tap + .12 * sin(time * 2.1));
    var layer = vec4f(cyan, 1.) * max(glow, ring);
    layer = coat(layer, blue, .72 * inside(r - 2.2));
    layer = coat(layer, pearl, inside(r - 1.36));
    layer = coat(layer, vec3f(.075, .08, .34), .24 * bell(pointer(p - vec2f(.4, 1.1)) / 1.35));
    let spectrum = smoothstep(-7., 9., p.y + p.x * .85 + 2.2 * sin(time));
    let tint = mix(cyan, violet, spectrum);
    let glint = bell((p.y + .63 * p.x - 10. * sin(time * 1.1)) / 3.8);
    let rim = bell((d + .65) / .82);
    // Leave the core open. A second narrow strip of color just under the
    // bright bevel gives the arrow thickness on pale and dark backgrounds.
    let edge = bell((d + 1.5) / 1.15);
    let face = mix(blue, tint, .34 + .42 * edge);
    layer = coat(layer, face, inside(d) * (.16 + .41 * edge));
    let facet = bell((p.x + .24 * p.y + 1.6) / 1.1);
    let light = .89 * rim + .28 * glint + .23 * facet;
    return coat(layer, pearl, inside(d) * min(1., light));
}

// The primary symbol paths share a 40-unit grid. A bent arrow signals a
// change of direction within a task. Values match Action.
fn symbol(p: vec2f, t: f32) -> f32 {
    var mark = 30.;
    if u.action == 6. {
        // Finishing dictation inserts text. Only the send arrow submits.
        mark = min(segment(p, vec2f(-7., 0.), vec2f(-2.5, 5.)),
                   segment(p, vec2f(-2.5, 5.), vec2f(7., -5.))) - 1.45;
    } else if u.action == 4. {
        // The optical center of a play triangle lies left of its bounds.
        let q = vec2f(p.x, abs(p.y));
        let edge = vec2f(-11., 6.6);
        let v = q - vec2f(7., 0.);
        let side = length(v - edge * clamp(dot(v, edge) / dot(edge, edge), 0., 1.));
        let left = length(q - vec2f(-4., min(q.y, 6.6)));
        let outside = max(-p.x - 4., dot(v, vec2f(.6, 1.)));
        mark = sign(outside) * min(left, side) - 1.85;
    } else if u.action == 3. {
        mark = box(p, vec2f(7.2), 2.25);
    } else if u.action == 2. {
        let centerline = vec2f(-1.5, 2.);
        let q = p - centerline;
        var shaft = abs(length(q) - 5.);
        if q.x >= 0. {
            shaft = length(q - vec2f(min(q.x, 9.5), -5.));
        } else if q.y >= 0. {
            shaft = length(q - vec2f(-5., min(q.y, 6.)));
        }
        let tip = vec2f(8. - p.x, abs(p.y + 3.));
        let head = length(tip - vec2f(clamp(.5 * (tip.x + tip.y), 0., 5.5)));
        mark = min(head, shaft) - 1.24;
    } else if u.action == 1. || u.action == 5. {
        let q = vec2f(abs(p.x), p.y);
        let e = q - vec2f(0., -8.);
        let tip = length(e - vec2f(clamp(.5 * (e.x + e.y), 0., 7.)));
        mark = min(tip, length(q - vec2f(0., clamp(p.y, -7., 8.)))) - 1.22;
    } else {
        for (var i = -2; i <= 2; i++) {
            let fi = f32(i);
            let h = 2. + 5.5 * bell(fi + .6) + 3.8 * bell(1.5 * (fi - 1.));
            let v = mix(h, 5. + 3.9 * sin(8. * t + fi * 2.2), u.hover * .62);
            mark = min(mark, length(vec2f(p.x - fi * 4.3, max(abs(p.y) - v, 0.))) - 1.22);
        }
    }
    return mark;
}

// Smaller, more strongly curved glass above the clear bar. Pigment collects
// under the glyph so its polished surface stays readable over white windows.
fn button(point: vec2f, base: vec4f, t: f32) -> vec4f {
    let radius = u.buttonRadius + max(u.hover, 1.5 * u.fileHover);
    let d = length(point) - radius;
    let shadow = bell((length(point - vec2f(0., 2.)) - radius + .7) / 3.1);
    let under = coat(base, vec3f(.08, .12, .39), .15 * shadow);
    if d > 1. { return under; }
    let p = point / radius;
    let top = clamp(.5 - .5 * dot(p, vec2f(.58, .81)), 0., 1.);
    let edge = bell(d / 4.);
    let violet = vec3f(.63, .52, .95);
    let cyan = vec3f(.37, .87, 1.);
    let blue = vec3f(.29, .50, .87);
    let hue = smoothstep(-.55, .95, p.x - .48 * p.y + .28 * sin(t * 1.4));
    let tint = mix(mix(blue, violet, hue), vec3f(.06, .54, .84), u.fileHover);
    var lens = coat(base, tint, .09 * u.hover + .15 * edge);
    let reflection = bell((p.y + .36 + .24 * p.x - .24 * p.x * p.x) / .20);
    lens = coat(lens,vec3f(.94,.99,1.),.12*reflection);
    let pool = bell((d + 2.2) / 2.45) * (1. - top);
    lens = coat(lens, mix(cyan, vec3f(.91, .74, 1.), hue), .48 * pool);
    let gleam = abs(dot(p, vec2f(.58, .81)));
    let specular = bell((d + .75) / .82) * (.25 + .64 * gleam * gleam);
    let crown = bell((p.y + .78 - .55 * p.x * p.x) / .18);
    lens = coat(lens, vec3f(1.), min(specular + .51 * top * crown, 1.));
    // Bring the two crossed strokes into view in place of the action
    // glyph. The control itself stays anchored during a native drag.
    let q = abs(point);
    let plus = length(vec2f(max(max(q.x, q.y) - 6.6, 0.), min(q.x, q.y))) - 1.15;
    let mark = mix(symbol(p * 20., t) * radius / 20., plus, u.fileHover);
    let outline = .51 * bell((mark - .4) / 1.48);
    lens = coat(lens, vec3f(.10,.18,.49), outline);
    let pearl = mix(vec3f(.73, .93, 1.), vec3f(1.), smoothstep(-.45, .25, -p.y));
    // The wide stop and resume shapes transmit the desktop through
    // their center. The narrower arrow and waveform keep a clear stroke.
    let fill = select(.9, .34, (u.action == 3. || u.action == 4.) && u.fileHover < .5);
    lens = coat(lens, pearl, inside(mark - .12) * mix(fill,1.,bell((mark+.5)/.93)));
    let strength = select(1., .43 + .57 * u.fileHover, u.action == 5.);
    return mix(under, lens, inside(d) * strength);
}

fn nativeVoice() -> bool {
    return u.voice == 2. || u.voice == 4. || u.voice == 5.;
}

// A compact switch sits to the left of the primary action. Its glyph
// describes the available transition: speak, return to typing, or cancel.
fn speech(p: vec2f, base: vec4f) -> vec4f {
    let d = length(p) - 14.;
    var mark = 20.;
    if nativeVoice() {
        let edge = abs(box(p, vec2f(7.7, 5.5), 1.9)) - .65;
        let dotX = p.x - 3.3 * clamp(round(p.x / 3.3), -1., 1.);
        let keys = length(vec2f(dotX, p.y + 1.7)) - .83;
        let space = box(p - vec2f(0., 1.8), vec2f(4., .68), .6);
        mark = min(edge, min(keys, space));
    } else if u.voice == 3. {
        let q = abs(p);
        mark = length(q - vec2f(clamp(.5 * (q.x + q.y), 0., 4.25))) - 1.1;
    } else {
        let i = clamp(round(p.x / 3.), -2., 2.);
        let h = 1.5 + 4.6 * bell(i + .65) + 2.9 * bell(1.5 * (i - 1.));
        mark = length(vec2f(p.x - i * 3., max(0., abs(p.y) - h))) - .91;
    }
    var layer = coat(base, vec3f(.68, .87, 1.), .26 * bell((d + 1.4) / 1.6));
    layer = coat(layer, vec3f(1.), (.44 - .015 * p.y) * bell((d + .5) / .78));
    layer = coat(layer, vec3f(.05, .11, .38), .56 * bell((mark - .24) / 1.42));
    return coat(layer, vec3f(.95, 1., 1.), inside(mark));
}

// Four bilinear samples span the stroke on both diagonals. The peak
// preserves fine edges, while the mean softens the shadow of small type.
fn inkEdge(label: vec2f, size: vec2f) -> vec2f {
    let at = label / size;
    let delta = vec2f(.72 * u.scale) / size;
    let other = vec2f(delta.x, -delta.y);
    let corners = vec4f(textureSampleLevel(ink, linear, at + delta, 0.).r,
                        textureSampleLevel(ink, linear, at - delta, 0.).r,
                        textureSampleLevel(ink, linear, at + other, 0.).r,
                        textureSampleLevel(ink, linear, at - other, 0.).r);
    let peak = max(corners.xy, corners.zw);
    return vec2f(max(peak.x, peak.y), dot(corners, vec4f(.25)));
}

// An unavailable image and a fixed text color both need a fine opposite
// edge. Keep that edge on the glyph, never across the transparent lens.
fn popupLetter(layer: vec4f, pixel: vec2f, light: vec3f, alpha: f32) -> vec4f {
    var base = layer;
    if uniformInk() || u.stale > .5 {
        let fringe = inkEdge(pixel, vec2f(textureDimensions(ink)));
        let lightInk = uniformInk() && u.darkTheme > .5;
        let under = select(vec3f(1.), vec3f(.02,.03,.06), lightInk);
        let opacity = select(min(.93, .77 * fringe.x + .43 * fringe.y),
                             .12 * fringe.x, u.frosted > .5);
        base = coat(base, under, opacity);
    }
    return coat(base, popupInk(light), alpha);
}

// A cool edge behind the pearly strokes keeps small type visible even
// when the live desktop underneath the lens is white. Sample the same
// rasterized mask as the editor, only within the bounds of the label.
fn glassLabel(base: vec4f, y: f32, label: vec2f, size: vec2f) -> vec4f {
    if any(label < vec2f(0.)) || any(label >= size) { return base; }
    let coverage = textureLoad(ink, vec2i(label), 0).r;
    if uniformInk() { return popupLetter(base, label, vec3f(0.), coverage); }
    let edge = inkEdge(label, size);
    let outline = min(.76, .35 * max(edge.x, coverage) + .83 * edge.y);
    let layer = coat(base, vec3f(.05, .11, .38), outline);
    let pearl = mix(vec3f(.72, .93, 1.), vec3f(1.), smoothstep(-7., 3., -y));
    return coat(layer, pearl, coverage);
}

// The newest sample is at the right edge. Both widths have the same
// time scale, independent of refresh rate and animation phase.
fn waveform(p: vec2f, base: vec4f) -> vec4f {
    let radius = (u.wave.y - u.wave.x) * .5;
    let count = clamp(floor((radius - 2.) / 5.), 1., 15.);
    let i = clamp(round(p.x / 5.), -count, count);
    let x = i / count;
    let edge = 1. - smoothstep(.72, 1.15, abs(x));
    let offset = p.x - i * 5.;
    // A quiet dotted line signals that the next utterance needs a tap.
    // No animated levels or ticking clock while waiting.
    if u.voice == 4. {
        let side = abs(i * 5.);
        let fade = edge * smoothstep(7., 15., side - u.caret / u.scale);
        let d = length(vec2f(offset, p.y)) - 1.13;
        let ink = coat(base, vec3f(.14, .22, .6), .32 * fade * bell(d / 1.25));
        return coat(ink, vec3f(.86, .97, 1.), .76 * fade * inside(d));
    }
    let slot = 31u - u32(count - i);
    let level = u.bars[slot / 4u][slot % 4u];
    let h = .55 + select(12.8, 8.6, u.voice == 3.) * edge * level;
    let d = length(vec2f(offset, max(0., abs(p.y) - h))) - 1.38;
    let tint = mix(vec3f(.29, .95, 1.), vec3f(.84, .64, 1.), smoothstep(-.85, .91, x));
    // Fade each halo within its own pitch. Adjacent bars can have very
    // different heights and would otherwise leave a vertical seam.
    let halo = 1. - smoothstep(1.5, 2.5, abs(offset));
    var layer = coat(base, vec3f(.07, .16, .55), .60 * halo * bell((d - .22) / 1.48));
    layer = coat(layer, tint, .21 * edge * halo * bell(d / 3.6));
    let shine = .44 - .025 * p.y + .2 * bell((offset + .5) / .55);
    return coat(layer, mix(tint, vec3f(1.), shine), inside(d));
}

// Two opening quotation marks link the history action, inline chip and
// tilted tile even when the preview contains no picture.
fn quoteMark(p: vec2f) -> f32 {
    let q = p - vec2f(select(-6.,6.,p.x > 0.), 0.);
    let bowl = length(q - vec2f(0., 3.6)) - 4.6;
    let curve = segment(q, vec2f(-2.3, 2.), vec2f(-1.4,-3.2)) - 2.;
    let tip = segment(q, vec2f(-1.4,-3.2), vec2f(3.3,-8.)) - 1.9;
    return min(bowl, min(curve,tip));
}

// Tile and inline glyphs use the same 40-unit drawing grid. The small
// icons omit fine details that would collapse below one physical pixel.
fn artwork(p: vec2f, kind: f32, small: bool) -> vec3f {
    var high = vec3f(.52, .95, .98);
    var mid = vec3f(.10, .65, .78);
    var low = vec3f(.05, .34, .72);
    let white = vec3f(.995, 1., 1.);
    var symbolD = 30.;
    var fold = 0.;
    if kind == 1. {
        high = vec3f(.52, .90, 1.);
        mid = vec3f(.05, .56, .89);
        low = vec3f(.31, .28, .89);
        let sun = length(p - vec2f(5.6, -8.)) - 3.9;
        let peaks = min(abs(p.x + 6.) * 1.31 - 5., abs(p.x - 7.) * 1.1 + .1);
        symbolD = min(sun, max(peaks - p.y, p.y - 10.));
    } else if kind == 2. {
        high = vec3f(1., .77, .71);
        mid = vec3f(.97, .30, .55);
        low = vec3f(.64, .13, .56);
        let j = clamp(round(p.x / 5.2), -2., 2.);
        let h = 4. + 6. * bell(j + .7) + 4.4 * bell((j - 1.) * 1.6);
        symbolD = length(vec2f(p.x - j * 5.2, max(0., abs(p.y) - h))) - select(1.18, 1.48, small);
    } else if kind == 3. {
        high = vec3f(.82, .71, 1.);
        mid = vec3f(.57, .36, .96);
        low = vec3f(.25, .21, .81);
        let v = vec2f(p.x, abs(p.y));
        let side = segment(v, vec2f(-5.6, 8.), vec2f(7.8, 0.));
        let left = length(v - vec2f(-5.6, min(v.y, 8.)));
        let outside = max(-p.x - 5.6, v.y + (p.x - 7.8) * (8. / 13.4));
        symbolD = sign(outside) * min(side, left) - 1.4;
    } else if kind == 4. {
        high = vec3f(.49, .95, 1.);
        mid = vec3f(.27, .52, .96);
        low = vec3f(.54, .31, .91);
        symbolD = quoteMark(p);
    } else if small {
        let row = clamp(round(p.y / 8.), -1., 1.);
        symbolD = length(vec2f(p.x - clamp(p.x, -10., select(10., 3., row > 0.)), p.y - row * 8.)) - 1.6;
    } else {
        let sheet = max(box(p, vec2f(9.1,12.1), 2.), .707 * (p.x - p.y - 14.1));
        fold = inside(max(2.1 - p.x, p.y + 5.1));
        let row = clamp(round((p.y - 2.) / 4.), -1., 1.);
        let line = length(vec2f(p.x - clamp(p.x, -5., select(5., 1., row > 0.)), p.y - 2. - 4. * row));
        symbolD = max(sheet, .84 - line);
    }
    let v = clamp(.47 + dot(vec2f(.16, .97), p) / 40., 0., 1.);
    var base = mix(mix(high, mid, min(v * 2., 1.)), low, max(v * 2. - 1., 0.));
    base += vec3f(.11 * bell(length(p + vec2f(6., 11.)) / 10.));
    let mark = inside(symbolD * select(1., .40, small));
    return mix(base, mix(white, high, .83 * fold), mark);
}

fn attachment(frag: vec2f, item: Item) -> vec4f {
    let point = (frag - vec2f(0., u.centerY)) / u.scale - item.center;
    let white = vec3f(1.);
    if item.card < .5 {
        let x = frag.x - u.textOrigin.x;
        if x < 0. || x >= u.textWidth {return vec4f(0.);}
        let d = box(point, vec2f(item.halfWidth, 11.), 9.);
        // Keep the hover tint near the contrast brush's crossover.
        // Otherwise the extra blue can invert parts of a single name.
        let frost = mix(vec3f(.55, .74, 1.), vec3f(.19, .505, .89), item.lift);
        var layer = vec4f(frost, 1.) * ((.19 + .12 * item.lift) * inside(d));
        let edge = (.51 + .28 * item.lift) * bell((d + .47) / .54);
        layer = coat(layer, white, edge);
        let q = point + vec2f(item.halfWidth - 12., 0.);
        if abs(q.x) < 9. {
            let rect = box(q, vec2f(8.), 4.6);
            layer = coat(layer, artwork(q * 2.5, item.kind, true), inside(rect));
        }
        return layer;
    }
    // Draw a premultiplied layer across both sides of the rim. Its
    // shadow falls on the lens above and on the desktop below.
    let a = item.angle * (1. - item.lift);
    let basis = vec2f(cos(a), sin(a));
    let v = point + vec2f(0., 3. * item.lift);
    let q = vec2f(dot(v, basis), dot(v, vec2f(-basis.y, basis.x)));
    let halfSide = item.halfWidth;
    let d = box(q, vec2f(halfSide), 9.);
    let s = max(0., box(q - vec2f(0., 2.), vec2f(halfSide - .75), 9.));
    let shadow = .18 * bell(s / 4.8) + .19 * bell(s / 1.65);
    var layer = vec4f(.04, .06, .20, 1.) * shadow;
    if d < 1. {
        var face = artwork(q, item.kind, false);
        if item.photo >= 0. {
            let dims = vec2f(textureDimensions(photos));
            let at = clamp((q / u.cardSide + .5) * dims.y, vec2f(.5), vec2f(dims.y - .5));
            let uv = (vec2f(item.photo * dims.y, 0.) + at) / dims;
            let photo = textureSampleLevel(photos, linear, uv, 0.);
            face = mix(vec3f(.87,.92,.99), photo.rgb, photo.a);
        }
        let arc = abs(length(q - vec2f(1., 2.)) - 19.);
        let shine = bell(arc / .48) * smoothstep(16., 25., -q.x - q.y);
        let bottom = .20 * bell((q.y - 17.1 + .005 * q.x * q.x) / 1.35);
        face = mix(face, white, .43 * shine + bottom);
        face = mix(face, white, .90 * (1. - inside(d + 1.12)));
        layer = coat(layer, face, inside(d));
    }
    if item.lift > .02 {
        let close = point - vec2f(15., -18.);
        let r = length(close);
        let cross = segment(abs(close), vec2f(0.), vec2f(2.3)) - .72;
        layer = coat(layer, vec3f(.13, .18, .34), .87 * item.lift * inside(r - 6.6));
        layer = coat(layer, white, item.lift * max(.76 * bell((r - 6.1) / .65), inside(cross)));
    }
    return layer;
}

// A fixed tip and an independent ripple. Flow changes the optical
// thickness of the bevel, never the silhouette or click location.
fn glassCursor(q: vec2f, base: vec4f) -> vec4f {
    var layer = base;
    let cyan = vec3f(.08, .93, 1.);
    let pearl = vec3f(.96, 1., 1.);
    let lilac = vec3f(.80, .56, 1.);
    let remaining = u.gesture.z;
    if remaining > 0. {
        let r = length(q - u.gesture.xy);
        let d = r - (2. + 23. * (1. - remaining * remaining));
        let ring = mix(cyan, lilac, .5 + .5 * sin(.18 * r));
        layer = coat(layer, vec3f(.04, .13, .36), .27 * remaining * bell((d - .9) / 1.6));
        layer = coat(layer, ring, remaining * (.43 * bell(d / 3.6) + .35 * inside(abs(d) - 1.)));
        layer = coat(layer, pearl, remaining * .91 * inside(abs(d + .35) - .56));
    }
    let v = q - u.exhibit.zw;
    if u.gesture.w == 0. || any(abs(v) > vec2f(32.)) { return layer; }
    let axis = vec2f(.8660254, .5);
    let p = vec2f(dot(v, vec2f(axis.x, -axis.y)), dot(v, axis.yx) - 13.35);
    let d = pointer(p);
    let shade = max(0., pointer(p - vec2f(-.45, 1.45)));
    layer = coat(layer, vec3f(.025, .04, .19), .33 * bell(shade / 1.95));
    layer = coat(layer, vec3f(.025, .08, .33), .72 * inside(d - .85));
    let wave = .5 + .5 * sin(.24 * p.y + .19 * p.x - 2.4 * u.time);
    let color = mix(cyan, lilac, wave);
    let edge = bell((d + 1.9) / 1.4);
    let facet = smoothstep(-.8, .6, p.x + .13 * p.y);
    let transmitted = mix(base.rgb, vec3f(.14, .31, .83), .22 + .32 * facet);
    let face = mix(transmitted, color, .22 + .49 * edge);
    let glint = bell((p.y + .61 * p.x - 14. * sin(1.65 * u.time)) / 2.6);
    let ridge = bell((p.x + .13 * p.y + .54) / .68);
    let light = .32 * ridge + .36 * glint + .84 * bell((d + .54) / .72);
    layer = coat(layer, mix(face, pearl, min(1., light)), inside(d));
    return coat(layer, pearl, .99 * inside(length(v) - .96));
}

// A single, deeper pool of color separates the primary action from the
// choices. Keep the label crisp by lighting the lens beneath the ink
// instead of tracing a second outline around each letter.
fn submitButton(p: vec2f, frag: vec2f, base: vec4f) -> vec4f {
    let d = box(p, vec2f(50., 17.), 17.);
    let enabled = u.action == 1.;
    let lit = enabled && u.exhibit.y == 6.;
    let inkBlue = vec3f(.16, .20, .39);
    let edge = box(p - vec2f(0., 2.2), vec2f(49., 16.), 16.);
    let under = coat(base, inkBlue, select(.025, .17, enabled) * bell(max(0., edge) / 3.8));
    if d > 1. { return under; }
    let hue = smoothstep(-50., 48., p.x + .58 * p.y);
    let tint = mix(vec3f(.17, .38, .78), vec3f(.37, .31, .75), hue);
    // The return arrow and its label share a capsule. Give dark uniform
    // ink a lighter blue face so the enabled state keeps its contrast.
    let darkLabel = uniformInk() && u.darkTheme < .5;
    let face = mix(select(vec3f(.22, .26, .40), tint, enabled),
                   vec3f(.83,.93,1.), select(0., .72, darkLabel));
    var lens = coat(under, face, select(.40, .80, enabled));
    let light = .5 - p.y / 34.;
    let glint = bell((p.x + 33. + p.y * .75) / 24.);
    let sheen = .12 * light * light + .07 * glint + select(0., .085, lit);
    lens = coat(lens, vec3f(.87, .94, 1.), sheen);
    let reflection = .11 + .27 * light + .15 * glint;
    lens = coat(lens, vec3f(.94, .99, 1.), reflection * bell((d + .7) / .85));

    // The return glyph shares the label baseline and its entire capsule
    // is clickable. The short curved elbow keeps it distinct from Back.
    let arrow = p - vec2f(26., 0.);
    let turn = arrow - vec2f(3., -.5);
    let elbow = abs(length(max(turn, vec2f(0.))) - 2.5);
    let shaft = min(segment(arrow, vec2f(5.5, -4.5), vec2f(5.5, -.5)),
                    segment(arrow, vec2f(3., 2.), vec2f(-5., 2.)));
    let head = segment(vec2f(arrow.x, abs(arrow.y - 2.)), vec2f(-5., 0.), vec2f(-1.8, 3.2));
    let mark = min(head, min(shaft, select(10., elbow, all(turn > vec2f(0.))))) - .82;
    let coverage = max(textureLoad(ink, vec2i(frag), 0).r, .94 * inside(mark));
    let label = select(vec3f(1.), themeInk(), uniformInk());
    lens = coat(lens, label, coverage * select(.48, 1., enabled));
    return mix(under, lens, inside(d));
}

// Choice rows are clear at rest. A broad, shallow reflection follows
// the current selection, leaving the gaps and unused rows transparent.
fn highlight(base: vec4f, d: f32, top: f32, chosen: bool) -> vec4f {
    let pearl = vec3f(.95, .98, 1.);
    let shadow = vec3f(.19, .23, .39);
    let glint = bell((d + .7) / .9) * (.05 + .19 * top);
    var lens = coat(base, shadow, .06 * bell((d - .4) / 2.2));
    lens = coat(lens, vec3f(.75, .83, 1.), (.12 + .07 * top) * inside(d));
    lens = coat(lens, pearl, glint);
    return mix(base, lens, select(.5, 1., chosen));
}

// The recorder uses the same sampled or live lens and adaptive glyphs as
// the menu. The meter is actual captured PCM. Never animate fake speech
// when waiting for a device or looking at a paused recording.
fn userVoice(q: vec2f, base: vec4f) -> vec4f {
    var layer = base;
    let local = q - vec2f(select(244.,210.,u.exhibit.z>.5),169.);
    if abs(local.x) < 80. && abs(local.y) < 22. {
        layer = waveform(local, layer);
    }
    let started = u.voice != 4.;
    let recording = u.voice == 2.;
    if u.exhibit.z > .5 && abs(q.y-215.) < 23. {
        let center = select(244., 99., started);
        let half = select(96., 69., started);
        let pt = q - vec2f(center, 215.);
        let d = box(pt, vec2f(half,18.),18.);
        let accent = mix(vec3f(.16,.85,1.),vec3f(.66,.47,.98),clamp(.5+.5*pt.x/half,0.,1.));
        layer = coat(layer, accent, .15*inside(d)+.4*bell((d+.65)/.95));
        if !started {
            let key = box(pt-vec2f(41.5,0.),vec2f(27.,10.5),6.);
            layer = coat(layer,vec3f(.88,.95,1.),.10*inside(key)+.30*bell((key+.5)/.65));
        }
        if recording {
            let dot = length(pt+vec2f(half-18.,0.))-3.6;
            layer = coat(layer,vec3f(1.,.33,.39),inside(dot));
            layer = coat(layer,vec3f(1.,.84,.88),.7*bell((dot+.3)/.7));
        }
        if u.exhibit.y > .5 {
            let save = q - vec2f(379.,215.);
            let sd = box(save, vec2f(79.,18.),18.);
            layer = coat(layer, vec3f(.28,.78,1.),.18*inside(sd)+.38*bell((sd+.6)/.95));
        }
    }
    if u.gesture.z > 0. {
        let point = q - u.gesture.xy;
        let h = select(14.,18.,u.gesture.y>200.);
        layer = highlight(layer,box(point,vec2f(u.gesture.z,h),h),clamp(.5-point.y/(2.*h),0.,1.),true);
    }
    return layer;
}

// The result image uses a 416 × 156 viewport. The swatches change the
// preview locally, preserving the original texture and its aspect ratio.
fn showcase(q: vec2f, base: vec4f) -> vec4f {
    let panel = vec2f(228., 98.);
    let size = vec2f(416., 156.);
    let dist = box(q - panel, size * .5, 18.);
    let pearl = vec3f(.98, .99, 1.);
    let shadow = vec3f(.10, .13, .25);
    var layer = base;
    if dist < 7. {
        // A small contact shadow under the picture separates its edge
        // from the surrounding desktop without outlining the landscape.
        layer = coat(layer, shadow, .12 * bell((dist - .3) / 3.3));
        if dist > 1. { return layer; }
        let uv = (q - panel) / size + .5;
        var photo = textureSampleLevel(photos, linear, uv, 0.).rgb;
        if u.exhibit.x > 1. {
            let light = luminance(photo);
            let sky = mix(vec3f(.015, .06, .19), vec3f(.29, .47, .95), light);
            let cool = mix(sky, vec3f(.88, 1., 1.), smoothstep(.45, 1., light) * .89) + .25 * (photo - light);
            photo = mix(photo, cool, u.exhibit.x - 1.);
        }
        layer = coat(layer, photo, inside(dist));
        layer = coat(layer, pearl, .18 * bell((dist + .5) / .62));
        if u.lights.w > 0. { return layer; }
        let delta = q - vec2f(410., 46.);
        let close = length(delta) - 13.;
        layer = coat(layer, shadow, inside(close) * select(.38, .57, u.exhibit.y == 4.));
        layer = coat(layer, pearl, .14 * bell((close + .6) / .9));
        let cross = segment(abs(delta), vec2f(0.), vec2f(3.65)) - .82;
        layer = coat(layer, pearl, inside(cross));
        return layer;
    }
    // The active row is independent of the image palette. Typing into
    // the final row must not change the picture under discussion.
    return options(q, layer, 3., true);
}

// The last row is always an editable answer. Use the same glass, selection
// and caret for model questions and the local two-swatch example.
fn options(q: vec2f, base: vec4f, rows: f32, preview: bool) -> vec4f {
    let pearl = vec3f(.98, .99, 1.);
    let shadow = vec3f(.10, .13, .25);
    var layer = base;
    let stepY = 42.;
    let row = clamp(round((q.y - u.info.x) / stepY), 0., rows - 1.);
    let local = q - vec2f(228., u.info.x + row * stepY);
    if abs(local.y) < 21. {
        let d = box(local, vec2f(208., 19.), 15.);
        let selected = u.hover == row + 1.;
        let lit = u.exhibit.y == row + select(10., 1., preview);
        if selected || lit {
            layer = highlight(layer, d, .5 - local.y / 38., selected);
        }
        let spot = local + vec2f(187., 0.);
        let end = local - vec2f(187., 0.);
        if row < rows - 1. {
            // The palette samples carry the warm and cool hues. Keep
            // their reflections directional and the outer edge quiet.
            let tone = smoothstep(-8., 8., spot.y + .5 * spot.x);
            let warm = mix(vec3f(1., .85, .58), vec3f(.95, .44, .56), tone);
            let cool = mix(vec3f(.52, .89, .98), vec3f(.39, .44, .90), tone);
            let disc = length(spot) - 7.4;
            let reflection = bell(length(spot + vec2f(2.5, 3.7)) / 3.);
            layer = coat(layer, shadow, .14 * bell((disc - .4) / 1.75));
            let accent = mix(vec3f(.28,.75,.96), vec3f(.62,.54,.92), tone);
            layer = coat(layer, select(accent, select(warm, cool, row == 1.), preview), inside(disc));
            layer = coat(layer, pearl, .31 * bell((disc + .5) / .72) + .32 * reflection);
        } else {
            // The line icon and the swatches share an optical center.
            let pen = vec2f(spot.x - spot.y, spot.x + spot.y) * .7071;
            let tip = max(abs(pen.y) - (pen.x + 8.) * .64, -pen.x - 8.);
            let pencil = max(box(pen, vec2f(7.8, 1.7), .7), max(tip, .68 - abs(pen.x - 4.1)));
            layer = coat(layer, shadow, .36 * bell(pencil / 1.35));
            layer = coat(layer, pearl, .9 * inside(pencil));
            if selected && abs(local.y) < 10. {
                let x = q.x * u.scale;
                if x >= min(u.anchor, u.caret) && x < max(u.anchor, u.caret) {
                    layer = coat(layer, vec3f(.16, .50, 1.), .38);
                }
                if x >= u.composition.x && x < u.composition.y && local.y > 8.4 {
                    layer = coat(layer, vec3f(.22, .54, 1.), .91);
                }
                let cursor = abs(x - u.caret) - .74 * u.scale;
                layer = coat(layer, shadow, .46 * u.blink * bell(cursor / 1.4));
                layer = coat(layer, vec3f(.71, .96, 1.), u.blink * inside(cursor / u.scale));
            }
        }
        if selected && u.action == 1. {
            let a = segment(end, vec2f(-4., .1), vec2f(-1.2, 2.8));
            let b = segment(end, vec2f(-1.2, 2.8), vec2f(4., -2.8));
            let check = min(a, b) - .95;
            let disc = length(end) - 8.1;
            layer = coat(layer, vec3f(.30, .39, .76), .84 * inside(disc));
            layer = coat(layer, pearl, .32 * bell((disc + .5) / .79));
            layer = coat(layer, pearl, inside(check));
        }
    }
    return layer;
}

// Echo the timeline's vertical rail. Alternating the event marks keeps
// the small silhouette distinct from a bulleted list and from the row
// of live page markers. Cut the center out of the whole shape so neither
// the rail nor a branch fills the ring at the smallest display scale.
fn timelineIcon(p: vec2f) -> f32 {
    let end = vec2f(p.x, abs(p.y) - 6.5);
    let rail = max(abs(p.x) - .75, end.y);
    let nodes = min(length(end) - 1.9, length(p) - 3.1);
    let outer = segment(end, vec2f(0.), vec2f(6.9, 0.)) - .8;
    let middle = segment(p, vec2f(-6.9, 0.), vec2f(0.)) - .8;
    return max(1.5 - length(p), min(min(rail, nodes), min(outer, middle)));
}

// Both floating headers sit above the card in the same desktop texture.
// Bend the sample over a shorter distance at these small rounded ends.
// Live popups get their blur from the compositor and have no local sample.
fn headerLight(p: vec2f, uv: vec2f, n: vec2f, d: f32) -> vec3f {
    if separateInk() { return vec3f(0.); }
    return behind(uv - (n * bell(d / 3.5) * 6. + p * .02) * u.scale / u.pixels);
}

// The right lens holds Close all on live stacks and Quote in history.
// Its label uses the card's local contrast mask. Keep the colored page
// markers out of that mask so the compositor cannot recolor them.
fn toolbar(pixel: vec2f, mask: bool) -> vec4f {
    let point = pixel / u.scale;
    let stack = u.pages.x > 1.;
    let radius = u.buttonRadius;
    let actionWidth = u.toolbar.w;
    let actionX = u.pixels.x / u.scale - u.toolbar.x - actionWidth;
    let action = point.x > actionX - actionWidth - 1.;
    if stack && !action {
        if mask { return vec4f(0.); }
        let middle = vec2f(u.pixels.x / u.scale, u.pageTop) * .5;
        return pageStrip(point - middle, pixel / u.pixels);
    }
    // The optional player grows inward so the quote target stays
    // under the pointer when alternating between pictures and recordings.
    let nav = point.x < u.toolbar.y + 1.;
    if !nav && !action && u.toolbar.z == 0. { return vec4f(0.); }
    let center = select(select(u.toolbar.z, actionX, action), (u.toolbar.x + u.toolbar.y)*.5, nav);
    let halfWidth = select(actionWidth, (u.toolbar.y - u.toolbar.x)*.5, nav);
    let p = point - vec2f(center, u.pageTop*.5);
    let normal = p - vec2f(clamp(p.x, radius - halfWidth, halfWidth - radius), 0.);
    let d = length(normal) - radius;
    if d > 1. { return vec4f(0.); }
    var coverage = textureLoad(ink, vec2i(pixel), 0).r;
    var hover = 0.;
    var accent = 0.;
    let playing = u.exhibit.x == -2.;
    if stack {
        hover = select(0., 1., u.exhibit.y == 3.);
    } else if nav {
        let dx = point.x - u.toolbar.x;
        let col = clamp(floor(dx / (2.*radius)), 0., 2.) - 1.;
        let pt = vec2f(dx - (3. + col * 2.)*radius, p.y);
        let timeline = col == 0.;
        let enabled = timeline || (u32(u.exhibit.w) & select(1u, 2u, col > 0.)) != 0u;
        let index = select(select(10., 11., col > 0.), 8., timeline);
        if enabled && u.exhibit.y == index { hover = inside(length(pt) - 13.); }
        var glyph: f32;
        if timeline {
            glyph = timelineIcon(pt);
        } else {
            glyph = segment(vec2f(pt.x * col, abs(pt.y)), vec2f(-2.3, 4.6), vec2f(2.3, 0.)) - .96;
        }
        let divider = box(vec2f(dx - radius * 6., p.y), vec2f(.48, 7.), .48);
        coverage = max(max(coverage * .90, inside(divider)*.20),
                       inside(glyph) * select(.26, .93, enabled));
    } else {
        let icon = p + vec2f(20., 0.);
        if action {
            coverage = max(coverage, .91 * inside(quoteMark(icon/.55)*.55));
        } else {
            let triangle = max(-icon.x-3.1, .49*icon.x + .87*abs(icon.y)-2.7);
            accent = inside(select(triangle, box(icon, vec2f(4.4), 1.45), playing));
        }
        if u.exhibit.y == select(9., 12., action) { hover = 1.; }
    }
    // The live compositor supplies contrast for the mask. Leave the
    // colored play/stop symbol in the glass pass so the mask cannot
    // replace its state color when a window moves underneath it.
    if mask { return vec4f(coverage); }
    let uv = pixel / u.pixels;
    let n = normal / max(.001, length(normal));
    let transmitted = headerLight(p, uv, n, d);
    let base = vec4f(transmitted, 1.) * panelTransmission();
    var lens = polishedRim(base, p, n, d, vec3f(0.));
    lens = coat(lens, vec3f(.86,.93,1.), select(.065, 0., stack) + .17 * hover);
    lens = coat(lens, vec3f(.09,.13,.26), .07 * hover);
    let tone = select(vec3f(.26,.47,.92), vec3f(.96,.32,.44), playing);
    lens = coat(lens, tone, accent);
    if !separateInk() {
        lens = popupLetter(lens, pixel, transmitted, coverage);
    }
    return resolveGlass(lens * inside(d), uv, inside(d));
}

// A separate little lens sits above the card. Its end markers shrink
// when more pages exist beyond the visible range. Marker size changes
// inside each cell, so the other targets never move on hover or selection.
fn pageStrip(p: vec2f, uv: vec2f) -> vec4f {
    let width = u.pages.x * u.pages.w * .5;
    let normal = p - vec2f(clamp(p.x, 6. - width, width - 6.), 0.);
    let d = length(normal) - u.buttonRadius;
    if d > 1. { return vec4f(0.); }
    let pearl = vec3f(.94,.98,1.);
    let inkBlue = vec3f(.065,.11,.25);
    let n = normal / max(.001, length(normal));
    // Keep the gaps as clear as the card. Only the little squares need
    // a dark return for contrast on white, so confine it to their edges.
    let transmitted = headerLight(p, uv, n, d);
    let base = vec4f(transmitted, 1.) * panelTransmission();
    var lens = polishedRim(base, p, n, d, vec3f(0.));
    let slot = clamp(floor((p.x + width) / u.pages.w), 0., u.pages.x - 1.);
    let local = p - vec2f((slot + .5) * u.pages.w - width, 0.);
    let clipped = (slot == 0. && (u32(u.pages.z) & 1u) != 0u) ||
                  (slot == u.pages.x - 1. && (u32(u.pages.z) & 2u) != 0u);
    let current = slot == u.pages.y;
    let hover = u.exhibit.y == 100. + slot;
    let size = select(select(select(3.65,2.45,clipped),4.9,hover),6.55,current);
    let tile = box(local,vec2f(size),size*.58);
    let tone = smoothstep(-7.,7.,local.y + local.x * .57);
    let color = mix(vec3f(.25,.89,1.),vec3f(.55,.42,1.),tone);
    lens = coat(lens,inkBlue,.56*bell((tile-.35)/1.2));
    lens = coat(lens,select(pearl,color,current),inside(tile)*select(.65,.98,current || hover));
    lens = coat(lens,pearl,(.19+.62*(1.-tone))*bell((tile+.58)/.77));
    return resolveGlass(lens*inside(d),uv,inside(d));
}

// Small colored lenses share the backdrop of their host.
// Draw them after the content so the preview photograph is visible
// through the glass. The separate ink plane must never invert a light.
fn trafficLights(q: vec2f, base: vec4f) -> vec4f {
    let delta = q - u.lights.xy;
    let pitch = u.lights.z;
    if abs(delta.y) > 12. || delta.x < -12. || delta.x > (u.lights.w - 1.) * pitch + 12. {
        return base;
    }
    let i = clamp(floor(delta.x / pitch + .5), 0., u.lights.w - 1.);
    let p = delta - vec2f(i * pitch, 0.);
    let r = length(p);
    let hot = u.lightState.x == i + 1.;
    let focus = u.lightState.y == i + 1.;
    let down = hot && u.lightState.z == i + 1.;
    let radius = select(select(7., 7.4, hot), 6.7, down);
    let d = r - radius;
    let pearl = vec3f(1.,.995,.98);
    let dark = vec3f(.05,.055,.09);
    // Confine the return shadow to the lip. An opaque disc or a shared
    // pill behind the three lights would interrupt the sidebar material.
    var layer = coat(base, dark, .21 * bell((length(p-vec2f(0.,.55))-radius)/.85));
    if focus {
        layer = coat(layer, vec3f(.24,.64,1.), .98 * inside(abs(d - 2.3) - .84));
    }
    if d > 1. { return layer; }
    var tint = vec3f(1.,.065,.12);
    if i == 1. { tint = vec3f(1.,.65,.015); }
    if i == 2. { tint = vec3f(.01,.84,.27); }
    let n = p / radius;
    let slope = dot(n,vec2f(.36,.93));
    // Transmit about two thirds of the host through the center. The
    // longer path through the bevel concentrates color at the edge.
    // Keep this in premultiplied alpha so a live compositor can show
    // the actual wallpaper moving underneath, even without a sample.
    let bevel = smoothstep(.42, .97, r / radius);
    let fill = tint * (1. - .085 * bevel - select(0.,.2,down));
    var lens = coat(layer, fill, .34 + .43 * bevel);
    // Broken reflections along opposite arcs preserve the clear center
    // and the tinted rim at 1x. A white ring would wash out the yellow.
    let glint = smoothstep(.18,.92,-slope) * bell((d+.93)/.52);
    let caustic = smoothstep(.22,.86,slope) * bell((d+1.38)/.78);
    lens = coat(lens, pearl, .72 * glint + .48 * caustic);
    layer = mix(layer,lens,inside(d));
    // Hover reveals the whole group, as on a native title bar. Reverse
    // the diagonal arrows when the next action will restore the window.
    if u.lightState.x > 0. || u.lightState.y > 0. {
        var symbol = segment(abs(p),vec2f(0.),vec2f(2.6)) - .78;
        if i == 1. { symbol = box(p,vec2f(3.95,.8),.65); }
        if i == 2. {
            let corner = abs(p.x + p.y);
            let outer = max(abs(p.x),abs(p.y));
            let expand = max(outer - 3.15, 1.1 - corner);
            let shrink = max(outer - 3.9, max(corner - 5., .75 - min(abs(p.x),abs(p.y))));
            symbol = select(expand, max(shrink,-p.x*p.y), u.lightState.w > .5);
        }
        // A fine lit edge helps the dark glyph stay readable over a
        // dark window without filling the lens during a group hover.
        layer = coat(layer, pearl, .45 * bell((symbol - .33)/.44));
        layer = coat(layer, dark, .87 * inside(symbol));
    }
    return layer;
}

// The result surface sizes itself around the content. Its picture is
// fitted as a whole and is never recolored by the sample palette.
fn resultCard(q: vec2f, base: vec4f) -> vec4f {
    var layer = base;
    let shadow = vec3f(.12,.17,.35);
    if u.lights.w == 0. && q.y < 56. {
        let cap = q - vec2f(416., 38.);
        let cross = segment(abs(cap), vec2f(0.), vec2f(3.8)) - .86;
        layer = coat(layer, shadow, select(.19,.4,u.exhibit.y==4.) * inside(length(cap) - 13.));
        layer = coat(layer, vec3f(.98,.99,1.), inside(cross));
        if u.pages.x > 0. {
            let hide = q - vec2f(378.,38.);
            let dash = segment(hide,vec2f(-4.5,0.),vec2f(4.5,0.)) - .95;
            layer = coat(layer, shadow, select(.19,.4,u.exhibit.y==2.) * inside(length(hide) - 13.));
            layer = coat(layer, vec3f(.98,.99,1.), inside(dash));
        }
    }
    if u.info.y > 0. {
        let dims = vec2f(textureDimensions(photos));
        let size = dims * min(398./dims.x, u.info.y/dims.y);
        let pt = q - vec2f(228., 62. + .5*u.info.y);
        let d = box(pt,size*.5,min(14.,min(size.x,size.y)*.5));
        let photo = textureSampleLevel(photos, linear, pt/size+.5,0.);
        layer = coat(layer, photo.rgb, photo.a*inside(d));
    }
    if u.gesture.x > 0. {
        layer = options(q,layer,u.gesture.x,false);
        if u.gesture.z > 0. {
            let pt = q - vec2f(282.,u.gesture.y);
            let dist = length(pt)-16.;
            let recording = u.gesture.z > 1.;
            layer = highlight(layer,dist,clamp(.5-pt.y/32.,0.,1.),recording || u.exhibit.y == 7.);
            let mic = min(box(pt+vec2f(0.,2.),vec2f(3.,5.),3.),
                min(segment(pt,vec2f(0.,4.),vec2f(0.,7.))-.9,
                max(-pt.y,abs(length(pt)-5.5)-.85)));
            let glyph = select(mic,box(pt,vec2f(5.),1.6),recording);
            layer = coat(layer,shadow,.35*bell(glyph/1.6));
            layer = coat(layer,select(vec3f(.46,.59,.89),vec3f(1.,.37,.46),recording),inside(glyph));
        }
    }
    if u.gesture.w > 0. {
        let pos = q - vec2f(436., u.exhibit.z);
        layer = coat(layer,shadow,.34*inside(box(pos,vec2f(1.5,u.gesture.w),1.5)));
    }
    return layer;
}

// Popups and the editor transmit the desktop through their centers.
// Reserve refraction for the curved edge and light for the upper lip.
fn details(frag: vec2f) -> vec4f {
    let extent = u.pixels / u.scale - vec2f(0.,u.pageTop);
    let mask = frag.y >= u.pixels.y;
    let pixel = frag - vec2f(0., select(0., u.pixels.y, mask));
    // Clear the native coverage even on the first frame after switching
    // to inline ink. Otherwise an old title or toolbar stays visible.
    if mask && uniformInk() { return vec4f(0.); }
    // The lower half of a live surface stores coverage for the same
    // desktop pixels as the upper half. Remove that offset before testing
    // the header, or the compositor would lose its text and arrow masks.
    let q = pixel / u.scale - vec2f(0.,u.pageTop);
    if q.y < 0. { return toolbar(pixel, mask); }
    let p = q - extent * .5;
    let exhibit = u.exhibit.x > 0.;
    let result = u.exhibit.x < 0.;
    let buttonPoint = q - vec2f(386., select(401., u.gesture.y, result));
    let submit = (exhibit || (result && u.gesture.x > 0.)) && all(abs(buttonPoint) < vec2f(56., 23.));
    // Lower the visual weight of captions and key hints equally on the
    // composited and sampled paths. Keep the question at full strength.
    let voiceCard = u.exhibit.x == 0. && u.gesture.w < 0.;
    let secondary = (exhibit && (q.y < 208. || q.y > 374.))
        || (voiceCard && (q.y > 239. || (q.y > 56. && q.y < 91. && q.x < 360.)));
    let coverage = textureLoad(ink, vec2i(pixel), 0).r * select(1., .80, secondary);
    if mask {
        if submit { return vec4f(0.); }
        return vec4f(coverage);
    }
    let halfSize = extent * .5 - u.shadow;
    let radius = min(u.corner, halfSize.y);
    let d = box(p, halfSize, radius);
    let shade = .16 * bell(max(0., box(p - vec2f(0., 1.8), halfSize, radius)) / 3.8);
    let outer = vec4f(.06, .08, .16, 1.) * shade;
    if d > 1. { return outer; }
    let normal = p - clamp(p, radius - halfSize, halfSize - radius);
    let n = normal / max(.001, length(normal));
    let uv = frag / u.pixels;
    // A native popup has its own compositor blur, independent of the
    // editor texture. Never displace a photograph or its caption.
    var split = vec3f(0.);
    if !hostBlur() {
        split = behind(uv - (n * bell(d / 5.) * 11. + p * .012) / extent);
    }
    // With no sample the neutral fallback needs only enough light for
    // dark text. Let a compositor transmit the real desktop through it.
    var layer = polishedRim(vec4f(split, 1.) * panelTransmission(), p, n, d, vec3f(0.));
    layer = mix(outer, layer, inside(d));
    layer = resolveGlass(layer, uv, inside(d));
    // A settings sheet uses the popup optics and live contrast mask,
    // with one premultiplied layer for the variable-size control layout.
    // Read it at the client pixel, not the displaced desktop position:
    // refraction must never move a control away from its hit rectangle.
    if u.info.x == SHEET {
        let controls = textureLoad(photos, vec2i(pixel), 0);
        layer = controls + layer * (1. - controls.a);
        // Match the sidebar's 28-point drop below the Mac caption.
        let mark = q - vec2f(46., select(47.,75.,u.lights.w > 0.));
        if all(abs(mark) < vec2f(23.)) {
            let logo = emblem(mark / 1.15, 0.);
            layer = logo + layer * (1. - logo.a);
        }
    } else if voiceCard {
        layer = userVoice(q, layer);
    } else if result {
        if submit { return submitButton(buttonPoint, frag, layer); }
        layer = resultCard(q, layer);
    } else if exhibit {
        if submit { return submitButton(buttonPoint, frag, layer); }
        // Draw over the image clip so the pointer tail and ripple can
        // extend beyond the picture while the tip is still inside.
        layer = glassCursor(q, showcase(q, layer));
    } else if u.info.y > 0. {
        let dims = vec2f(textureDimensions(photos));
        let size = dims * min(228. / dims.x, u.info.y / dims.y);
        let pt = q - vec2f(.5 * extent.x, 18. + .5 * u.info.y);
        let distance = box(pt, size * .5, min(10., min(size.x, size.y) * .5));
        let image = textureSampleLevel(photos, linear, pt / size + .5, 0.);
        layer = coat(layer, image.rgb, image.a * inside(distance));
    }
    // The command picker uses a negative second coordinate for the
    // center of the selected row, leaving image fitting unchanged.
    if u.info.y < 0. && q.y >= u.info.x && (u.gesture.z == 0. || q.y < u.gesture.x) {
        let center = vec2f(p.x, q.y + u.info.y);
        let row = box(center, vec2f(extent.x * .5 - 14., 15.5), 13.);
        layer = highlight(layer, row, clamp(.5 - center.y / 31., 0., 1.), true);
        // The thumb follows the same logical bounds as pointer dragging.
        // A narrow pearl rim keeps it legible over both light and dark glass.
        if u.gesture.z > 0. {
            let pt = q - vec2f(extent.x - 13., u.gesture.y);
            let thumb = box(pt, vec2f(1.65, u.gesture.z), 1.65);
            layer = coat(layer, vec3f(.13, .19, .34), .42 * inside(thumb));
            layer = coat(layer, vec3f(.92, .96, 1.), .36 * bell((thumb + .4) / .58));
        }
    }
    // The time rail follows the scroll position, while the scope switch
    // remains outside the moving viewport even for an empty conversation.
    if u.exhibit.x == 0. && u.gesture.w > 0. && u.info.y <= 0. {
        let switchPoint = q - vec2f(extent.x - 96., 27.);
        layer = highlight(layer, box(switchPoint, vec2f(74.,14.),14.),
                          clamp(.5-switchPoint.y/28.,0.,1.), u.gesture.w == 2.);
        let localY = q.y - u.info.x + u.exhibit.z;
        let last = u.exhibit.w * 34.;
        if q.y >= u.info.x && q.y < u.gesture.x && localY < last && abs(q.x-29.) < 8. {
            let node = vec2f(q.x - 29., fract(localY/34.) * 34. - 17.);
            let lit = abs(q.y + u.info.y) < 16.;
            let accent = mix(vec3f(.31,.78,1.),vec3f(.69,.56,1.),clamp(q.y/extent.y,0.,1.));
            if localY >= 17. && localY <= last - 17. {
                layer = coat(layer, accent, .55 * inside(abs(node.x)-.7));
            }
            let dNode = length(node) - select(2.6,4.1,lit);
            layer = coat(layer, vec3f(.1,.14,.32), .55*inside(dNode-1.));
            layer = coat(layer, accent, inside(dNode));
            layer = coat(layer, vec3f(.93,.99,1.), .9*bell((dNode+.6)/.78));
        }
    }
    if u.lights.w > 0. { layer = trafficLights(q, layer); }
    if separateInk() { return layer; }
    return popupLetter(layer, pixel, split, coverage);
}

// A frozen desktop stays at 1:1. Selection and crosshair use physical
// pixel centers so a keyboard selection can be exactly one pixel wide.
fn snip(p: vec2f) -> vec4f {
    if p.y >= u.pixels.y {return vec4f(0.);}
    let original = textureLoad(field, vec2i(p), 0).rgb;
    let a = p - u.exhibit.xy;
    let b = u.exhibit.zw - p;
    let edge = min(min(a.x, b.x), min(a.y, b.y));
    let selected = u.gesture.z > 0.;
    let pointer = abs(p - u.gesture.xy);
    let tint = mix(vec3f(.32,.92,1.), vec3f(.78,.66,1.), p.x / u.pixels.x);
    var color = original * select(.61, 1., selected && edge > 0.);
    if selected && edge < 0. && edge > -2. { color = tint; }
    if min(pointer.x,pointer.y) < .75 && max(pointer.x,pointer.y) < 14.*u.scale {
        color = select(vec3f(.97), vec3f(.05), luminance(original) > .55);
    }
    let dims = vec2f(textureDimensions(ink));
    let top = select(22.*u.scale, u.pixels.y - dims.y - 22.*u.scale, u.gesture.y < 82.*u.scale);
    let center = vec2f(u.pixels.x * .5, top + dims.y * .5);
    let local = p - center;
    let d = box(local, .5*dims + vec2f(14., 5.)*u.scale, .5*dims.y);
    if d < 1. {
        let glass = mix(vec3f(.08,.12,.19), original, .18);
        color = mix(color, mix(glass, tint, .32*smoothstep(-1.8,0.,d)), 1.-smoothstep(-.6,.6,d));
        let at = local + .5*dims;
        if all(at >= vec2f(0.)) && all(at < dims) {
            color = mix(color, vec3f(1.), textureLoad(ink, vec2i(at), 0).r);
        }
    }
    return vec4f(color, 1.);
}

// DirectComposition consumes the coverage strip below the editor.
// Spoken controls paint their own pearlescent glyphs in the color pass.
fn editorInk(pos: vec2f) -> vec4f {
    let size = vec2f(textureDimensions(ink));
    if uniformInk() || (nativeVoice() && u.wave.y > u.wave.x) || any(pos < vec2f(0.)) || any(pos >= size) {
        return vec4f(0.);
    }
    return vec4f(textureLoad(ink, vec2i(pos), 0).r * (.75 + .25 * u.filled));
}

@fragment
fn fragment(vertexIn: Vertex) -> @location(0) vec4f {
    // Fragment coordinates start at the surface origin even when the
    // viewport covers just a panel below the editor.
    let frag = vec4f(vertexIn.position.xy - u.viewport, vertexIn.position.zw);
    if u.info.x == SNIP {return snip(frag.xy);}
    if u.info.x != 0. {return details(frag.xy);}
    if vertexIn.instance != 0u {
        return attachment(frag.xy, u.items[vertexIn.instance - 1u]);
    }
    let origin = u.textOrigin;
    let maskSize = vec2f(textureDimensions(ink));
    // File hover and overflow replace the entire meter with a normal
    // message. Spoken controls paint the glyphs on the glass itself.
    let spoken = nativeVoice() && u.wave.y > u.wave.x;
    if frag.y >= u.pixels.y {
        // The compositor uses this strip as a mask over its live contrast
        // brush. Keep it in the same swap chain as the animated glass.
        return editorInk(frag.xy - vec2f(origin.x, u.pixels.y));
    }
    let size = u.pixels / u.scale;
    let p = (frag.xy - vec2f(u.pixels.x * .5, u.centerY)) / u.scale;
    let halfSize = vec2f(size.x * .5 - u.shadow, u.halfHeight);
    let radius = u.corner;
    let d = box(p, halfSize, radius);
    let cover = inside(d);
    let t = u.time;
    let edge = p - clamp(p, radius - halfSize, halfSize - radius);
    let normal = edge / max(length(edge), .001);
    let x = p.x / halfSize.x;

    // A diffuse shadow lifts the glass. Only the curved lip splits light
    // into colors. The center transmits the desktop without a base tint.
    let shadow = .078 * bell(max(0., box(p - vec2f(0., 6.), halfSize - 2., radius - 2.)) / 12.);
    let contact = .044 * bell(d / 3.5);
    let outer = vec4f(vec3f(.05, .07, .15) * shadow, shadow + contact);
    if cover <= 0. {
        return resolveGlass(outer, frag.xy / u.pixels, 0.);
    }

    let uv = frag.xy / u.pixels;
    let lens = refractDesktop(p, uv, normal, d, radius);
    var body = polishedRim(lens, p, normal, d, u.light);
    if u.activation >= 1. {
        // Both switches can be enabled by a single reload. Compose on
        // the same clock behind the text, never queue a second animation.
        let modes = u32(u.activation);
        let phase = fract(u.activation);
        if (modes & 1u) != 0u {
            body = ultrahandLight(body, p, d, size.x * .5 - u.inset, phase);
        }
        if (modes & 2u) != 0u {
            body = persistentLight(body, p, d, halfSize, radius, phase);
        }
    }
    // Liquid light flows in from both ends during a drag. On release
    // the wave travels left to right from the newly attached file.
    if u.fileHover > .001 || u.ripple > 0. {
        let bend = bell(d / 6.);
        let sweep = bell((x - 1.25 + 2.5 * u.ripple) / .18);
        let glide = .5 + .5 * cos(7. * x * x + 5. * t);
        let accent = mix(vec3f(.22, .94, 1.), vec3f(.62, .43, 1.), glide);
        let amount = u.fileHover * (.09 + (.23 + .43 * glide) * bell((d + 3.) / 6.));
        body = coat(body, accent, amount);
        body = coat(body, vec3f(.86, 1., 1.), sweep * (.16 + .55 * bend));
    }
    let offset = vec2f(size.x * .5 - u.inset, 0.);
    let emblemPoint = p + offset;
    let control = p - offset;
    let label = frag.xy - origin;
    if abs(emblemPoint.x) < 27. {
        let logo = emblem(emblemPoint, t);
        body = body * (1. - logo.a) + logo;
    } else if abs(control.x) < 23. {
        body = button(control, body, t);
    } else if u.voice > 0. && abs(control.x + u.speechOffset) < 16. {
        body = speech(control + vec2f(u.speechOffset, 0.), body);
    } else if spoken && (u.voice == 5. || (u.voice == 4. && abs(p.x) < u.caret / u.scale + 5.)
                           || (u.voice == 2. && label.x < u.wave.x * u.scale)) {
        let y = p.y + u.rise;
        // The two paused actions share the meter's horizontal bounds.
        // A short luminous separator occupies their inactive gap.
        if u.voice == 5. {
            let d = length(vec2f(p.x, max(abs(y) - 6., 0.))) - .55;
            body = coat(body, vec3f(.06,.16,.48), .40 * bell(d / 1.25));
            body = coat(body, vec3f(.86,.97,1.), .86 * inside(d));
        }
        if abs(y) < 12. {
            body = glassLabel(body, y, label, maskSize);
        }
    } else if label.x >= u.wave.x * u.scale && label.x < u.wave.y * u.scale {
        let waveX = label.x / u.scale - (u.wave.x + u.wave.y) * .5;
        body = waveform(vec2f(waveX, p.y + u.rise), body);
    } else if !spoken && all(label >= vec2f(0.)) && label.x < u.textWidth && label.y < maskSize.y {
        // Follow the refracted light at the actual stroke, not a sample
        // on the line's midline. A horizontal window boundary can cross
        // one glyph. Its upper and lower halves intentionally differ.
        let through = body.rgb + behind(uv) * (1. - body.a);
        let darkInk = select(step(.47, luminance(through)), 1. - u.darkTheme, uniformInk());
        let adaptive = mix(vec3f(.99, .995, 1.), vec3f(.028, .037, .065), darkInk);
        let foreground = select(adaptive, themeInk(), uniformInk());
        let lineY = p.y + u.rise;
        let ends = vec2f(min(u.caret, u.anchor), max(u.caret, u.anchor));
        if label.x > ends.x && label.x < ends.y && abs(lineY) < 11. {
            body = coat(body, vec3f(.20, .52, 1.), .38);
        }
        if uniformInk() {
            let coverage = textureLoad(ink, vec2i(label), 0).r;
            body = popupLetter(body, label, vec3f(0.), coverage * (.76 + .24 * u.filled));
        } else if !separateInk() {
            let coverage = textureLoad(ink, vec2i(label), 0).r;
            let fringe = inkEdge(label, maskSize).x;
            let contrast = abs(luminance(through) - luminance(foreground));
            let outline = fringe * (.06 + .62 * max(u.stale, 1. - smoothstep(.12, .61, contrast)));
            body = coat(body, vec3f(darkInk), outline);
            let strength = .76 + .24 * u.filled;
            body = coat(body, foreground, coverage * strength);
        }
        if label.x >= u.composition.x && label.x < u.composition.y && abs(lineY - 10.) <= .6 {
            body = vec4f(foreground, 1.);
        }
        let cursor = box(vec2f((label.x - u.caret) / u.scale, lineY), vec2f(.8, 9.5), .8);
        body = coat(body, mix(vec3f(.48, .81, 1.), vec3f(.15, .30, .86), darkInk), inside(cursor) * u.blink);
    }
    return resolveGlass(mix(outer, body, cover), uv, cover);
}
