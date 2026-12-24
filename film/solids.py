"""Letters as thick solids with round edges.

Blender can bevel a curve, but it moves every point inward on its own. Where
two of them cross at a sharp corner the face tears, and a busy Chinese
character may lose its front altogether. Here every corner of the outline is
rounded first, by a little more than the radius of the edge. After that each
ring of the edge is a clean copy of the one before, and all slopes are known
exactly.
"""

from functools import reduce

import numpy as np
from scipy.spatial import cKDTree
from shapely import constrained_delaunay_triangles, get_coordinates
from shapely.geometry import Polygon
from shapely.geometry.polygon import orient


def flat(contours, pieces=24):
    """The closed curves of film/typeset.py as one area with holes."""
    u = np.linspace(0, 1, pieces, endpoint=False)[:, None]
    rings = []
    for points in contours:
        ring = []
        for (a, _, b), (d, c, _) in zip(points, points[1:] + points[:1]):
            a, b, c, d = map(np.array, (a, b, c, d))
            ring.append((1 - u) ** 3 * a + 3 * u * (1 - u) ** 2 * b + 3 * u * u * (1 - u) * c + u**3 * d)
        rings.append(Polygon(np.vstack(ring)).buffer(0))
    return reduce(lambda one, two: one.symmetric_difference(two), rings)


def soften(area, edge):
    """Round the notches a little and the corners a little more than `edge`.

    The corners come last. Growing back from a shape that was shrunk leaves
    every stroke wide enough for an edge on both sides. Strokes that only just
    touch fall apart while they are shrunk and grow back as separate pieces,
    which may overlap where the thread between them was."""
    inner, outer = 0.5 * edge, 1.2 * edge
    small = area.buffer(inner, quad_segs=32).buffer(-inner - outer, quad_segs=32)
    return [orient(part.buffer(outer, quad_segs=32).simplify(edge / 2000)) for part in getattr(small, "geoms", [small])]


def solid(contours, depth, edge, center=(0, 0), turns=10):
    """Vertices, triangles and normals of a letter that stands `depth` thick
    around z = 0, its edges rounded by the radius `edge`."""
    # From the front face over the round edge down the side to the back.
    lean = np.linspace(np.pi / 2, 0, turns + 1)
    path = [(edge * (1 - np.cos(a)), depth / 2 - edge * (1 - np.sin(a)), np.cos(a), np.sin(a)) for a in lean]
    path += [(inset, -z, side, -up) for inset, z, side, up in reversed(path)]
    v, n, f, count = [], [], [], 0
    for part in soften(flat(contours), edge):
        faces = []
        for ring in (part.exterior, *part.interiors):
            p = get_coordinates(ring)[:-1] - center
            m = len(p)
            here, ahead = np.arange(m), np.roll(np.arange(m), -1)
            # The outside lies to the right on the way around, for holes too.
            step = p[ahead] - p
            step /= np.linalg.norm(step, axis=1)[:, None]
            along = step + np.roll(step, 1, 0)
            out = np.column_stack([along[:, 1], -along[:, 0]]) / np.linalg.norm(along, axis=1)[:, None]
            for k, (inset, z, side, up) in enumerate(path):
                v.append(np.column_stack([p - out * inset, np.full(m, z)]))
                n.append(np.column_stack([out * side, np.full(m, up)]))
                if k:
                    a, b = count + (k - 1) * m, count + k * m
                    f += [np.column_stack([a + here, b + here, b + ahead]), np.column_stack([a + here, b + ahead, a + ahead])]
            faces.append((p - out * edge, count + here, count + (len(path) - 1) * m + here))
            count += len(path) * m
        # Front and back span the innermost rings.
        rim, front, back = (np.concatenate(x) for x in zip(*faces))
        near = cKDTree(rim)
        for tri in constrained_delaunay_triangles(Polygon(faces[0][0], [x for x, _, _ in faces[1:]])).geoms:
            k = near.query(get_coordinates(tri)[:3])[1]
            a, b, c = rim[k]
            if (b[0] - a[0]) * (c[1] - a[1]) < (b[1] - a[1]) * (c[0] - a[0]):
                k = k[::-1]
            f += [front[k][None], back[k[::-1]][None]]
    return np.vstack(v).astype(np.float32), np.vstack(f).astype(np.int32), np.vstack(n).astype(np.float32)
