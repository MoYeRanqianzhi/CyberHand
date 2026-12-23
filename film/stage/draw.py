"""The word is written by hand, in light. Its last dot is a small red sun."""

from kit import *
import pearl
import strokes

FIRST, LAST = 5, 84
DOT = 90
SUNSET = tuple(srgb("F85C42"))


def build(stage):
    t = stage.t
    haze = (0.985, 0.90, 0.93)
    pearl.set_up(stage, 0.5, backdrop=haze)
    lines, dot, width = strokes.WORDS[stage.lang]
    scale = 1.0 if stage.lang == "zh" else 0.62
    thick = 0.42 if stage.lang == "zh" else 0.33
    place = lambda p: (np.asarray(p, float) - [width / 2, 4.6]) * scale
    paths = [strokes.even(place(p)) for p in lines]
    dot = place(dot)

    # Longer strokes take longer, and the pen needs a moment between them.
    size = np.array([np.linalg.norm(np.diff(p, axis=0), axis=1).sum() for p in paths])
    hop = 2.0 if stage.lang == "zh" else 2.4
    pace = (LAST - FIRST - hop * (len(paths) - 1)) / (size**0.75).sum()
    begin, spans = FIRST, []
    for s in size:
        spans.append((begin, begin + pace * s**0.75))
        begin = spans[-1][1] + hop

    pen = []
    for i, (p, (a, b)) in enumerate(zip(paths, spans)):
        done = ease.bezier(ease.ramp(t, a, b), 0.35, 0.0, 0.4, 1.0)
        mat, n = material(f"Light{i}")
        along = n("Attribute", {"attribute_name": "along"}).outputs["Fac"]
        x = n("SeparateXYZ", Vector=n("NewGeometry").outputs["Position"]).outputs["X"]
        color = n.ramp(n.remap(x, -width * scale / 2, width * scale / 2, smooth=False), [(0.0, (0.02, 0.62, 1.0)), (0.38, (0.10, 0.20, 1.0)), (0.72, (0.62, 0.20, 1.0)), (1.0, (1.0, 0.24, 0.52))])
        lead = n.math("SUBTRACT", n.value(done * 1.02 - 0.01), along)
        # The fresh end glows white and cools once the pen has moved on.
        cool = n.value(np.exp(-np.maximum(t - b, 0) / 5.0))
        hot = n.math("POWER", 2.0, n.math("MULTIPLY", n.math("POWER", n.math("DIVIDE", lead, 0.9 / max(size[i], 1)), 2.0), -1.0))
        hot = n.math("MULTIPLY", hot, cool)
        body = n("BsdfPrincipled", Base_Color=color, Roughness=0.16, Specular_IOR_Level=0.5, Coat_Weight=0.6, Coat_Roughness=0.03)
        n.set(body, "Emission_Color", n.blend(color, (1, 1, 1), n.math("MULTIPLY", hot, 0.8)))
        n.set(body, "Emission_Strength", n.math("MULTIPLY_ADD", hot, 2.4, 0.30))
        n.surface(n("MixShader", Fac=n.math("GREATER_THAN", lead, 0.0), i1=n("BsdfTransparent"), i2=body))
        z = thick + 0.02 * i
        rod = add(f"Stroke{i}", tube(f"stroke{stage.lang}{i}", np.column_stack([p, np.full(len(p), z)]), thick), mat=mat)
        # Both ends are round. The far one travels with the pen.
        for end, at in (("A", np.broadcast_to(p[0], (len(t), 2))), ("B", np.column_stack([np.interp(done, np.linspace(0, 1, len(p)), p[:, k]) for k in (0, 1)]))):
            cap = add(f"End{i}{end}", ball("End", thick * 0.985), mat=mat.copy())
            tree = cap.material_slots[0].material.node_tree
            for link in list(tree.links):
                if link.to_node.type == "MIX_SHADER" and link.to_socket.name in ("Factor", "Fac"):
                    tree.links.remove(link)
            next(m for m in tree.nodes if m.type == "MIX_SHADER").inputs[0].default_value = 1.0
            pose(cap, np.column_stack([at, np.full(len(t), z)]))
            hide(cap, t >= spans[i][0])
        hide(rod, t >= spans[i][0])
        pen.append((spans[i], p, z))

    # The pen: down along each stroke, up and over to the next one.
    keys = []
    for (a, b), p, z in pen:
        for u in np.linspace(0, 1, 12):
            s = ease.bezier(np.array([u]), 0.35, 0.0, 0.4, 1.0)[0]
            q = p[min(int(s * (len(p) - 1)), len(p) - 1)]
            keys.append((a + (b - a) * u, (*q, z + thick)))
    at = np.array([k[0] for k in keys])
    way = np.array([k[1] for k in keys])
    keep = np.concatenate([[True], np.diff(at) > 1e-6])
    path = np.column_stack([np.interp(t, at[keep], way[keep, k]) for k in range(3)])
    for (a, b), (c, d) in zip(spans, spans[1:]):
        path[:, 2] += 0.55 * np.sin(np.pi * ease.ramp(t, b, c))
    go = ease.swing(ease.ramp(t, LAST, DOT - 1))[:, None]
    path = path * (1 - go) + np.array([*dot, 0.7]) * go
    path[:, 2] += 1.6 * np.sin(np.pi * ease.ramp(t, LAST, DOT - 1)) + 5.0 * ease.swing(ease.ramp(t, DOT + 4, 122))
    path[:, :2] += np.outer(ease.swing(ease.ramp(t, DOT + 4, 122)), [3.2, -2.0])
    v = np.gradient(path, axis=0)
    q = mul(quat("y", np.radians(np.clip(v[:, 0] * 22, -14, 14))), quat("x", np.radians(np.clip(-v[:, 1] * 22, -12, 12))), LEAN, quat("x", np.radians(-4)), quat("y", np.radians(-8)))
    hero = Pointer(stage, flow=2.0, clear=0.46, scale=1.7, bead=9 + 12 * ease.bell((t - DOT) / 4))
    hero.move(path + [0, 0, 0.34], q)

    # The full stop, and the color of the next scene.
    r = 0.95 if stage.lang == "zh" else 0.70
    seal = paint("Sun", SUNSET, rough=0.3, spec=0.4, emit=0.35)
    drop = add("Dot", slab("Dot", 2 * r, 2 * r, 0.4, r, bevel=0.14, steps=8, segments=40), mat=seal)
    pose(drop, np.column_stack([0 * t + dot[0], 0 * t + dot[1], 0 * t + 0.2]), scale=np.maximum(ease.spring(t, DOT, 20, 0.5) * (t >= DOT), 1e-3))
    hide(drop, t >= DOT)

    pearl.floor(stage, rings=[(tuple(dot), DOT)], fade=(26, 90), spec=0.1, paper=(0.88, 0.855, 0.87), backdrop=haze)
    # Fall into the dot. The next shot opens on a sun of the same size.
    dive = ease.into(ease.ramp(t, 96, 122), 2.6)
    u = ease.ramp(t, 0, stage.length)
    aim = np.column_stack([0 * t + 0.1, 0 * t - 0.1, 0 * t]) * (1 - dive[:, None]) + np.array([*dot, 0.2]) * dive[:, None]
    camera(stage, aim, np.exp(np.log((43 if stage.lang == "zh" else 53) - 2 * u) * (1 - dive) + np.log(8.5) * dive), 60 - 3 * u + 28 * dive, (-9 + 11 * u) * (1 - dive), lens=80, fstop=0.2, focus=aim)
