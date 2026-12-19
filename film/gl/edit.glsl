// Under the rostrum camera every clip and pointer uses the local coordinate
// system of the desk. One fragment represents one ray through the display.
uniform sampler2D suite, cards, cursors, footage, headline;
uniform vec3 cam, angles;
uniform vec4 players[10], clips[6], grade, knobs;
uniform int tc;

const vec3 ice=vec3(.36,.96,.87);
const vec2 board=vec2(1920,1080);
const vec2 glass=vec2(912,513);
const vec2 cardSize=vec2(1024,624);
const vec4 tiles[8]=vec4[](
    vec4(8,8,235,73),vec4(8,96,994,50),vec4(8,160,243,73),
    vec4(8,248,238,27),vec4(8,288,275,45),vec4(8,352,131,73),
    vec4(8,448,346,51),vec4(8,512,276,50));
const vec2 runs[6]=vec2[](vec2(26.03,27.61),vec2(26.46,28.39),
    vec2(26.25,27.83),vec2(28.06,29.56),vec2(29.94,31.54),vec2(30.35,32.13));

// The signed edge width of a screen-space line projected onto the table.
float aa;
float lod;
float inside(float d){ return fade(aa*.65,-aa*.65,d); }
float frame(vec2 q,vec2 size,float r){return inside(sdBox(q,size*.5,r));}
float disc(vec2 q,float r){return inside(length(q)-r);}
vec3 ring(vec3 c,vec2 xy,vec2 pos,float r){
    c=mix(c,vec3(.053,.079,.102),disc(xy-pos,r+1.68));
    return mix(c,vec3(.936,.958,.97),disc(xy-pos,r));
}

vec3 counter(vec3 c,vec2 q){
    vec2 u=q-vec2(485.,620.);
    if(u.x<0. || abs(u.y)>11. || u.x>=114.)return c;
    int cell=int(u.x/10.25);
    int dig=10;
    if(cell<5)dig=0;
    if(cell==2 || cell==5 || cell==8)dig=10;
    if(cell==6)dig=(tc/600)%6;
    if(cell==7)dig=(tc/60)%10;
    if(cell==9)dig=(tc/10)%6;
    if(cell==10)dig=tc%10;
    vec2 at=vec2(16.+22.*float(dig)+mod(u.x,10.25)-5.125,592.+u.y);
    return mix(c,ice,textureLod(cards,at/cardSize,lod).r);
}

vec3 controls(vec3 c,vec2 q){
    // A single monotonic tone curve through all three handles. The
    // monitor grade changes gently in response to the two controls.
    if(q.x>=1480. && q.y>141. && q.x<1895. && q.y<=339.){
        vec2 a=vec2(1485,332),b=vec2(1888,150),k=grade.zw;
        float w=sat((q.x-a.x)/(b.x-a.x));
        float u=(k.x-a.x)/(b.x-a.x);
        float delta=k.y-mix(a.y,b.y,u);
        float v=mix(a.y,b.y,w)+delta*sin(pi*w)/sin(pi*u);
        c=mix(c,vec3(.917,.94,.962),inside(abs(q.y-v)-.89));
        c=ring(c,q,k,5.);
        c=ring(c,q,a,3.);
        c=ring(c,q,b,3.);
    }
    c=ring(c,q,vec2(grade.x,392),5.4);
    c=ring(c,q,vec2(grade.y,425),5.4);
    if(q.y>739.&&q.y<1050.&&q.x>1871.&&q.x<1894.){
        vec2 at=q-vec2(1871,739);
        float s=step(14.,at.x);
        float db=.49+.18*sin(time*4.+s)+.23*abs(sin(time*10.7+s*1.14))+.053*sin(time*39.2+s);
        float a=1.-at.y/311.;
        vec3 bar=mix(ice,vec3(.73,.98,.2),fade(.35,.85,a));
        bar=mix(bar,vec3(1.,.41,.1),fade(.81,.95,a));
        c=mix(c,bar,fade(db+.012,db,a)*step(mod(at.x,14.),9.)*fade(.2,1.6,mod(at.y,4.)));
    }
    return counter(c,q);
}

