#version 430
// Pigment transport is local to the stroke. Substrate grain is stationary
// in paper space. Dry brush hairs travel in the direction of the pull.
// A third coordinate stores the exact instant the brush reached the fiber.
uniform float tick;
uniform sampler2D noiseMap;
in vec2 surface;
in vec4 nib;
in vec2 type;
in vec4 paint;
flat in float salt;
in vec2 motion;
out vec4 color;
float grain(vec2 p) { return texture(noiseMap,p/1024.).r-.5; }
float gauss(float x){return exp(-x*x);}
void main(){
    float age=tick-nib.w;
    if(tick<motion.y)discard;
    float radius=nib.z;
    float turn=type.x;
    int brush=int(type.y+.5);
    float side=nib.x;
    float front=max(0.,-age)*motion.x/max(radius,.08);
    float r=length(vec2(side,front));
    if(r>1.70)discard;
    float aa=clamp(.60*fwidth(side),.005,.65);
    vec2 p=surface, drift=p+vec2(salt*1.35,19.*salt);
    float tooth=grain(p*1.44)+.6*grain(p*3.07);
    float cloud=grain(drift*.029)*.53+.37*grain(drift*.127)+.20*grain(drift*.33)+.09*tooth;
    float body=1., wet=1.-smoothstep(0.,26.,age);
    vec3 dye=paint.rgb;
    if(brush<3){
        // A tilted, slightly irregular bundle of split hairs. Disturb
        // the width on several scales, retaining nearly dry specks.
        vec2 bristle=vec2(.016*nib.y+salt,side*(54.+19.*sin(salt))+salt);
        float strand=grain(bristle)+.43*grain(bristle*vec2(3.,2.1));
        float fine=grain(bristle*vec2(.32,4.72)+cloud*.9);
        float fringe=cloud+.21*grain(drift*.59)+.108*tooth;
        float k=brush==1?.042:brush==0?.14:.19;
        float dry=brush==2?.52:.15;
        float spread=brush==0?.235:brush==1?.047:.112;
        float d=r+fringe*k+strand*dry*.53+fine*dry*.21;
        float edge=1.-smoothstep(1.-aa-spread,1.+aa+spread*.32,d);
        float pigment=clamp(.95+strand*dry+cloud*.54+.073*tooth+fine*dry*.5,0.,1.);
        float spill=brush==0?.41*gauss((d-1.)/.235):.0;
        body=(edge+(1.-edge)*spill)*pigment;
        float dark=.24*gauss((d-.914)/.115)+.135*wet;
        dye*=1.+.34*cloud+.085*tooth+.062*fine+.115*strand-dark;
        dye+=vec3(.11,.095,.071)*(.6+.5*strand)*gauss((side+.45)/.4);
    }else if(brush==6){
        body=gauss(1.45*r+cloud*.31)*(.78+.3*cloud+.12*tooth);
    }else{
        float edge=brush==5?.13:.018;
        float d=r+cloud*(brush==5?.15:.08)+tooth*.038;
        body=1.-smoothstep(1.-aa-edge,1.+aa+edge,d);
        if(brush==4){
            // Broken leaf reflects a passing softbox as the painting
            // flattens. Glints illuminate only deposited gilt.
            float path=p.x*.00103-p.y*.0007+cloud*.012;
            float wave=.5+.5*sin(path*11.6+.013*tick);
            float hot=gauss((path+1.02-.00312*tick)*12.);
            dye=mix(vec3(.65,.325,.072),dye,.51+.58*wave);
            dye+=vec3(.42,.42,.41)*(.18*wave*wave+.86*hot+.58*tooth);
            body*=clamp(1.+tooth*.40+cloud*.49,0.,1.);
        }else{
            dye*=1.+.087*cloud+.074*tooth;
        }
    }
    float coverage=clamp(body*paint.a*smoothstep(0.,.41,tick-motion.y),0.,1.);
    color=vec4(clamp(dye,vec3(0),vec3(1.12))*coverage,coverage);
}
