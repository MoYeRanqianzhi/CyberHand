"""The controls that the pointer calls by name, and when it gets to each.

Shared by the stage, the labels and the sound.
"""

NAMES = 240
STEP = 15  # an eighth note
TOUR = ["head", "nav1", "field", "chart", "volume", "live", "check1", "ghost", "send"]


def visits():
    return {key: NAMES + 12 + i * STEP for i, key in enumerate(TOUR)}
