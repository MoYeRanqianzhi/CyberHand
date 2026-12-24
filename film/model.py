"""Turn the pointer CyberHand draws on a desktop into a solid piece of glass.

The outline is the one in crates/harness/src/pointer.rs, in logical pixels:
a tip, two wings, two notches and a tail, grown by a round 1.35 pixel join.
Blender has no shapely or scikit-image, so the solids are built here and
saved as plain arrays that a stage script can load without extra packages.
"""

from pathlib import Path

import numpy as np
from scipy import ndimage, sparse
from scipy.sparse.linalg import spsolve
from shapely.geometry import LineString, Point, Polygon
from shapely import STRtree, contains_xy, get_coordinates, linestrings, points, prepare
from skimage.measure import marching_cubes

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / ".cache" / "mesh"

# Half of the outline, mirrored about the shaft. The y axis points down in
# the product and up on the stage, so the sign flips once, here.
HALF = [(0.0, -12.0), (8.2, 5.5), (1.9, 3.25), (1.9, 11.2)]
JOIN = 1.35
# Pieces in a quarter circle. The surface takes its slope from the outline, so
# a corner made of 64 pieces would tilt in visible steps of more than a degree.
ROUND = 720


def outline(fillet=0.9):
    """The product silhouette. A small fillet rounds the inner notches,
    where a sharp crease in glass would collect noise instead of light."""
    right = [(x, -y) for x, y in HALF]
    left = [(-x, y) for x, y in reversed(right) if x]
    body = Polygon(right + left)
    return body.buffer(JOIN + fillet, quad_segs=ROUND).buffer(-fillet, quad_segs=ROUND)


def inflate(shape, corner, step=0.06, depth=1.9, roll=1.0, crown=0.10):
    """Solve for a soap film over the outline, then harden it into a lens.

    The film height rises linearly from the rim, so its square root meets
    the rim vertically: a full round edge with no seam. `roll` sets how
    quickly that edge reaches the gently domed face. Slopes from opposite
    sides meet in a ridge along the middle. `corner`, the radius of the
    tightest corner in the outline, sets how far that ridge is polished.
    """
    prepare(shape)
    x0, y0, x1, y1 = shape.bounds
    pad = 6 * step
    xs = np.arange(x0 - pad, x1 + pad, step)
    ys = np.arange(y0 - pad, y1 + pad, step)
    gx, gy = np.meshgrid(xs, ys)

    # A coarse direct solve is exact enough for a smooth interior and takes
    # a second. The rim itself comes from the true distance field below.
    skip = 3
    cx, cy = xs[::skip], ys[::skip]
    mask = contains_xy(shape, *np.meshgrid(cx, cy))
    index = -np.ones(mask.shape, int)
    index[mask] = np.arange(mask.sum())
    n = mask.sum()
    j, i = np.nonzero(mask)
    rows, cols, vals = [index[j, i]], [index[j, i]], [np.full(n, 4.0)]
    for dj, di in ((0, 1), (0, -1), (1, 0), (-1, 0)):
        k = index[j + dj, i + di]
        ok = k >= 0
        rows.append(index[j, i][ok])
        cols.append(k[ok])
        vals.append(np.full(ok.sum(), -1.0))
    system = sparse.csc_matrix(
        (np.concatenate(vals), (np.concatenate(rows), np.concatenate(cols)))
    )
    film = np.zeros(mask.shape)
    film[mask] = spsolve(system, np.full(n, (skip * step) ** 2))
    grid = np.meshgrid(
        np.arange(len(ys)) / skip, np.arange(len(xs)) / skip, indexing="ij"
    )
    film = ndimage.map_coordinates(film, grid, order=3, mode="nearest")
    # The coarse mask has steps along the slanted sides. Each one would act
    # as a tiny prism and draw its own line of light on the floor.
    film = ndimage.gaussian_filter(film, 0.55 / step)

    def sample(grid, x, y):
        return ndimage.map_coordinates(grid, [(y - ys[0]) / step, (x - xs[0]) / step], order=3, mode="nearest")

    ring = get_coordinates(shape.exterior)
    pieces = STRtree(linestrings(np.stack([ring[:-1], ring[1:]], 1)))

    def cut(x, y):
        """Distance to the outline, positive inside, and squared half depth."""
        # An exact distance. A distance transform of the pixel mask would
        # leave steps along the slanted sides, and polished glass shows a
        # step of a hundredth of a pixel as a ripple in its highlight.
        rim = pieces.query_nearest(points(x, y), return_distance=True, all_matches=False)[1]
        rim = np.where(contains_xy(shape, x, y), rim, -rim)
        lift = sample(film, x, y)
        edge = 1 - np.exp(-np.maximum(rim, 0) / (0.62 * roll))
        # Nearly flat faces pass light straight through, so the bright shape
        # on the floor is still an arrow. A deeper dome would focus it to a
        # knot.
        dome = 1 - crown + crown * np.clip(lift / film.max(), 0, 1) ** 0.6
        return rim, np.where(rim > 0, depth**2 * edge * dome, depth**2 * rim / (0.62 * roll))

    # A ridge as sharp as the grid runs in steps wherever it crosses the
    # grid at an angle, and the picture behind the glass tears along it. The
    # ridge ends in the middle of each round corner, so everything closer to
    # the rim than that can stay exact.
    soft = ndimage.gaussian_filter(cut(gx.ravel(), gy.ravel())[1].reshape(gx.shape), 0.24 * corner / step)

    def measure(x, y):
        rim, square = cut(x, y)
        inner = np.clip((rim / corner - 0.4) / 0.5, 0, 1)
        inner = inner * inner * (3 - 2 * inner)
        return rim, square * (1 - inner) + sample(soft, x, y) * inner

    square = measure(gx.ravel(), gy.ravel())[1].reshape(gx.shape)

    zs = np.arange(-depth - 4 * step, depth + 5 * step, step)
    field = square[None] - (zs**2)[:, None, None]
    v, f, _, _ = marching_cubes(field.astype(np.float32), 0.0, spacing=(step,) * 3)
    # skimage orders axes z, y, x. The stage wants x right, y up, z front.
    v = v[:, ::-1].astype(float) + [xs[0], ys[0], zs[0]]

    # Between the grid points marching cubes can only guess, and its error
    # comes back each time a slanted side crosses a grid line. Glass turns
    # that rhythm into teeth along every highlight. So each vertex moves onto
    # the true surface, where the squared depth equals z times z.
    def slope(at, e=1e-3):
        x, y, z = at.T
        rise = lambda dx, dy: (measure(x + dx, y + dy)[1] - measure(x - dx, y - dy)[1]) / (2 * e)
        return np.column_stack([rise(e, 0), rise(0, e), -2 * z])

    for _ in range(3):
        g = slope(v)
        v -= g * ((measure(v[:, 0], v[:, 1])[1] - v[:, 2] ** 2) / (g**2).sum(1))[:, None]
    # Outward normals matter more than usual here. With them reversed the
    # renderer sees a bubble of air in a block of glass, which still looks
    # like glass until a steep angle turns the whole face into a mirror.
    normal = -slope(v)
    normal /= np.linalg.norm(normal, axis=1)[:, None]
    face = np.cross(v[f[:, 1]] - v[f[:, 0]], v[f[:, 2]] - v[f[:, 0]])
    if (face * normal[f[:, 0]]).sum() < 0:
        f = f[:, ::-1]
    # How far each vertex lies inside the outline. The sleeping cursor uses
    # it to paint its white border without a second mesh.
    border = measure(v[:, 0], v[:, 1])[0]
    # The photon tracer reads the same field, so light bends in exactly the
    # surface that the camera sees.
    lens = dict(rim=border.astype(np.float32), field=square.astype(np.float32),
                x0=xs[0], y0=ys[0], step=step, depth=depth)
    return v.astype(np.float32), f.astype(np.int32), normal.astype(np.float32), lens


