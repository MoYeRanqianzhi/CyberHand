"""A loose ground of mineral colors beneath the two detailed fish.

The stream follows two intersecting wakes. Directional bristles run
together along the outer bends and break away near the open sheet. The
painted rings and their gold rims form the last pen gesture in camera.
"""
from math import pi,cos,sin
import numpy as np

from strokes import (vec, smooth, normal, unit, mix, WET, PEN, GOLD,
                     SILK, DRY, SOFT, POOL, BRASS, WHITE)


def wash(p):
    r=p.rng
    colors=["006785","0085a6","045777","118d94","215668","54ac9f","dfc79a","206886"]
    paths=[
        [[-106,639],[147,620],[440,672],[553,842],[601,959],[871,1138]],
        [[-198,890],[83,785],[319,803],[530,975],[725,1049],[1283,1148]],
        [[1069,-138],[1341,96],[1370,199],[1501,349],[1735,407],[2063,378]],
        [[923,-87],[1288,2],[1522,148],[1685,227],[1862,247],[2043,146]],
        [[-121,488],[192,586],[431,562],[702,447],[1022,518],[1323,627],[1664,514],[2059,511]],
        [[231,9],[571,101],[831,50],[1082,-123]],
        [[863,1218],[1270,942],[1499,928],[1701,1049],[1939,1064]],
    ]
    for j,raw in enumerate(paths):
        n=251
        pts=smooth(raw,n)
        tangent=unit(np.gradient(pts,axis=0))
        side=normal(tangent)
        x=np.linspace(0,1,n)
        far=j in (4,5,6)
        base=112 if j<4 else 39
        t0=117+j*21
        p.add(pts,[base,base*1.47,base*1.9,base,base*.62],"439e99",
              .36 if j<4 else .12,(t0,t0+81),SOFT)
        for k in range(119 if not far else 53):
            delta=r.normal(0,.57)*base
            spread=r.uniform(-.52,.52)*base
            xy=pts+side*(delta+spread*np.sin(x*6.36+.79*j)+4.7*np.sin(x*19+j+delta*.03))[:,None]
            begin=r.integers(0,135)
            stop=min(n,begin+r.integers(37,193))
            xy=xy[begin:stop]
            s=r.uniform(1.,17.)*(.49 if far else 1.)
            a=r.uniform(.118,.45)*(.41 if far else .91)
            if k%6==1:s*=1.81
            tone=r.choice(colors)
            if k%9==0:tone=WHITE
            when=t0+begin*.31+r.uniform(1,137)
            p.add(xy,[.01,s,s*r.uniform(.23,1.58),s*.79,.01],
                  [tone,r.choice(colors),tone],a,(when,when+34),DRY if k%2 else WET,
                  ("river"+str(j)) if k in (0,26) else "")
        # Wet hairline currents and gilt flecks. The density falls away
        # where two brush paths converge behind the fish.
        for k in range(48 if not far else 19):
            scale=r.normal(0,.722)*base
            pts2=pts+side*(scale+base*.41*np.sin(x*4.1+j+scale*.0034)+
                             7.51*np.sin(x*11.1+j+scale*.0114))[:,None]
            a=r.integers(0,156)
            b=min(n,a+r.integers(22,181))
            width=r.uniform(.51,2.17)
            start=t0+r.uniform(134,230)
            p.add(pts2[a:b],[.03,width,.27,width*.62,.06],
                  WHITE if k%4 else BRASS,r.uniform(.29,.741),(start,start+39),
                  SILK if k%4 else GOLD)
            if k%4==2:
                p.scatter(pts2[b-1],[32.,26.],11,.99,(start,start+33))
    for i in range(37):
        # Water beading on the outer turn. A narrow painterly halo and
        # offset glint distinguish each droplet from a background spark.
        x,y=vec([1516.,347.])+r.normal(size=2)*[175.,112.]
        if i%2:x,y=1920-x,1080-y
        if x<32 or x>1888 or y<19 or y>1057:continue
        size=r.uniform(2.,15.)
        start=331+r.uniform(0,103)
        p.point([x,y],size*1.23,"047691",.17,(start,start+5),SOFT)
        p.point([x,y],size,WHITE,.42,(start+2,start+8),POOL)
        phi=np.linspace(-3.39,1.23,36)
        q=np.stack((x+size*np.cos(phi),y+size*np.sin(phi)),axis=-1)
        p.add(q,[.01,.16*size,.52,.05],WHITE,.86,(start+3,start+14),SILK)
        p.point([x-size*.45,y-size*.42],size*.16,"fffef3",.887,(start+5,start+11),PEN)


