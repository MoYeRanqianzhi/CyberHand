# Source plates

- `desk.webp`, `glass.webp`, `macro.webp` and `orbit.webp` are optical renders from the CyberHand launch film. These source prints travel with this edit. No neighboring checkout or external link is consulted at build time.
- `fonts/` contains the Inter, Noto Sans SC and JetBrains Mono variable fonts. Their SIL Open Font License notices accompany them. Use the bundled copies so a font substitution cannot move a callout.
- `native/` retains the actual premultiplied surfaces of the two product languages and the pointer. Some PNGs contain differences and will look strange in an image browser. See `capture/pack.py` and `art.plate` for the reversible transform. `frames.json` records geometry, checksum, parent and provider inputs. The channel forms contain no usable keys.
- `commands.json` contains the literal version lines from a disposable npm installation. `replies.json` contains just the two first-message prompts and text-only cards delivered through the real interaction API. The temporary users, inference transcripts and service logs are not release assets.
- The optional voice model and language encoder are separate downloads with their own terms. They do not belong in this directory. See the lesson production guide for voice credits and replacement.
