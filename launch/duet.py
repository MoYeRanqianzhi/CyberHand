"""A moving glass frequency sculpture for the connectivity passage.

Each bar has its own dyed jacket and suspended emission strip. Rays enter
the jacket twice before they reach the lens. All movement is baked on
rigid parts. The final radial array refers back to the event's dial mark.
"""
from math import pi, tau
import numpy as np
from optics import kit


def smooth(u,start,end):
    p=np.clip((u-start)/(end-start),0.,1.)
    return p*p*(3.-2.*p)


def stage(count):
    mat,n=kit.material("Daylight alabaster")
    pos=n("NewGeometry").outputs["Position"]
    x,y,_=n("SeparateXYZ",Vector=pos).outputs[:3]
    tone=n.ramp(n.remap(n.math("ADD",x,n.math("MULTIPLY",y,.68)),-9.,8.),
                [(0,(.80,.86,1.)),(.37,(.99,.975,.985)),(.78,(.79,.90,.98)),(1.,(.73,.82,.97))])
    n.surface(n("BsdfPrincipled",Base_Color=tone,Roughness=.302,Metallic=.04,
                Emission_Color=tone,Emission_Strength=.114))
    kit.add("Set",kit.mesh("Set",[(-60,-60,0),(60,-60,0),(60,60,0),(-60,60,0)],[(0,1,2,3)]),mat=mat)
    kit.area("Soft sheet",(9.5,5.4),496,(-6,4,9),color=(1.,.97,.94))
    kit.area("Narrow reflector",(7,.22),161,(3,5,6),color=(.56,.86,1.))
    kit.area("Silver",(11,.55),181,(5,-4,5),color=(.89,.926,.99))
    kit.area("A peach edge",(4,.52),127,(-4,-3,4),color=(1.,.62,.40))
    kit.sun((-.62,.87,2.17),1.89,6.2,(.98,.98,1.))
    t=np.arange(-1,count+1)/(count-1)
    shell=kit.slab("Capsule",.185,2.26,.286,.091,.071,9,14)
    thread=kit.slab("Filament",.071,2.05,.056,.033,.025,6,10)
    dye=np.array([(.04,.65,.94),(.06,.86,.93),(.021,.28,.99),(.19,.12,.98),
                  (.51,.085,.96),(.99,.32,.67),(1.,.58,.28)])
    k=29
    for i in range(k):
        place=i/(k-1)
        center=place-.5
        u=2*center
        phase=tau*(i/k-.25)
        rgb=np.array([np.interp(place,np.linspace(0,1,len(dye)),c) for c in dye.T])
        jacket,n=kit.material(f"Low iron {i}")
        tint=tuple(.53+.46*rgb)
        n.surface(kit.crystal(n,1.478,29.,tint,.012,313.))
        optic,n=kit.material(f"Filter {i}")
        q=6.*t-1.35*place
        shine=.6+.4*np.sin(tau*q)
        pulse=n.value(.72+5.21*shine**5,"Reflected wave")
        color=tuple(rgb)
        n.surface(n("MixShader",Fac=.127,
            i1=n("BsdfTransparent",Color=tuple(.188+.812*rgb)),
            i2=n("Emission",Color=color,Strength=pulse)))
        dial=smooth(t,.568,.806)
        wave=2.1*tau*t
        d=1-.86*abs(u)**1.25
        envelope=.19+d*(.74+.28*np.sin(13*u-wave*2.1)+.24*np.cos(9*u+wave))
        envelope+=.86*d*np.exp(-((u-.58*np.sin(wave*2.4))/.28)**2)
        w=smooth(t,.053,.258)
        level=(1-w)*(.45+.43*np.cos(pi*u))+w*envelope
        shrink=smooth(t,.535,.677)
        size=level*(1-shrink)+shrink*(.58+.092*np.sin(4*phase+wave*1.21))
        # Bend the entire row into a circle of decreasing radius. Following
        # a common arc keeps the prisms in order, even mid-gesture. A direct
        # interpolation between coordinates made neighbouring parts cross.
        theta=tau/k*dial
        step=6.48/(k-1)*(1-dial)+dial*2.09*tau/k+.039*np.sin(dial*pi)
        radius=step/np.maximum(theta,1e-5)
        beta=theta*(i-(k-1)/2.)
        alpha=beta+(.82*(t-.78)+.087)*dial**2
        x=np.where(dial>1e-4,radius*np.sin(alpha),center*6.48)
        y=radius*(.5+.5*np.cos(theta*(k-1)*.5)-np.cos(alpha))
        y+=(.35*np.sin(3*u+wave)+.18*np.sin(6*u-1.21*wave))*(1-dial)
        z=.59+.11*np.cos(phase*3+.57*wave)+.29*np.sin(dial*pi)*(1+np.cos(phase))
        beta=.21*(1-dial)*np.cos(wave+4*u)+.11*dial
        gamma=.087*np.sin(4*u+wave)
        loc=np.stack((x,y,z),axis=-1)
        angles=np.stack((gamma,beta,alpha),axis=-1)
        scale=np.stack((1+.18*dial,size,1+.09*dial),axis=-1)
        for part,paint,name in [(shell,jacket,"Prism"),(thread,optic,"Spectrum")]:
            ob=kit.add(name,part,mat=paint)
            kit.pose(ob,loc=loc,scale=scale)
            kit.bake(ob,"rotation_euler",angles)


def track(t,move):
    x,y,z,span,elev,yaw,roll,aperture=move(t,[
        (0.,-.41,.23,.62,3.97,27.,-43.,-24.,.68),
        (.096,-2.61,.12,.61,12.5,53.,-16.,-12.,1.98),
        (.29,-3.29,.08,.65,14.73,69.,-6.,-5.5,2.72),
        (.50,-3.08,.10,.69,14.43,76.,4.,1.,2.98),
        (.67,-2.99,.22,.76,15.87,65.,11.,4.,2.42),
        (.83,-2.83,.03,.61,13.55,73.,8.,1.6,2.73),
        (1.,-2.74,0.,.59,13.03,82.,-1.,0.,3.11)])
    return x,y,z,span,elev,yaw,roll,aperture,(0.,0.,.63)
