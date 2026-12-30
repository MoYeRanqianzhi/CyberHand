"""A single silent voice instruction, visible edits and a glass numeral.

The quote is type laid beside the photographed control. Keep it clear of
the full window, including its shadow. Never bake transcription into the
app surface or play a voice through the music/foley buses.
"""
import numpy as np

from timeline import REEL,ease,arc,window
from arrival import OCEAN
from paint import BLACK,BLUE
from schedule import VOICE
from speaking import BEGIN,SEND,RECT,WALL,negative


def strip(c,i,alpha):
    key="typing" if i<BEGIN else "speaking"
    x,y,r,b=RECT[key]
    def pixels():
        return np.fromfile(negative(c.lang,i),np.uint8).reshape(b-y,r-x,4)
    plate=c.lib.play("strip",(c.lang,i),pixels)
    c.desk.use(1)
    direct=c.w==3840 and c.zoom==1. and alpha==1.
    c.layer(plate,(x+r)*.25,(y+b)*.25,(r-x)*.5,(b-y)*.5,
            mode=4 if direct else 3,a=alpha)
    c.ground.use(1)


def instruction(c,t):
    # Real input before the click and real compact state afterwards. A
    # short rack between them keeps both controls at native aspect ratio.
    i=c.index-REEL["voice"]
    intro=ease(t,-2,12)
    fold=ease(t,BEGIN,39)
    exit=ease(t,207,225)
    save=c.desk
    try:
        c.desk=c.lib.get(WALL)
        c.start(still=1.,scale=1.+.042*(1-intro+exit))
        if i<BEGIN:
            c.camera(960,540,1.-.119*(1-intro))
            strip(c,i,intro)
        else:
            # At the change of width, the action lens stays underneath
            # the click. The compact surface then docks beside the quote.
            c.camera(960-639*(1.-fold),540,1.+.098*exit)
            strip(c,i,1.-exit)
    finally:
        c.desk=save
    c.camera()
    x,y=arc(t,-3,21,(1812,823),(1576,549),67)
    c.pointer(x,y,3.23,hit=(t-21)/60,a=window(t,-1,10,23,29))
    # The only writing is on the film plane. The real meter and timer
    # are free to run, independently, in the compact product surface.
    z=window(t,32,48,207,225)
    c.icon("wave",1176,363,42,BLUE,a=z)
    c.text(1223,362,c.L("语音输入","Voice input"),39,BLUE,625,"l",a=z)
    top=c.L("发布会改到","Move the launch")
    bottom=c.L("晚上八点。","to 8 PM.")
    assert top+("" if c.zh else " ")+bottom==VOICE[c.lang]
    for j,words in enumerate((top,bottom)):
        enter=ease(t,44+56*j,74+56*j)
        c.text(1158,506+137*j+46*(1.-enter)-43*exit,words,
               ([102,118] if c.zh else [86,127])[j],BLACK,659,"l",d=5,
               maxw=677,stops=OCEAN if j else None,
               defocus=5*(1-enter),a=enter*(1.-exit))
    x,y=arc(t,162,191,(1239,896),(937,550),54)
    c.pointer(x,y,3.19,hit=(t-191)/60,a=window(t,164,176,198,212))


def invitation(c,t):
    # Reuse the photographed numeral at its actual optical cadence. Its
    # left side clears after the dolly, just in time for the invitation.
    c.start()
    c.layer(c.negative_frame("eight",88+c.index-REEL["eight"]),960,540,1920,1080)
    a=ease(t,102,141)
    b=ease(t,116,157)
    c.text(145,421+44*(1-a),c.L("CyberHand 新品发布会","CyberHand product launch"),
           46,BLUE,614,"l",track=-1.25,maxw=805,a=a,defocus=5*(1-a))
    c.text(137,566+57*(1-b),c.L("今晚八点见。","See you at 8 PM."),
           c.L(127,112),BLACK,667,"l",d=5,maxw=836,a=b,defocus=7*(1-b))


def change(c,name):
    t=c.n-REEL[name]
    if name=="voice":return instruction(c,t)
    if name=="sync":
        from reschedule import parallel
        return parallel(c,t)
    if name=="eight":return invitation(c,t)
    raise KeyError(name)
