"""A small acoustic section for the studio, terminal and wide reveal.

Short bows occupy the gaps between keyboard gestures. A low membrane in
a wooden shell carries the pulse while the larger electronic kit drops
out. Only the two widest shots bring in the sustained open pipes. Each
instrument is built from an excitation, resonant body and release here.
"""
from math import tau, sin
import numpy as np

from resonance import R, F, clock, band, unit, phase, ramp, hz, resonator, Rack, limit_saw


def short_bow(rack,key,stay,pressure=1.):
    """Opposed strokes on three slightly differently tuned strings."""
    t=clock(stay+.165)
    attack=rack.rng.uniform(.012,.027)
    gate=ramp(t,0,attack)*np.exp(-2.13*t)*ramp(t,stay+.149,stay-.027)
    timbre=ramp(t,0,.016)*ramp(t,stay*.73,.047)
    f=hz(key)
    out=np.zeros_like(t)
    for j in (-1,0,1):
        tune=2.**((j*7.+rack.rng.uniform(-2.3,2.3))/1200)
        phi=rack.rng.random()*tau
        pitch=f*tune*(1.-.026*np.exp(-t*82)+.0023*np.sin(tau*t*5.7+phi))
        travel=np.cumsum(pitch,dtype=np.float64)/R+phi
        wave=limit_saw(travel)
        bark=wave-band(wave,0,1600)
        out+=gate*(wave+bark*.51*timbre*pressure)
    out+=.106*rack.air(t,720,5800)*ramp(t,0,.004)*np.exp(-t*33)*pressure
    body=out*.41
    for freq,q,pow_ in [(256,2.1,.85),(490,1.9,.66),(980,2.2,.34),(2800,3.8,.37)]:
        body+=pow_*resonator(out,freq,q)
    return unit(band(body,71,5840))


def drum(rack,note,wood=0.,decay=.67):
    t=clock(decay)
    f=hz(note)
    y=np.zeros_like(t)
    for j,(mode,amp,loss) in enumerate([(1.,1.,8.),(1.594,.54,11.),(2.148,.33,14.),
                                       (2.295,.21,19.),(3.133,.128,28.),(3.598,.092,31.)]):
        p=phase(f*mode*(1.+(.14+.16*wood)*np.exp(-t*96.)))
        y+=amp*np.sin(p+.11*j)*np.exp(-loss*t/decay)
    strike=rack.air(t,174,3800)
    rim=rack.air(t,1460,12300)
    skin=unit(resonator(strike,830.,4.)+resonator(strike,1640.,7.))
    x=y+(.55+wood)*skin*np.exp(-91*t)+(.11+.26*wood)*rim*np.exp(-132*t)
    return unit(np.tanh(x*.83)*ramp(t,0,.00061)*ramp(t,decay,.68*decay))


def flue(rack,key,stay,edge):
    """Open, slightly breathy pipe. The pressure envelope brightens the
    upper partials first. Twin ranks beat slowly behind the brass.
    """
    t=clock(stay+.58)
    f=hz(key)
    a=ramp(t,0,.247)*ramp(t,stay+.568,stay-.158)
    x=np.zeros_like(t)
    pressure=.69+.3*np.sin(t*3.4+.17*key)
    breath=rack.air(t,85,1900)
    for shift in (-.0039,.0021):
        p=phase(f*(1.+shift+.0037*np.sin(22.3*t+shift*800)*a-.029*np.exp(-15*t)))
        tone=np.sin(p+.121*pressure*np.sin(p*2.))
        tone+=.31*np.sin(p*2.)*pressure+.26*np.sin(p*3.+.16)
        tone+=.124*edge*np.sin(p*5.)*pressure*a
        x+=tone
    x+=.33*unit(resonator(breath,2.*f,16))+.082*breath
    return unit(x*a)


def arrange(score,chords):
    r=Rack(78208)
    # Pulse variations in the centre of the film. On the close-ups the
    # full backbeat recedes to a single dry rim and the body answers it.
    for bar in [5,6,8,10,12,13,14,15,16,17,19,20,26,27,28,33,34,35,36,37,38,42,
                43,46,47,48,52,53,54,55,61,62,63,64,65,66,70,71,72,79,80,81,82,83]:
        desk=bar in [26,27,28,33,34,35,36,37,38,42,43,61,62,63,64,65,66]
        steps=[3,4,9,11,14] if bar%2 else [1,6,8,12,15]
        if bar in [42,43,61,62,63]:steps=[0,6,11]
        if bar in [17,48,81,83]:steps=[3,6,7,10,12.5,13.5,14.5]
        for j,step in enumerate(steps):
            k=chords[bar][0]+(12 if j%3==0 else 24)
            p=.44*sin(bar*.9+2.36*j)
            tone=drum(r,k+(7 if j==2 else 0),.88 if desk else .49,.54 if j%3==0 else .34)
            score.play("rails",bar,step+r.rng.uniform(-.021,.053),tone,
                       (.094 if desk else .117)*(.57 if j%3==1 else 1.),p,.251)
    # A contrary, bowed ostinato. Change direction when the edit crosses
    # the centre and extend the instruments up by an octave on the wall.
    for bar in [10,11,15,16,17,18,19,20,21,23,24,29,30,36,37,38,
                47,48,49,50,51,52,53,54,55,56,64,65,66,69,70,71,72,73,74,
                78,79,80,81,82,83,84,85]:
        peak=bar in [18,19,20,21,49,50,54,55,56,78,79,80,81,82,83,84]
        steps=([0,2,3,6,7,10,11,14] if bar%2 else [0,3,5,6,8,9,12,14]) if peak else [0,3,6,10,13]
        if bar in (21,49,66,83):steps=steps[:-1]
        if bar in (84,85):steps=[0,6,8,12] if bar==84 else [0,5,10]
        for j,step in enumerate(steps):
            index=([1,2,3,1,4,3,2,3] if bar%2 else [2,1,2,3,1,3,4,2])[j]
            heavy=j in (0,3,6)
            f=chords[bar][index]-(12 if j%3==0 and index>1 else 0)
            s=.22 if heavy else .105
            if bar in (84,85):s=.377
            level=(.109 if peak else .061)*(.99 if heavy else .61)
            pos=step-.052+r.rng.uniform(-.027,.032)
            score.play("strings",bar,pos,short_bow(r,f,s),level,-.47,.36)
            if peak:
                upper=f+(12 if bar in [18,19,20,54,55,81,82,83] else 0)
                score.play("strings",bar,pos+.079,short_bow(r,upper,s*.86,.71),level*.72,.65,.42)
    for bar,duration,level in [(22,1.73,.051),(23,1.74,.04),(24,1.42,.038),
                                (57,1.76,.064),(67,1.71,.052),(68,1.5,.042),
                                (81,1.71,.026),(82,1.8,.042),(83,1.18,.053),
                                (84,1.86,.084),(85,1.45,.059)]:
        for j,p in [(2,-.53),(4,.71),(5,.073)]:
            f=chords[bar][j]+(12 if j==5 and bar==84 else 0)
            score.play("strings",bar,-.095,flue(r,f,duration,.75),level,p,.58,.078)
