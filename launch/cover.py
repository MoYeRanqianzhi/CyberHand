"""Dedicated still photography from the glass title set, run in Blender.

Use the central pose of frame 56 with a closed shutter, and twice the
release resolution. Keep this exposure separate from the moving plates.
The CPU override lets the still share a workstation with the two film
cameras without assigning a third path tracer to the same graphics card.
"""
from argparse import ArgumentParser
from pathlib import Path
import sys

import bpy

sys.path.insert(0,str(Path(__file__).resolve().parent))
from lens import CACHE, take


def photograph(on_cpu):
    folder=CACHE/"cover"/"glass"
    folder.mkdir(exist_ok=True,parents=True)
    s=take("glass",7680,384)
    s.render.use_persistent_data=False
    s.render.use_motion_blur=False
    s.cycles.adaptive_min_samples=42
    s.cycles.adaptive_threshold=.005
    s.render.image_settings.color_depth="16"
    if on_cpu:
        s.cycles.device="CPU"
        s.cycles.denoising_use_gpu=False
        s.render.threads_mode="FIXED"
        s.render.threads=14
    s.frame_set(56)
    path=folder/"0056.work.png"
    s.render.filepath=str(path)
    print("Still exposure",s.cycles.device,s.render.resolution_x,s.cycles.samples,flush=True)
    bpy.ops.render.render(write_still=True)
    path.replace(folder/"0056.png")


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--cpu",action="store_true")
    photograph(p.parse_args(sys.argv[sys.argv.index("--")+1:]).cpu)
