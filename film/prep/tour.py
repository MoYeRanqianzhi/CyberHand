"""The controls that the pointer calls by name, when it gets to each, and
where each name stands.

Shared by the stage, the labels and the sound.
"""

NAMES = 240
STEP = 15  # an eighth note
TOUR = ["head", "nav1", "field", "chart", "volume", "live", "check1", "ghost", "send"]

# A name never covers a control. Along the top they climb with the edge of the
# board, on the right they stand beside it, and the chart has its own below.
# Where the wire starts, as a share of the control's size from its middle, then
# the way to the label in pixels of a 1920 page, then the end of the label that
# takes the wire: 0 is the left one, 1 the right one.
LABELS = {
    "nav1": ((-0.06, 0.5), (-22, -54), 1.0),
    "head": ((-0.20, 0.5), (-16, -58), 0.90),
    "field": ((0.49, 0.40), (3, -116), 0.86),
    "ghost": ((0.16, 0.5), (-8, -98), 0.55),
    "send": ((0.5, 0.3), (52, -14), 0.0),
    "check1": ((0.5, 0.0), (56, 30), 0.0),
    "live": ((0.5, 0.15), (44, 0), 0.0),
    "volume": ((0.5, -0.2), (40, 38), 0.0),
    "chart": ((0.5, -0.42), (50, 62), 0.0),
}


def visits():
    return {key: NAMES + 12 + i * STEP for i, key in enumerate(TOUR)}
