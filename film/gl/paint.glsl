// The ink, cursor hot spot and paper live on the same camera plane. A
// moving macro lens can roll across the sheet without breaking contact.
uniform sampler2D ground;
uniform sampler2D longScroll;
uniform sampler2D boat;
uniform sampler2D nib;
uniform sampler2D contact;
uniform sampler2D caption;
uniform vec3 tip;

vec3 camera(vec2 p,out float span){
    float t=time;
    vec2 center;
    float yaw, pitch, roll;
    if(t<16.8){
        float a=fade(13.2,15.25,t);
        float b=fade(15.04,16.97,t);
        float k=fade(13.34,14.87,t);
        center=mix(vec2(167,247),vec2(394,199),k)+vec2(114,184)*b;
        center=mix(center,tip.xy+vec2(25,13),.56*(1.-a)+.19*(1.-b));
        span=150.+208.*a+122.*b;
        yaw=-.75+.84*a+.09*b;
        pitch=.81-.55*a-.12*b;
        roll=-.19+.34*a-.21*b;
    }else if(t<19.2){
        float a=fade(16.6,19.5,t);
        center=vec2(1168.+52.*a,283.+52.*a);
        span=238.+162.*a;
        yaw=.75-.99*a;
        pitch=.24+.36*a;
        roll=.19-.34*a;
    }else{
        float a=fade(19.14,20.35,t);
        float b=fade(20.45,22.81,t);
        float c=fade(22.35,24.73,t);
        center=mix(vec2(1213,566),vec2(1198,684),a);
        center.y+=111.*bell((t-19.96)/.224);
        center.y-=28.*bell((t-20.21)/.122);
        center=mix(center,vec2(1102,711),b);
        center=mix(center,vec2(960,540),c);
        span=178.+157.*a+155.*b+590.*c;
        yaw=(-.53+.32*a+.53*b)*(1.-c);
        pitch=(.47-.32*a-.12*b)*(1.-c);
        roll=(-.26+.48*a-.28*b)*(1.-c);
    }
    vec3 ray=plane(p,vec2(0),1.96,rz(roll)*ry(yaw)*rx(pitch));
    return vec3(center+ray.xy*span,ray.z);
}

