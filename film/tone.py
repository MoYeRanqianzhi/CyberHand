"""Files with scene light in them, and single colors on the way to a display.

Whole frames go through film/pixels.py."""

import cv2
import numpy as np
import OpenEXR


def read(path):
    """Linear RGB float32 from an EXR written by a stage script."""
    with OpenEXR.File(str(path)) as image:
        parts = image.channels()
        key = "RGB" if "RGB" in parts else "RGBA"
        return parts[key].pixels[..., :3].astype(np.float32)


def encode(x):
    x = np.clip(x, 0, 1)
    return np.where(x <= 0.0031308, 12.92 * x, 1.055 * x ** (1 / 2.4) - 0.055)


def write(path, srgb, quality=95):
    img = (np.clip(srgb, 0, 1) * 255 + 0.5).astype(np.uint8)[..., ::-1]
    cv2.imwrite(str(path), img, [cv2.IMWRITE_JPEG_QUALITY, quality])
