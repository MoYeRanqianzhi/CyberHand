// Distances are in logical pixels. The narrow specular edges and caret use
// the physical pixel size so they stay sharp at fractional desktop scales.
struct Frame {
    pixels: vec2f, scale: f32, time: f32,
    caret: f32, anchor: f32, blink: f32, hover: f32,
    filled: f32, voice: f32, composition: vec2f,
    action: f32, live: f32, textOrigin: vec2f,
    centerY: f32, shadow: f32, halfHeight: f32, corner: f32,
    inset: f32, buttonRadius: f32, badgeWidth: f32, fileHover: f32,
    ripple: f32, removeInset: f32,
}
@group(0) @binding(0) var<uniform> u: Frame;
@group(0) @binding(1) var ink: texture_2d<f32>;
@group(0) @binding(2) var field: texture_2d<f32>;
@group(0) @binding(3) var linear: sampler;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0., 1.);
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

fn behind(uv: vec2f) -> vec3f {
    return textureSampleLevel(field, linear, uv, 0.).rgb;
}

// Every coat reduces the transmitted desktop light by its own coverage.
// Keep the result premultiplied all the way to the compositor.
fn coat(base: vec4f, color: vec3f, opacity: f32) -> vec4f {
    return mix(base, vec4f(color, 1.), opacity);
}

// Use one continuous silhouette for the hand. The four rounded fingers
// overlap the palm, with a separate diagonal stroke for the thumb.
fn hand(p: vec2f) -> f32 {
    let tips = vec4f(-10., -3.9, -2.55, -.35);
    let dx = p.x - vec4f(-4.65, .25, 4.76, 8.87);
    let dy = p.y - clamp(vec4f(p.y), tips, vec4f(5.2));
    let fingers = sqrt(dx * dx + dy * dy) - vec4f(2.55, 2.41, 2.2, 2.02);
    let palm = box(p - vec2f(1.84, 7.5), vec2f(9.04, 7.45), 7.35);
    let tip = p - vec2f(-11.15, -.9);
    let axis = vec2f(.62, .785);
    let thumb = length(tip - axis * clamp(dot(tip, axis), 0., 14.)) - 2.67;
    return min(min(thumb, palm), min(min(fingers.x, fingers.y), min(fingers.z, fingers.w)));
}

// The touch point anchors the movement. A quiet pulse becomes a quicker
// tap while the task runs and settles to a still pointer when paused.
fn emblem(point: vec2f, t: f32) -> vec4f {
    let running = u.action == 2. || u.action == 3.;
    let paused = u.action == 4.;
    let cycle = fract(t * select(.32, .73, running));
    let tap = max(select(bell((cycle - .24) / .09), 0., paused), u.ripple * u.ripple);
    let angle = .47 - tap * .05;
    let basis = vec2f(cos(angle), sin(angle));
    let local = vec2f(dot(point, vec2f(basis.x, -basis.y)), dot(point, basis.yx));
    let contact = vec2f(-4.65, -12.55);
    let p = local - vec2f(0., 1.2 - tap * 1.9);
    let d = hand(p);
    let r = length(local - contact);
    let pulse = clamp((cycle - .24) / .76, 0., 1.);
    let arc = smoothstep(-1., 2., -local.y - 10.);
    let wave = (1. - pulse) * smoothstep(0., .13, pulse) * select(1., 0., paused);
    let halo = inside(abs(r - (4.7 + 7. * pulse)) - .66) * wave * arc;
    let spark = .34 * bell(r / 5.) * (tap + wave);
    let mint = vec3f(.18, .94, 1.);
    let blue = vec3f(.14, .48, 1.);
    let violet = vec3f(.72, .36, 1.);
    var layer = vec4f(mix(blue, mint, .7), 1.) * min(halo + spark, .95);
    let arcLight = mix(blue, vec3f(.61, 1., 1.), smoothstep(-6., 4., p.x + 4.65));
    let glint = inside(abs(r - (5.7 - tap)) - .73) * arc;
    layer = coat(layer, arcLight, glint * (.76 - .4 * wave));
    // A narrow key light and the color at the edge of the palm make
    // the gesture legible on both dark wallpaper and white documents.
    let grad = smoothstep(-9., 11., p.y + .57 * p.x);
    let light = mix(mint, violet, grad);
    let enamel = mix(blue, light, .40 + .39 * cos(.23 * p.x + .12 * p.y - t));
    let line = bell((d + .61) / .72);
    let gleam = bell((p.y + .42 * p.x + 2. - 8. * tap) / 3.);
    let face = mix(enamel, mix(light, vec3f(1.), .79), .82 * line + .17 * gleam);
    layer = coat(layer, vec3f(.10, .12, .39), .25 * bell(d / 1.25));
    return coat(layer, face, inside(d) * (.75 + .24 * line));
}

