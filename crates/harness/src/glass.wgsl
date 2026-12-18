// Distances are in logical pixels. The narrow specular edges and caret use
// the physical pixel size so they stay sharp at fractional desktop scales.
struct Frame {
    pixels: vec2f, scale: f32, time: f32,
    caret: f32, anchor: f32, blink: f32, hover: f32,
    filled: f32, voice: f32, composition: vec2f,
    action: f32, live: f32, textOrigin: vec2f,
    centerY: f32, shadow: f32, halfHeight: f32, corner: f32,
    inset: f32, buttonRadius: f32,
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

// Two bent bands with different inclinations fold through the same center.
// The rim lighting follows the fold while the interior remains translucent.
fn emblem(p: vec2f, t: f32) -> vec4f {
    let r = length(p);
    let ang = atan2(p.y, p.x + .0001);
    let twist = .32 * sin(.79 * t) + .13 * cos(1.26 * t);
    let spin = ang + twist;
    let tint = .5 + .5 * cos(spin - .65);
    let blue = vec3f(.12, .69, 1.);
    let lilac = vec3f(.62, .31, 1.);
    let rose = vec3f(1., .45, .76);
    let sky = vec3f(.36, 1., .94);
    var color = vec4f(mix(blue, lilac, tint), 1.) * (.27 * bell(r / 18.));
    for (var i = 0; i < 2; i++) {
        let phase = spin + 1.57 * f32(i);
        let wave = sin(2. * phase + .4 * cos(t * .8));
        let mid = 13.1 + 3.8 * wave + 1.15 * cos(3. * phase + t * .55);
        let width = 3.55 + 1.8 * cos(phase + .75) + .8 * wave;
        let h = (r - mid) / width;
        let d = abs(r - mid) - width;
        let side = smoothstep(-1., 1., sin(phase * 2. - .3));
        let reflected = mix(blue, lilac, .5 + .5 * cos(phase - 1.2));
        let edge = mix(sky, rose, .5 + .5 * sin(phase - .25));
        let shade = mix(reflected * .67, edge, smoothstep(-.9, .95, h));
        let sparkle = bell((h - .72) * 4.) * (.35 + .45 * side);
        let c = mix(shade, vec3f(.98, 1., 1.), sparkle + .44 * bell((h + .8) * 6.));
        color = mix(color, vec4f(reflected, 1.), .12 * bell(d / 3.1));
        color = mix(color, vec4f(c, 1.), inside(d) * (.66 + .33 * side));
    }
    return color;
}

// One stable hit target. A bent arrow signals a change of direction within
// a task, while the straight arrow begins a new one. Values match Action.
fn button(point: vec2f, base: vec3f, t: f32, center: vec2f, radius: f32) -> vec3f {
    let r = length(point);
    // The symbol paths use a 40-unit design grid. Scale their distances
    // back to logical pixels before applying physical-pixel antialiasing.
    let unit = u.buttonRadius / 20.;
    let p = point / unit;
    // Keep the entire control legible across a window or wallpaper edge.
    // Blending between two opposite inks makes them identical at mid-gray.
    let light = step(.43, luminance(behind(center)));
    let face = mix(vec3f(.92, .95, 1.), vec3f(.065, .078, .126), light);
    let symbol = mix(vec3f(.055, .068, .115), vec3f(.985, .99, 1.), light);
    let fill = mix(face, vec3f(.26, .29, .88), u.voice);
    var color = mix(base, fill, (.92 + .08 * u.hover) * inside(r - radius));
    color += vec3f(.18) * bell((r - radius + .7) / .67) * clamp(.5 - .025 * p.y, 0., 1.);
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
    return mix(color, mix(symbol, vec3f(1.), u.voice), inside(mark * unit));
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
        let a = textureLoad(ink, vec2i(pos), 0).r * (.75 + .25 * u.filled);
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

    // Wavelengths travel at different speeds. Keep chroma at the edge,
    // leaving the central plane clear enough to see the desktop through it.
    let phase = 2.55 * x + .82 * y + .41 * t + .6 * sin(3.3 * x - .47 * t);
    let cool = mix(vec3f(.10, .52, 1.), vec3f(.19, 1., .94), .5 + .5 * cos(phase * 1.5 - .3));
    let warm = mix(vec3f(.61, .29, 1.), vec3f(1., .48, .70), smoothstep(-.45, .85, sin(phase + .2)));
    let spectrum = mix(cool, warm, smoothstep(-.6, .55, cos(phase - .8)));
    let streak = bell(3.1 * sin(phase + 1.25));
    let shadow = .185 * bell(max(0., box(p - vec2f(0., 7.), halfSize - 2., radius)) / 13.);
    let haze = (.105 + .14 * streak) * bell(d / 7.);
    let outer = vec4f(haze * spectrum, haze + shadow * (1. - haze));
    if cover <= 0. {
        return outer;
    }

    // Gently magnify the flat center. The rounded lip pulls in a strip of
    // color from beyond the perimeter and splits its red and blue rays.
    let uv = frag.xy / u.pixels;
    let bend = bell(d / 7.8);
    let ray = normal * u.scale / u.pixels;
    let sampleAt = uv + (12. * bend - 1.6) * ray;
    let back = vec3f(behind(sampleAt + 1.6 * bend * ray).r, behind(sampleAt).g,
                     behind(sampleAt - 1.6 * bend * ray).b);
    // A live host supplies the base color. Reserve the captured rays for
    // the narrow refracting lip so moving the window leaves no ghost image.
    let captured = mix(.93, .14 * bend, u.live);
    var transmission = 1. - captured;
    var body = back * captured;
    let tint = .097 - .038 * y;
    let wash = (.09 + .12 * streak) * bell(d / 10.) + .054 * bell(d / 22.);
    body = mix(body, vec3f(.87, .91, .99), tint);
    body = mix(body, spectrum, wash);
    transmission *= (1. - tint) * (1. - wash);
    let bevel = dot(normal, vec2f(-.42, -.9));
    let shade = 1. - .15 * bell((d + 2.6) / 1.35) * (.7 - .3 * bevel);
    body *= shade;
    transmission *= shade;
    let shine = clamp(.46 + .38 * bevel + .31 * streak, .0, 1.);
    let rim = mix(spectrum, vec3f(1.), shine);
    let lip = .85 * bell((d + .76) / .84);
    let glint = .32 * bell((d + 1.7) / 1.65) * max(bevel, 0.);
    let flare = .26 * bell((d + 3.1) / 2.7) * streak;
    body = mix(body, rim, lip);
    body = mix(body, vec3f(1.), glint);
    body = mix(body, spectrum, flare);
    transmission *= (1. - lip) * (1. - glint) * (1. - flare);
    let offset = vec2f(size.x * .5 - u.inset, 0.);
    let emblemPoint = p + offset;
    let control = p - offset;
    let label = frag.xy - origin;
    if abs(emblemPoint.x) < 27. {
        let logo = emblem(emblemPoint * (20. / u.buttonRadius), t);
        body = body * (1. - logo.a) + logo.rgb;
        transmission *= 1. - logo.a;
    } else if abs(control.x) < 26. {
        let buttonSize = u.buttonRadius + u.hover;
        body = button(control, body, t, uv - control * u.scale / u.pixels, buttonSize);
        transmission *= 1. - inside(length(control) - buttonSize) * (.92 + .08 * u.hover);
    } else if all(label >= vec2f(0.)) && all(label < maskSize) {
        // Read the defocused field along the text midline. A local ink
        // choice leaves unused space completely clear, even across a split
        // desktop. Give only the glyph edges a little opposing light.
        let mid = vec2f(uv.x, u.centerY / u.pixels.y);
        let darkInk = step(.43, luminance(behind(mid)));
        let foreground = mix(vec3f(.99, .995, 1.), vec3f(.028, .037, .065), darkInk);
        let ends = vec2f(min(u.caret, u.anchor), max(u.caret, u.anchor));
        if label.x > ends.x && label.x < ends.y && abs(p.y) < 11. {
            body = mix(body, vec3f(.20, .52, 1.), .38);
            transmission *= .62;
        }
        if u.live < .5 {
            let coverage = textureLoad(ink, vec2i(label), 0).r;
            let delta = vec2f(.72 * u.scale) / maskSize;
            let at = label / maskSize;
            let fringe = max(max(textureSampleLevel(ink, linear, at + delta, 0.).r,
                                 textureSampleLevel(ink, linear, at - delta, 0.).r),
                             max(textureSampleLevel(ink, linear, at + vec2f(delta.x, -delta.y), 0.).r,
                                 textureSampleLevel(ink, linear, at - vec2f(delta.x, -delta.y), 0.).r));
            let contrast = abs(luminance(body) - luminance(foreground));
            let outline = fringe * (.06 + .62 * (1. - smoothstep(.12, .61, contrast)));
            body = mix(body, vec3f(darkInk), outline);
            body = mix(body, foreground, coverage * (.76 + .24 * u.filled));
            transmission *= (1. - coverage) * (1. - outline);
        }
        if label.x >= u.composition.x && label.x < u.composition.y && abs(p.y - 10.) <= .6 {
            body = foreground;
            transmission = 0.;
        }
        let cursor = box(vec2f((label.x - u.caret) / u.scale, p.y), vec2f(.8, 9.5), .8);
        body = mix(body, mix(vec3f(.48, .81, 1.), vec3f(.15, .30, .86), darkInk), inside(cursor) * u.blink);
        transmission *= 1. - inside(cursor) * u.blink;
    }
    let alpha = 1. - transmission;
    let color = clamp(body, vec3f(0.), vec3f(alpha));
    return mix(outer, vec4f(color, alpha), cover);
}