def leaves(p):
    r=p.rng
    def blade(center,delta,dist,w,t,idx,n):
        side=normal(unit(delta))
        axis=smooth([center,center+delta*.35+side*dist*.58,
                     center+delta*.74+side*dist,center+delta],72)
        d=normal(unit(np.gradient(axis,axis=0)))
        pressure=np.sin(np.linspace(0,pi,len(axis)))**.847
        stripe=d*(w*pressure)[:,None]
        tint=["164858","14495e","155865","046462","216e61","008376","307876"]
        top=["0b6072","008677","1b8f78","55a588","8ebb80","6eb698"]
        p.add(axis,[.12,w*.67,w,w*.93,w*.38,.09],[r.choice(tint),r.choice(top)],
              .87,(t,t+23),WET,"leaf" if idx==1 else "")
        for k in [-.64,-.44,-.39,-.27,-.09,.13,.16,.47,.65,.89]:
            ink=r.choice(tint if k<0 else top)
            p.add(axis+stripe*k,[.04,.16*w,.24*w,.03],[ink,r.choice(top)],
                  r.uniform(.52,.78),(t+4,t+27),DRY)
        p.add(axis-.07*stripe,[.12,1.33,.84,.09],BRASS,.91,(t+21,t+39),GOLD)
        for j in range(14):
            pos=r.integers(9,55)
            for s in [-1,1]:
                q=[axis[pos],axis[pos+5]+stripe[pos+5]*s*.53,axis[pos+12]+stripe[pos+12]*s*.8]
                p.add(q,[.03,.42,.12],WHITE,.57,(t+28+j,t+34+j),PEN)
        p.scatter(axis[-1],[19.,17.],18,.86,(t+19,t+61))
    for i,(center,heading) in enumerate([((-34,955),-.26),((1914,13),pi*.81)]):
        for j in range(15):
            phi=heading-.958+1.75*j/14
            length=r.uniform(134,492)
            end=vec([cos(phi),sin(phi)])*length
            blade(vec(center)+r.normal(size=2)*28,end,r.uniform(-72,67),
                  r.uniform(10,35),319+6*j+i*31,j,i)


def current(p):
    # The final spiral winds out from the contact point. Its stroke time
    # drives the hero glint and the last clean cursor pickup in the editor.
    for i,(center,direction) in enumerate([((1246.,504.),1),((673.,594.),-1)]):
        for j in range(7):
            phi=np.linspace(.45+pi*.25*j,pi*(2.36-.06*j)+1.27,123)
            rad=18+j*10.3+phi*5.05
            xs=rad*np.cos(phi)
            ys=rad*np.sin(phi)*.516-.17*xs
            coords=vec(center)+np.stack((xs+16,ys+13),axis=1)*direction
            k=1.7+.53*(j%3)
            s=467+j*8.57
            color="e5f8ef" if j%2 else "008087"
            p.add(coords,[.14,k*.52,1.,k*.57,.07],color,.52,(s,s+42),SILK)
            p.add(coords+vec([.42,1.7]),[.02,.68,.56,.06],BRASS,.85,(s+2,s+49),GOLD,
                  ("foam" if not i else "leaf") if j==5 else "",hero=True)
            p.scatter(coords[59],[25,15],20,.951,(s+3,s+39))
        p.scatter(vec(center),[81.,47.],74,1.27,(463,562),WHITE,PEN,.91)
