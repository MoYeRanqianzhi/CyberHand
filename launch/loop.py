"""The show's recurring eight is a continuous ribbon of optical glass.

One curve runs through the data, the stage artwork and the opening sting.
This is the film inside the film. The preview monitor and the mobile website
are allowed to reuse the finished negative, never a painting or another ad.
"""
import numpy as np
from optics import kit


def ribbon(key, major, minor, slide=0., offset=0., *, samples=960, sides=68):
    # The two arcs pass at different heights. The rotating cross-section
    # avoids a pinched singularity at the waist, even in the grazing shot.
    t = np.linspace(0., 2*np.pi, samples, endpoint=False)
    phi = np.linspace(0., 2*np.pi, sides, endpoint=False)[None, :, None]
    x = 1.33*np.sin(2*t)*(1.-.12*np.sin(t))
    y = 2.55*np.sin(t)
    z = 1.44 + .68*np.cos(t) + .15*np.sin(3*t+.32)
    center = np.stack((x, y, z), axis=1)
    along = np.roll(center, -1, 0)-np.roll(center, 1, 0)
    along /= np.linalg.norm(along, axis=1)[:, None]
    width = np.cross((0., 0., 1.), along)
    width /= np.linalg.norm(width, axis=1)[:, None]
    normal = np.cross(along, width)
    roll = (.79*np.cos(2*t-.28) + .37*np.cos(3*t+.43) + .17)[:, None]
    side = np.cos(roll)*width + np.sin(roll)*normal
    top = np.cos(roll)*normal - np.sin(roll)*width
    def roundel(v):
        return np.sign(v)*np.abs(v)**.68
    wave = np.sin(t*3+.37)[:, None, None]
    u = (slide + major*roundel(np.cos(phi)))*(1+.14*wave)
    v = offset + minor*roundel(np.sin(phi))*(1-.12*wave)
    pos = center[:, None]+side[:, None]*u+top[:, None]*v
    indices = np.arange(samples*sides).reshape(samples, sides)
    next_ring = np.roll(indices, -1, axis=0)
    faces = np.stack([indices, np.roll(indices, -1, axis=1),
                      np.roll(next_ring, -1, axis=1), next_ring], axis=2)
    mesh = kit.mesh(key, pos.reshape(-1, 3), faces.reshape(-1, 4))
    # Arc length, not world position. The color and luminous thread travel
    # along the same spatial loop as the eye follows at the crossover.
    path = np.cumsum(np.linalg.norm(center - np.roll(center, 1, axis=0), axis=1))
    weight = mesh.attributes.new("phase", "FLOAT", "POINT")
    weight.data.foreach_set("value", np.repeat(path/path[-1], sides).astype(np.float32))
    return mesh