// Every pickup has a corresponding grip on one of the ten native
// pointers. The progressive trim on tracks V2 and A2 crops the source
// texture from the right, keeping the time origin fixed to the frame.
vec3 card(vec3 c,vec2 q,int i){
    vec4 src=tiles[i];
    vec4 info;
    float lift=0.,alpha=1.,snap=0.;
    if(i<6){
        info=clips[i];
        vec2 run=runs[i];
        lift=pulse(run.x-.05,run.x+.19,run.y-.18,run.y+.03,time);
        if(i==0||i==1||i==4)alpha=fade(run.x-.03,run.x+.15,time);
        snap=bell((time-run.y)/.092);
    }else if(i==6){
        info=vec4((846.+knobs.x)*.5,791.5,knobs.x-846.,51.);
        lift=.54*(pulse(25.94,26.1,27.13,27.26,time)+pulse(28.41,28.53,29.46,29.6,time)+pulse(31.,31.16,32.,32.13,time));
    }else{
        info=vec4((1159.+knobs.z)*.5,969.,knobs.z-1159.,50.);
        lift=.43*pulse(27.58,27.77,28.85,29.11,time);
    }
    vec2 p=q-info.xy;
    vec2 size=info.zw;
    if(alpha<.001 || any(greaterThan(abs(p),size*.5+vec2(36,55))))return c;
    float r=min(4.2,size.y*.172);
    float d=sdBox(p,size*.5,r);
    vec2 at=(p/size+.5)*src.zw;
    if(i>=6)at.x=p.x+size.x*.5;
    at=clamp(at,.75*vec2(1.),src.zw-.75);
    vec3 img=textureLod(cards,(src.xy+at)/cardSize,lod+.15).rgb;
    float shadow=sdBox(p-vec2(2.,11.)*lift,size*.5,7.);
    c*=1.-.71*lift*alpha*fade(19.,-6.,shadow);
    c=mix(c,img*(1.+.17*lift),alpha*inside(d));
    float highlight=inside(abs(d)-1.44);
    c=mix(c,ice,(.89*lift+snap)*highlight*alpha);
    c+=ice*.43*bell(d/6.)*snap;
    if(i==1){
        // Audio level and the little diamond on its fade envelope.
        vec2 node=vec2(knobs.w,953.);
        float light=max(0.,time-28.15);
        float line=min(sdSegment(q,vec2(162,993),node),sdSegment(q,node,vec2(1153,953)));
        c=mix(c,vec3(.93,1.,.91),.74*inside(line-.87)*fade(0.,.12,light));
        c=mix(c,ice,frame(rot(.785)*(q-node),vec2(7),.45)*fade(0.,.13,light));
    }
    return c;
}

vec3 timeline(vec3 c,vec2 q){
    if(q.y>=901.&&q.y<940.&&q.x>=247.&&q.x<540.){
        c=mix(c,vec3(.8,.97,1.),.64*inside(abs(q.y-knobs.y)-.71));
        c=ring(c,q,vec2(514.,knobs.y),3.4);
    }
    if(q.y>=700.){
        c=card(c,q,6);
        c=card(c,q,7);
    }
    for(int i=0;i<6;i++) c=card(c,q,i);
    // An orange playhead remains visually distinct from the mint snaps.
    float head=160.+28.*float(tc)/60.;
    if(q.y>699. && q.y<1059.){
        vec2 tip=q-vec2(head,711);
        float line=inside(abs(tip.x)-.92)*fade(0.,1.,tip.y);
        float cap=inside(max(abs(tip.x)-8.,max(-10.-tip.y,tip.y+abs(tip.x)-11.)));
        c=mix(c,vec3(1.,.39,.16),max(line,cap));
    }
    return c;
}

vec3 hand(vec3 c,vec2 q,int i,inout float focus){
    vec4 actor=players[i];
    float press=actor.z;
    if(actor.w<.001)return c;
    float k=1.55+.76*fade(720.,1330.,cam.z);
    k*=.78+.22*actor.w;
    vec2 pos=(q-actor.xy)*10./k+vec2(80.);
    if(min(pos.x,pos.y)<0. || pos.x>=700. || pos.y>=377.)return c;
    vec2 atlas=vec2(1400,3800);
    vec2 u=(pos+vec2(0,380*i))/atlas;
    float level=log2(max(.01,10.*aa/k))-.47;
    vec4 pointer=mix(textureLod(cursors,u,level),textureLod(cursors,u+vec2(.5,0),level),press);
    focus=max(focus,fade(.0,.21,pointer.a)*actor.w);
    return premult(c,pointer*actor.w);
}