void main(){
    vec2 p=(uv-.5)*ar;
    float t=time;
    float span;
    vec3 hit=camera(p,span);
    vec2 q=hit.xy;
    vec2 st=q/vec2(1920,1080);
    // Long fibres, absorbent grain and metallic flakes are stationary on
    // the page. The pigment front diffuses faster along the long fibres.
    float tooth=n2(q*vec2(1.42,3.71))-.5;
    float fibre=fb(q*vec2(.143,1.52))-.5;
    float storm=fb(q*.054)-.5;
    float capillary=storm+.41*fibre+.071*tooth;
    vec4 mark=textureLod(contact,st,0.);
    vec3 land=texture(ground,st).rgb;
    vec3 finish=texture(longScroll,st).rgb;
    vec4 sail=texture(boat,st);
    float visible=fade(0.,72.,min(min(q.x,1920.-q.x),min(q.y,1080.-q.y))+storm*31.);
    float flatten=fade(23.34,24.68,t);
    visible=mix(visible,1.,flatten);
    float dry=.025*tooth+.056*fibre+.044*storm;
    vec3 blank=vec3(.967,.941,.871)+dry+vec3(.036,.036,.028)*bell((p.x+.28)/.72);
    float mixTime=t+.39*capillary;
    float contactTime=mark.x;
    float soaked=fade(-.13,.36,mixTime-mark.z);
    float wet=fade(-.026,.028,t-contactTime);
    float edge=mark.y+.73*capillary;
    float coverage=wet*fade(1.09,.74,edge);
    float bleeding=wet*fade(1.39,.8,edge-.43*sat(t-contactTime));
    // Blue and green mineral ink for the first mountain, cinnabar for
    // the sun and the sail, lampblack for the mast and the hull.
    vec3 tone=mix(vec3(.024,.211,.266),vec3(.084,.504,.461),sat(.37+capillary*2.));
    if(contactTime>=16.85 && contactTime<19.17)
        tone=mix(vec3(.711,.106,.031),vec3(1.,.475,.138),sat(.32+capillary*1.7));
    if(contactTime>19.18 && contactTime<22.83){
        tone=contactTime>20.11&&contactTime<22.03?vec3(.832,.18,.046):ink;
    }
    tone+=dry*1.6+.17*storm;
    tone*=1.-.35*bell((edge-.83)/.09);
    // Each touch survives on the surface briefly before its wash resolves
    // into the fine ribs, rigging or mineral strata underneath it.
    float fill=fade(-.11,.21,mixTime-mark.w);
    float age=t-contactTime;
    float trace=(coverage*.81+bleeding*.19)*fade(.86,.2,age);
    if(contactTime>15. && contactTime<16.79){
        trace*=.64;
        tone+=gold*.49*bell((edge-.83)/.11);
    }
    if(contactTime>19.21 && contactTime<20.1)trace=max(trace,coverage*(1.-fill));
    vec3 c=mix(blank,land,soaked*visible);
    c=mix(c,tone,trace*visible);
    float inkFoam=bell((mixTime-mark.z-.075)/.22)*soaked;
    c*=1.-.19*inkFoam;
    c=mix(c,sail.rgb,visible*sail.a*fill);
    float spreading=22.62+length((q-vec2(1160,891))*vec2(.00091,.00103));
    float details=fade(-.16,.37,mixTime-spreading);
    c=mix(c,finish,details*visible);
    c=mix(c,finish,flatten);
    // The gold leaf catches a moving key light at a grazing angle.
    float fleck=fade(.877,1.07,n2(q*vec2(.79,1.42))+.39*fibre);
    float glint=bell((q.x+.29*q.y-202.*(t-12.66))/144.);
    float speck=(inkFoam+coverage*wet*fade(.57,0.,age))*(.51+.61*glint);
    c+=gold*fleck*speck*(.55+1.42*bell((edge-.9)*3.));
    float bright=fade(.04,.32,c.r-c.b)*fade(.23,.41,c.g);
    c+=gold*bright*glint*.19;
    c+=dry*.21;
    float penLife=pulse(13.20,13.42,24.22,24.66,t);
    penLife*=1.-pulse(16.68,16.76,16.82,16.92,t);
    penLife*=1.-pulse(19.08,19.17,19.21,19.30,t);
    float penSize=.895+.34*fade(13.2,16.2,t)+.6*fade(21.8,24.59,t);
    penSize*=1.+.22*(1.-fade(.1,1.,tip.z));
    vec2 xy=(q-tip.xy)/penSize;
    vec2 cursor=(xy+vec2(8,7))/vec2(34.,39.);
    vec4 brush=texture(nib,cursor,-.45);
    vec4 shadow=textureLod(nib,cursor-vec2(.059,.122),4.);
    float inside=fade(.56,.49,max(abs(cursor.x-.5),abs(cursor.y-.5)));
    c*=1.-.21*shadow.a*penLife*inside;
    c=premult(c,brush*penLife*inside);
    float touch=bell(length(xy)/2.)*penLife;
    c+=touch*vec3(.34,.68,1.34);
    float blur=abs(hit.z-1.)*mix(25.,10.,fade(13.2,16.57,t));
    blur*=1.-.98*bell(length(xy)/38.)*penLife;
    float words=pulse(14.69,15.14,16.34,16.79,t);
    vec2 size=textureSize(caption,0);
    vec2 at=(p-vec2(.388,-.229+.012*(1.-words)))/.365*vec2(1.,size.x/size.y)+.5;
    if(words>0. && max(abs(at.x-.5),abs(at.y-.5))<.5){
        float a=textureLod(caption,at,log2(size.x/(res.y*.365))-.54+3.3*(1.-words)).r*words;
        c=mix(c,ink,a);
        blur*=1.-fade(.01,.1,a);
    }
    c=mix(paper,c,fade(13.19,13.41,t));
    outColor=vec4(c,blur);
}
