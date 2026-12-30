"""Physical layers in the two launch mixes. All sound originates here.

The same material appears at three scales: the moving edge of the editor,
the glass loop on the stage, and the formation of the final cursor. Vary
the speed, mass, acoustic distance and number of contacts, not the pitch
of a single recycled interface sample. No recording or sound library is
read by this module.
"""
from math import pi, tau
import numpy as np

from continuity import RATE as R
from resonance import Rack, F, hz, clock, band, resonator, phase, ramp, unit


def close(x,length=.004):
    """Short, squared edge windows prevent truncated tails at micro cuts."""
    n=min(max(round(length*R),1),len(x)//2)
    w=np.linspace(0.,1.,n,dtype=F)**2
    x[:n]*=w
    x[-n:]*=w[::-1]
    return x


def traverse(x,start,end,curve=1.):
    # Equal-energy pan. A small time offset in the high band only creates
    # the moving shadow of the nearby edge without losing the centre in
    # mono. The offset crosses zero at the centre.
    p=np.linspace(0.,1.,len(x),dtype=F)
    a=np.clip(start+(end-start)*p**curve,-.99,.99)
    treble=band(x,1980)
    body=x-treble
    i=np.arange(len(x))
    sides=[]
    for side in [-1,1]:
        delay=np.clip(-side*a,0,1)*.00031*R
        sideband=np.interp(i-delay,i,treble,left=0.).astype(F)
        sides.append((body+sideband)*np.sqrt(.5+.5*side*a))
    return np.column_stack(sides)


class Materials(Rack):
    def detent(self,mass=1.,spring=1.):
        """A short lever throw followed by the quieter return of its stop."""
        pitch=self.rng.uniform(.94,1.08)/mass
        t=clock(.21*mass)
        u=t/mass
        exc=self.air(t,1600,13400)
        skin=self.air(t,380,4100)
        y=(exc*.65+skin*.32)*np.exp(-u*533)
        delay=self.rng.uniform(.006,.013)
        v=np.maximum(0.,u-delay)
        y+=np.where(u>delay,(skin*.72+exc*.23)*np.exp(-v*275),0.)
        for f,amp,decay in [(337,.53,64),(1003,.26,83),(1879,.161,113),(4011,.072,192)]:
            y+=amp*np.sin(tau*f*pitch*t+.19)*np.exp(-u*decay)
        v=np.maximum(0.,u-.055/spring)
        y+=ramp(v,0,.00034)*(.22*skin+.19*np.sin(tau*v*1640))*np.exp(-v*156)
        return unit(close(y,.00024))

    def glint(self,note=73,length=.48,soft=.6):
        """Thin-film tension followed by resonances inside the thicker rim."""
        t=clock(length)
        u=t/length
        f=hz(note)
        y=np.zeros_like(t)
        for j,(ratio,level,loss) in enumerate([
            (.5,.24,8.),(1.,.8,5.1),(1.995,.27,8.4),(2.228,.19,18.8),
            (3.743,.117,21.),(4.871,.084,23.4),(7.16,.057,36.)]):
            if ratio*f>16500:continue
            wet=.041*(1.38-soft)*np.exp(-u*(62.-2*j))+.014*np.exp(-u*14)
            bend=phase(f*ratio*(1.-wet))
            y+=level*np.sin(bend+.16*j)*np.exp(-loss*u)*(.92 if j<3 else 1.-soft*.83)
        y+=self.air(t,3300,14900)*(.227-.173*soft)*np.exp(-u*164)
        return unit(y*ramp(t,0,.00056+.0042*soft)*ramp(u,1.,.79))

    def slip(self,length,speed=1.,hard=.56):
        """A single fine scrape over a brushed metal edge, accelerating
        into a broad arc. The short repeated ribs share the same motion.
        """
        t=clock(length)
        u=t/length
        groove=phase((37+203*np.sin(pi*u)**2)*speed)
        y=self.air(t,1240,9500)*(.58+.17*np.sin(groove))
        y+=self.air(t,132,1470)*1.06
        exc=self.air(t,2100,12000)
        y+=exc*hard*np.maximum(0,np.sin(groove))**9
        # The scrape itself is broad. Two tiny surgical chirps sit in it.
        for f,s in [(290.,1.),(801.,.62),(1973.,.29)]:
            p=phase(f*(1.+.35*np.sin(pi*u))*(1.-.24*u)*speed)
            y+=np.sin(p)*s*.48
        return unit(y*ramp(u,0,.48)*ramp(u,1.,.48)**1.42)

    def pass_by(self,length=.7,pitch=1.,near=.34,energy=1.):
        """Doppler motion on a filtered stream of air and a whirring rim.
        Distance controls both acoustic level and the spectral balance.
        """
        t=clock(length)
        u=t/length
        axis=(u-.48)*3.1
        r=np.sqrt(axis**2+near**2)
        flow=1./(r+.061)
        doppler=np.clip(1.-.324*axis/r,.33,1.75)
        p=self.air(t,64,683)
        q=self.air(t,760,4320)
        x=self.air(t,4160,13200)
        w=energy*np.minimum(1.,.25*flow)
        y=p*(.71+.09*flow)+q*(.195+.48*w)+x*(.041+.324*w**2)
        for i,f in enumerate([85,161,304,490,822,1770]):
            f=f*pitch*doppler*(1.+.042*np.sin(tau*t*(2.1+.21*i)))
            y+=np.sin(phase(f))*(.42-.057*i)*(.91+energy*.37)
        y*=flow*ramp(u,0,.356)*ramp(u,1.,.69)
        return unit(y)

    def split(self,pitch=1.):
        """A tape-machine splice. Servo, steel on steel, then new tension."""
        t=clock(.287)
        y=self.air(t,680,9100)*ramp(t,0,.039)*ramp(t,.048,.043)
        y+=self.air(t,1610,15240)*np.exp(-np.abs(t-.046)*367)*2.16
        u=np.maximum(t-.046,0.)
        for f,level in [(270,.98),(519,.7),(1890,.38),(5536,.21)]:
            y+=ramp(u,0,.00044)*np.sin(tau*pitch*f*u)*level*np.exp(-u*36)
        y+=.39*self.air(t,192,1882)*np.exp(-np.abs(t-.113)*101)
        return unit(y*ramp(t,.28,.21))

    def bowed(self,note,length,pressure=.8):
        """Friction in an inharmonic solid. The moving contact excites a
        different group of partials at each point along a curved rail.
        """
        t=clock(length)
        u=t/length
        f=hz(note)
        x=self.air(t,255,8500)
        y=np.zeros_like(t)
        for j,(ratio,amp) in enumerate([(1,.77),(1.997,.55),(3.013,.35),
                                         (4.065,.22),(5.63,.094),(8.152,.091)]):
            if ratio*f>12100:continue
            v=.5+.5*np.sin(tau*u+.98*j)
            sweep=phase(f*ratio*(.996+.0057*v+.00265*np.sin(17*t+j)))
            voice=np.sin(sweep+.3*np.sin(tau*u))
            rough=unit(resonator(x,f*ratio,26.+17*j))
            y+=amp*(voice*.56+rough*(.91+.28*j))*(.08+v**(2.1-.6*pressure))
        y+=.023*x*pressure
        return unit(y*ramp(u,0,.46)*ramp(u,1.,.53))

    def reverse_air(self,length,ratio):
        """Acceleration under a silent cut, from rough to a fine edge."""
        t=clock(length)
        u=t/length
        motor=phase((12.+97.*u**3)*ratio)
        x=self.air(t,235,3500)*(.3+.7*u)
        x+=self.air(t,57,382)*(.94-.46*u)
        x*=.14+.86*(.5+.5*np.cos(motor))**3
        for f,amt in [(187,.39),(475,.27),(1162,.148)]:
            x+=amt*np.sin(phase(f*ratio*(.76+u**2))+.4*np.sin(motor))
        return unit(x*ramp(u,0,.98)**1.2*ramp(t,length,length-.013))

    def seat(self,note=33,size=1.):
        """A dry low-mid click from weight meeting a surface. Include an
        octave and a third partial so the hit survives small loudspeakers.
        """
        t=clock(.88*size)
        u=t/size
        v=phase(hz(note)*(1.+2.32*np.exp(-61.*u)+.16*np.exp(-4.6*u)))
        y=np.sin(v)+.53*np.sin(2.07*v)*np.exp(-u*6.)+.39*np.sin(3.46*v)*np.exp(-u*8.5)
        y+=.52*self.air(t,76,890)*np.exp(-u*20.)
        y+=.22*self.air(t,2250,10400)*np.exp(-u*126.)
        return unit(y*np.exp(-8.4*u)*ramp(t,0,.0016)*ramp(u,.87,.67))