vec3 air(vec2 p,float t){
    vec2 v=rot(.33)*p+vec2(.046*t,-.12);
    float noise=fb(v*3.6);
    float foil=.73*v.y+.27*sin(v.x*2.61+.36*t)+.056*sin(v.x*7.3+noise);
    vec3 c=vec3(.012,.042,.069);
    c+=vec3(.032,.22,.239)*bell((foil-.35)/.35)*(.38+.53*noise);
    c+=vec3(.028,.081,.17)*bell((foil+.41)/.13);
    c+=vec3(.096,.16,.18)*bell((foil-.54)/.042);
    c+=gold*(.08+.22*noise)*(.68*bell((foil-.517)/.002)+.27*bell((foil-.492)/.003));
    c+=dust(p,t,.64);
    return c;
}

void main(){
    vec2 p=(uv-.5)*ar;
    vec3 lens=plane(p,vec2(0),2.26,rz(angles.z)*ry(angles.x)*rx(angles.y));
    vec2 q=cam.xy+lens.xy*cam.z;
    aa=clamp(cam.z/res.y*lens.z,.08,4.);
    lod=log2(aa*3.)-.47;
    float focus=0.;
    float d=sdBox(q-board*.5,board*.5,18.);
    vec3 c=texture(suite,q/board,-.47).rgb;
    vec2 monitor=(q-vec2(504,86))/glass;
    vec3 program=texture(footage,monitor,-.42).rgb;
    float gate=pulse(24.85,25.85,34.11,35.06,time);
    float blur=abs(lens.z-1.)*(10.+15.*fade(1020.,330.,cam.z));
    if(d<2.){
        if(min(monitor.x,monitor.y)>=0. && max(monitor.x,monitor.y)<1.){
            float heat=gate*(grade.x-1689.)/1520.;
            c=(program-.48)*(1.+gate*(grade.y-1697.)/1810.)+.48;
            c+=vec3(1.,.21,-.93)*heat;
            // Undo the first print's corner shading on the two match
            // frames so the second lens can take over as the door opens.
            c/=1.-(1.-gate)*.11*pow(dot((monitor-.5)*ar,(monitor-.5)*ar),1.62);
        }else{
            c=controls(c,q);
        }
        c=timeline(c,q);
        float gloss=bell((p.x+.53*p.y+1.6-1.98*fade(24.61,26.57,time))/ .31)
                   +bell((p.x-.4*p.y-1.73+3.18*fade(30.,33.9,time))/.275);
        c+=vec3(.67,.88,1.)*gloss*.059*gate;
        for(int i=0;i<10;i++)c=hand(c,q,i,focus);
        blur*=1.-.87*focus;
    }
    if(d>-.5){
        vec3 outer=air(p,time-25.)*(1.-.68*bell(max(0.,d)/114.));
        float bead=bell((d-2.)/2.1);
        outer+=vec3(.38,.59,.68)*bead*(.17+.75*sq(sin(.0045*q.x+.003*q.y-time)));
        c=mix(c,outer,fade(-.5,.9,d));
        blur=mix(blur,3.2,fade(3.,32.,d));
    }
    float title=pulse(31.01,31.49,33.37,33.79,time);
    vec2 size=textureSize(headline,0);
    float width=.626*(1.+.05*(1.-title));
    vec2 pos=(p-vec2(0.,-.402+.018*(1.-title)))/width*vec2(1.,size.x/size.y)+.5;
    if(title>0. && max(abs(pos.x-.5),abs(pos.y-.5))<.5){
        float a=textureLod(headline,pos,log2(size.x/(res.y*width))-.46+3.6*(1.-title)).r*title;
        c=mix(c,vec3(1.,.968,.89),a);
        blur*=1.-fade(.001,.12,a);
    }
    outColor=vec4(c,blur);
}