def save(name, v, f, n, lens):
    OUT.mkdir(parents=True, exist_ok=True)
    np.savez_compressed(OUT / f"{name}.npz", v=v, f=f, n=n, **lens)
    print(f"{name}: {len(v)} vertices, {len(f)} triangles, "
          f"bounds {v.min(0).round(2)} {v.max(0).round(2)}")


def build():
    # A wide, slow roll toward the edge stacks several bright and dark lines
    # there, which is the outline the product draws around its pointer.
    save("pointer", *inflate(outline(), JOIN, 0.075, 1.9, 3.2, 0.12))
    # The colored sheet suspended inside: the same silhouette, drawn in.
    # Its corners are rounded again, since shrinking has made them sharp.
    core = outline().buffer(-1.95, quad_segs=ROUND).buffer(0.55, quad_segs=ROUND)
    save("core", *inflate(core, 0.55, 0.06, 0.42, 0.55))
    # Agents appear small and many at a time. A lighter mesh is enough.
    save("agent", *inflate(outline(), JOIN, 0.16, 1.9, 3.2, 0.12))

    # The input bar in voice mode: 352 by 64 pixels with full round ends.
    # film/stage/ask.py slides the ends together to grow it from a drop.
    bar = LineString([(-144, 0), (144, 0)]).buffer(32, quad_segs=ROUND)
    save("pill", *inflate(bar, 32, 0.6, 8.5, 15.0, 0.22))
    save("button", *inflate(Point(0, 0).buffer(17, quad_segs=ROUND), 17, 0.25, 4.6, 9.0, 0.35))


if __name__ == "__main__":
    # Two minutes of work that only this file can change the outcome of.
    if min((p.stat().st_mtime for p in OUT.glob("*.npz")), default=0) < Path(__file__).stat().st_mtime:
        build()
