"""Frame-locked dispatch for the two 88-bar versions.

Edits are selected on the centre of exposure. An accelerated whip-pan
can overshoot a key by a fraction of a frame, but never blend between
unrelated cameras. Choreography always uses c.n, never wall-clock time.
"""
from continuity import REEL, FRAMES


def shot(c):
    n=c.index
    if n<REEL["files"]:
        from arrival import brief
        return brief(c)
    if n<REEL["data"]:
        from arrival import files
        return files(c)
    if n<REEL["team"]:
        from relay import data
        return data(c)
    if n<REEL["intro"]:
        from relay import team
        return team(c)
    if n<REEL["run"]:
        from suite import edit
        return edit(c)
    if n<REEL["stage"]:
        from inspect_site import checks
        return checks(c)
    if n<REEL["wall"]:
        from build import development
        return development(c)
    assert n<FRAMES,n
    from finale import wall
    return wall(c)
