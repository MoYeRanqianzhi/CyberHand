"""Ten hands at work, first from close by, then all of them at once."""

from kit import *
from office import Office


def build(stage):
    t = stage.t
    Office(stage)
    last = stage.length + 40
    look = ease.flow(t, [(-1, (-27.0, 10.5, 2.5)), (110, (-15.0, 11.5, 2.5)), (205, (15.0, 10.5, 2.5)), (300, (19.0, -7.0, 2.0)), (385, (1.0, -4.0, 1.0)), (last, (-0.6, -0.6, 0.0))])
    camera(stage, look,
           distance=ease.flow(t, [(-1, 43), (110, 46), (205, 54), (300, 62), (385, 101), (last, 137)]),
           elevation=ease.flow(t, [(-1, 38), (110, 42), (205, 47), (300, 47), (385, 56), (last, 63)]),
           azimuth=ease.flow(t, [(-1, -30), (110, -16), (205, 9), (300, 20), (385, 8), (last, 0)]),
           lens=45, fstop=0.16, focus=look)
