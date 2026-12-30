"""Compare delivery settings against identical, pre-compression luma.

Run after deliver.py --bench. Compare the same seven seconds in the same
4:2:0 sampling domain so the measurements isolate compression. Full-frame
statistics complement the 1:1 RGB crops made directly from the final file.
"""
from argparse import ArgumentParser
import json
import math
import re
import subprocess

import numpy as np

from deliver import STAGE, TEST, video_filter, strip
from continuity import FPS

SHOTS=("title","native","swarm","web","macro","rust","draft")


def compare(lang="zh",width=3840,profiles=("x264","fine","nvenc","detail","print")):
    command=["ffmpeg","-loglevel","error","-xerror","-nostdin","-filter_complex_threads","6",
             "-threads","8","-framerate",str(FPS),"-i",str(strip(lang)/"%05d.png")]
    n=len(profiles)
    inputs=[]
    for name in profiles:
        path=STAGE/f"bench-{lang}-{width}-{name}.mp4"
        command+=["-threads","5","-i",str(path)]
        inputs.append(path)
    graph=f"[0:v]{video_filter(width)},split={n*2}"+"".join(f"[r{i}]" for i in range(n*2))
    for i in range(n):
        graph+=f";[{i+1}:v]split=2[s{i}][p{i}]"
        graph+=f";[s{i}][r{i*2}]ssim=stats_file=s{i}.txt[sout{i}]"
        graph+=f";[p{i}][r{i*2+1}]psnr=stats_file=p{i}.txt[pout{i}]"
    command+=["-filter_complex",graph]
    for i in range(n):command+=["-map",f"[sout{i}]","-map",f"[pout{i}]"]
    command+=["-an","-f","null","-"]
    folder=STAGE/f"stats-{lang}-{width}"
    folder.mkdir(parents=True,exist_ok=True)
    subprocess.run(command,cwd=folder,check=True)
    results={}
    for i,name in enumerate(profiles):
        s=(folder/f"s{i}.txt").read_text()
        p=(folder/f"p{i}.txt").read_text()
        y=np.array(list(map(float,re.findall(r" Y:([\d.]+)",s))))
        mse=np.array(list(map(float,re.findall(r" mse_y:([\d.]+)",p))))
        assert len(y)==len(mse)==len(TEST)
        mbps=inputs[i].stat().st_size*8*FPS/1e6/len(TEST)
        scores=dict(mbps=round(mbps,2),ssim_y=round(float(y.mean()),6),
                    psnr_y=round(10.*math.log10(255**2/mse.mean()),3),
                    minimum=round(float(y.min()),6),
                    shots={label:round(float(values.mean()),6)
                           for label,values in zip(SHOTS,np.array_split(y,len(SHOTS)))})
        print(name,scores,flush=True)
        results[name]=scores
    (folder/"results.json").write_text(json.dumps(results,indent=2))


if __name__=="__main__":
    p=ArgumentParser()
    p.add_argument("--width",type=int,default=3840)
    p.add_argument("--lang",choices=["zh","en"],default="zh")
    p.add_argument("--profiles",nargs="+")
    a=p.parse_args()
    if a.profiles:compare(a.lang,a.width,a.profiles)
    else:compare(a.lang,a.width)