def add_loop(nframes):
    mat, n = kit.material("Cast crystal")
    co = n("TexCoord").outputs["Generated"]
    x, y, _ = n("SeparateXYZ", Vector=co).outputs[:3]
    u = n.math("ADD", n.math("MULTIPLY", x, .62), n.math("MULTIPLY", y, .38))
    dye = n.ramp(u, [(0., (.30,.83,.98)),(.31,(.48,.94,1.)),(.57,(.58,.72,1.)),
                     (.84,(.88,.62,.97)),(1.,(1.,.88,.70))])
    n.surface(kit.crystal(n, 1.477, 22, dye, .009, 316.))
    kit.add("Continuous eight", ribbon("Envelope", .486, .25), mat=mat)

    mat, n = kit.material("Indigo suspended dichroic sheet")
    phase = n("Attribute", {"attribute_name": "phase"}).outputs["Fac"]
    tint = n.ramp(phase, [
        (0.,(.05,.24,1.)),(.08,(.15,.036,.98)),(.17,(.94,.37,.79)),
        (.236,(1.,.64,.29)),(.31,(.32,.16,.99)),(.44,(.015,.56,.99)),
        (.57,(.024,.93,.99)),(.69,(.03,.38,1.)),(.79,(.23,.094,.96)),
        (.89,(.036,.85,1.)),(1.,(.05,.24,1.))])
    # A long sweep and a shorter rim glint occupy different depths. Using
    # a cosine here makes the pair wrap across the join without popping.
    vals = np.arange(-1, nframes+1)/max(1,nframes-1)
    shift = n.value(.61-1.38*vals+.06*np.sin(vals*3*np.pi), "Travelling light")
    arg = n.math("MULTIPLY", n.math("ADD", phase, shift), np.pi*2.)
    shine = n.math("POWER", n.math("MAXIMUM", n.math("COSINE", arg), 0.), 24.)
    visible = n.blend(tint, (1.,1.,1.), .24)
    strength = n.math("ADD", 1.12, n.math("MULTIPLY", shine, 6.4))
    n.surface(n("MixShader", Fac=.073, i1=n("BsdfTransparent",Color=visible),
                i2=n("Emission",Color=tint,Strength=strength)))
    kit.add("Suspended filter", ribbon("Dye", .246, .039, -.055), mat=mat)
    kit.add("Filter line", ribbon("Trace", .029, .024, .267), mat=mat)

    mat, n = kit.material("Platinum filament")
    n.surface(n("BsdfPrincipled", Base_Color=(.89,.92,.98), Metallic=.82, Roughness=.19))
    for i, shift in enumerate([.33, -.374]):
        kit.add("Filament",ribbon(f"Filament {i}",.012,.012,shift,.03,sides=16),mat=mat)


def stage(nframes):
    # A circular proscenium of closely spaced porcelain blades is reflected
    # in the rear face. The empty left side carries the show's titles.
    mat, n = kit.material("Pearl")
    pos = n("NewGeometry").outputs["Position"]
    length = n("VectorMath",{"operation":"LENGTH"},i0=pos).outputs["Value"]
    col = n.ramp(n.remap(length,1.,12.),[(0.,(.86,.94,1.)),(.6,(.93,.962,1.)),
                                         (1.,(.65,.76,1.))])
    n.surface(n("BsdfPrincipled", Base_Color=col, Roughness=.29, Specular_IOR_Level=.44,
                Emission_Color=col, Emission_Strength=.13))
    kit.add("White stage",kit.mesh("Stage",[(-65,-65,0),(65,-65,0),(65,65,0),(-65,65,0)],
                                  [(0,1,2,3)]),mat=mat)
    wall = kit.slab("Flute", .205, 9., .77, .089, .07, 4, 9)
    for i, a in enumerate(np.linspace(-.30,2.64,120)):
        r = 8.33+.33*np.cos(a*6)
        loc = (np.cos(a)*r,np.sin(a)*r,2.60+.94*np.cos(a*3))
        kit.add("Wing",wall,mat=mat,loc=loc,rot=(np.pi/2,0,a-np.pi/2+.27))
    kit.area("Skylight", (12,3),520,(-5,4,8),color=(1.,.97,.97))
    kit.area("Line", (9,.4),244,(4,4,7), color=(.51,.85,1.))
    kit.area("Gold edge",(6,1),150,(-5,-3,5),color=(1.,.67,.48))
    kit.sun((-1.,.74,2.19),1.73,4.1,(.93,.965,1.))
    add_loop(nframes)


def track(t, move):
    # Cross from the leading edge through the inner face of the lower
    # bend, then ease up over it. Two optical beats land on the downbeat
    # of the hero shot and the cut back to the edit bay respectively.
    x, y, z, span, elev, yaw, roll, aperture = move(t, [
        (0., .26, .36, 2.29, 2.64, 26., -39., -27., 1.32),
        (.19, .86, 1.47, 1.99, 4.65, 37., -22., -18., 1.05),
        (.36, .36, .55, 1.74, 6.46, 49., -10., -6., 1.12),
        (.56, -.91, -.07, 1.31, 10.96, 67., -3., 2.2, 1.78),
        (.77, -2.20, .02, 1.35, 13.55, 80., 6., 4., 2.5),
        (1., -2.46, .08, 1.32, 14.13, 83., 14., 1.6, 2.7),
    ])
    return x,y,z,span,elev,yaw,roll,aperture,(max(0.,x),y,z)