// The five symbol paths share a 40-unit grid. A bent arrow signals a
// change of direction within a task. Values match Action.
fn symbol(p: vec2f, t: f32) -> f32 {
    var mark = 30.;
    if u.action == 4. {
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
    } else if u.action == 1. {
        let q = vec2f(abs(p.x), p.y);
        let e = q - vec2f(0., -8.);
        let tip = length(e - vec2f(clamp(.5 * (e.x + e.y), 0., 7.)));
        mark = min(tip, length(q - vec2f(0., clamp(p.y, -7., 8.)))) - 1.22;
    } else {
        for (var i = -2; i <= 2; i++) {
            let fi = f32(i);
            let h = 2. + 5.5 * bell(fi + .6) + 3.8 * bell(1.5 * (fi - 1.));
            let v = mix(h, 5. + 3.9 * sin(8. * t + fi * 2.2), max(u.voice, u.hover * .62));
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
    let under = coat(base, vec3f(.08, .12, .39), .19 * shadow);
    if d > 1. { return under; }
    let p = point / radius;
    let top = clamp(.5 - .5 * dot(p, vec2f(.48, .87)), 0., 1.);
    let edge = bell(d / 4.);
    let violet = vec3f(.54, .32, .98);
    let cyan = vec3f(.11, .91, 1.);
    let blue = vec3f(.13, .33, .92);
    let hue = smoothstep(-.55, .95, p.x - .48 * p.y + .28 * sin(t * 1.4));
    let tint = mix(mix(blue, violet, hue), vec3f(.06, .54, .84), u.fileHover);
    var lens = coat(base, tint, .60 + .1 * u.hover - .27 * edge);
    let pool = bell((d + 2.2) / 2.45) * (1. - top);
    lens = coat(lens, mix(cyan, vec3f(.91, .65, 1.), hue), .85 * pool);
    let specular = bell((d + .75) / .75) * (.34 + .64 * top);
    let crown = bell((p.y + .78 - .55 * p.x * p.x) / .18);
    lens = coat(lens, vec3f(1.), min(specular + .38 * top * crown, 1.));
    // Bring the two crossed strokes into view in place of the action
    // glyph. The control itself stays anchored during a native drag.
    let q = abs(point);
    let plus = length(vec2f(max(max(q.x, q.y) - 6.6, 0.), min(q.x, q.y))) - 1.15;
    let mark = mix(symbol(p * 20., t) * radius / 20., plus, u.fileHover);
    lens = coat(lens, vec3f(.1, .14, .57), .42 * bell(mark / 1.55));
    let pearl = mix(vec3f(.73, .93, 1.), vec3f(1.), smoothstep(-.45, .25, -p.y));
    lens = coat(lens, pearl, inside(mark - .12));
    return mix(under, lens, inside(d));
}

@fragment
fn fragment(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let origin = u.textOrigin;
    let maskSize = vec2f(textureDimensions(ink));
    if frag.y >= u.pixels.y {
        // The compositor uses this strip as a mask over its live contrast
        // brush. Keep it in the same swap chain as the animated glass.
        let pos = frag.xy - vec2f(origin.x, u.pixels.y);
        if pos.x < 0. || pos.x >= maskSize.x { return vec4f(0.); }
        let inkStrength = select(.75 + .25 * u.filled, 1., pos.x < u.badgeWidth);
        let a = textureLoad(ink, vec2i(pos), 0).r * inkStrength;
        return vec4f(a);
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
    let y = p.y / halfSize.y;

    // A small contact shadow lifts the glass. Only the curved lip splits
    // light into colors, leaving the center almost completely untinted.
    let shadow = .125 * bell(max(0., box(p - vec2f(0., 6.), halfSize - 2., radius - 2.)) / 11.);
    let contact = .06 * bell(d / 3.5);
    let outer = vec4f(vec3f(.05, .07, .15) * shadow, shadow + contact);
    if cover <= 0. {
        return outer;
    }

    let uv = frag.xy / u.pixels;
    let bend = bell(d / 6.);
    let ray = normal * u.scale / u.pixels;
    // As the glass rolls off, its surface turns the image back toward
    // the center. A hint of dispersion separates the edge reflections.
    let sampleAt = uv - ray * (16. * bend);
    let back = vec3f(behind(sampleAt + 1.8 * bend * ray).r, behind(sampleAt).g,
                     behind(sampleAt - 1.8 * bend * ray).b);
    // The native compositor supplies the moving background. Elsewhere
    // blend a little real desktop detail back into the defocused field.
    let captured = mix(.93 + .07 * bend, .22 * bend, u.live);
    var body = vec4f(back, 1.) * captured;
    body = coat(body, vec3f(.95, .98, 1.), .024 - .014 * y);
    let phase = 3.3 * x + .95 * y + .48 * t + .44 * sin(4. * x - .53 * t);
    let cool = mix(vec3f(.17, .61, 1.), vec3f(.47, 1., .94), .5 + .5 * cos(phase * 1.5));
    let warm = mix(vec3f(.68, .50, 1.), vec3f(1., .65, .81), .5 + .5 * sin(phase));
    let spectrum = mix(cool, warm, smoothstep(-.6, .55, cos(phase - .8)));
    let streak = bell(3.8 * sin(phase + 1.25));
    let bevel = dot(normal, vec2f(-.53, -.85));
    let shine = max(bevel, 0.);
    let foot = max(-bevel, 0.);
    let shade = bell((d + 2.25) / 1.55) * (.095 + .14 * foot);
    body = coat(body, vec3f(.025, .04, .11), shade);
    let flare = (.07 + .28 * streak) * bell((d + 3.1) / 2.9);
    body = coat(body, spectrum, flare);
    let caustic = (.14 * foot + .18 * streak) * bell((d + 4.5) / 1.8);
    body = coat(body, mix(spectrum, vec3f(1.), .65), caustic);
    let rim = mix(spectrum, vec3f(1.), .27 + .65 * shine);
    let lip = (.63 + .28 * abs(bevel)) * bell((d + .68) / .72);
    body = coat(body, rim, lip);
    let gloss = .26 * shine * bell((d + 1.2) / 1.65);
    body = coat(body, vec3f(1.), gloss);
    // Liquid light flows in from both ends during a drag. On release
    // the wave travels left to right from the newly attached file.
    if u.fileHover > .001 || u.ripple > 0. {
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
    } else if abs(control.x) < 26. {
        body = button(control, body, t);
    } else if all(label >= vec2f(0.)) && all(label < maskSize) {
        // Read the defocused field along the text midline. A local ink
        // choice leaves unused space completely clear, even across a split
        // desktop. Give only the glyph edges a little opposing light.
        let mid = vec2f(uv.x, u.centerY / u.pixels.y);
        let darkInk = step(.43, luminance(behind(mid)));
        let foreground = mix(vec3f(.99, .995, 1.), vec3f(.028, .037, .065), darkInk);
        if label.x < u.badgeWidth {
            let width = u.badgeWidth / u.scale;
            let px = label.x / u.scale;
            let chip = box(vec2f(px - .5 * width, p.y), vec2f(.5 * width, 13.), 13.);
            let frost = mix(vec3f(.59, .8, 1.), vec3f(.3, .52, .97), darkInk);
            body = coat(body, frost, .22 * inside(chip));
            body = coat(body, vec3f(1.), .5 * bell((chip + .8) / .7));
            let q = abs(vec2f(px - width + u.removeInset, p.y));
            let cross = length(q - vec2f(min(3., .5 * (q.x + q.y)))) - .8;
            body = coat(body, foreground, .86 * inside(cross));
        }
        let ends = vec2f(min(u.caret, u.anchor), max(u.caret, u.anchor));
        if label.x > ends.x && label.x < ends.y && abs(p.y) < 11. {
            body = coat(body, vec3f(.20, .52, 1.), .38);
        }
        if u.live < .5 {
            let coverage = textureLoad(ink, vec2i(label), 0).r;
            let delta = vec2f(.72 * u.scale) / maskSize;
            let at = label / maskSize;
            let fringe = max(max(textureSampleLevel(ink, linear, at + delta, 0.).r,
                                 textureSampleLevel(ink, linear, at - delta, 0.).r),
                             max(textureSampleLevel(ink, linear, at + vec2f(delta.x, -delta.y), 0.).r,
                                 textureSampleLevel(ink, linear, at - vec2f(delta.x, -delta.y), 0.).r));
            let contrast = abs(luminance(body.rgb + back * (1. - body.a)) - luminance(foreground));
            let outline = fringe * (.06 + .62 * (1. - smoothstep(.12, .61, contrast)));
            body = coat(body, vec3f(darkInk), outline);
            let strength = select(.76 + .24 * u.filled, 1., label.x < u.badgeWidth);
            body = coat(body, foreground, coverage * strength);
        }
        if label.x >= u.composition.x && label.x < u.composition.y && abs(p.y - 10.) <= .6 {
            body = vec4f(foreground, 1.);
        }
        let cursor = box(vec2f((label.x - u.caret) / u.scale, p.y), vec2f(.8, 9.5), .8);
        body = coat(body, mix(vec3f(.48, .81, 1.), vec3f(.15, .30, .86), darkInk), inside(cursor) * u.blink);
    }
    return mix(outer, body, cover);
}
