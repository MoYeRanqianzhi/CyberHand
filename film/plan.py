"""The clock. Picture, light, titles and music all count from here.

At 120 beats a minute and 60 frames a second a beat is exactly 30 frames,
so a cut, a click and a drum can share the same frame number.
"""

FPS = 60
BEAT = 30
BAR = 120

# Name and length in bars. The order here is the order on screen.
ORDER = [
    ("page", 4),
    ("macro", 2),
    ("title", 2),
    ("see", 4),
    ("click", 1),
    ("drag", 1),
    ("type", 1),
    ("draw", 1),
    ("paint", 2),
    ("ask", 4),
    ("prism", 2),
    ("swarm", 4),
    ("esc", 3),
    ("done", 2),
    ("craft", 3),
    ("agents", 2),
    ("end", 4.5),
]

SHOTS = {}
_at = 0
for _name, _bars in ORDER:
    SHOTS[_name] = (_at, int(_bars * BAR))
    _at += int(_bars * BAR)
TOTAL = _at

LANGUAGES = ("zh", "en")
