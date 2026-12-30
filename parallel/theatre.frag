#version 430
// A small live set around the actual opening film. Rays reach either
// the LED wall or a brushed floor before reflecting into that same set.
// All spacing here is in metres. The floor runner lights have a fixed
// spacing in world space so their perspective follows the camera move.
uniform sampler2D programme, lettering, signups;
uniform float showGraph;
uniform float titles;
vec3 project(vec2 q,float blur) {
    vec3 film=texture(programme,q,blur).rgb;
    vec4 label=texture(lettering,q,blur);
    film=film*(1.-label.a*titles)+label.rgb*titles;
    vec3 slide=texture(signups,q,blur).rgb;
    // A moving shutter catches the last frame of the opener before
    // uncovering the exact plot that just moved into the deck.
    float shutter=showGraph*1.3-.15-q.x-.085*(q.y-.5);
    float open=smoothstep(-.1,.1,shutter);
    return mix(film,slide,open)+vec3(.18,.29,.33)*exp(-shutter*shutter*1300.);
}
uniform vec2 clock; // local seconds, enabled light level
in vec2 uv;
out vec4 result;

float bell(float x){return exp(-x*x);}
float sat(float x){return clamp(x,0.,1.);}
float band(float x,float z){return 1.-smoothstep(0.,z,abs(x));}
const vec3 rim=vec3(.19,.58,1.18);
const vec3 purple=vec3(.52,.29,1.09);
const vec3 ice=vec3(.96,1.18,1.37);
vec3 set(vec3 ray,vec3 eye,float blur){
    float t=clock.x;
    float power=clock.y;
    float dist=-eye.z/ray.z;
    vec2 hit=eye.xy+dist*ray.xy;
    vec2 d=vec2(abs(hit.x)-5.6,abs(hit.y-3.93)-3.15);
    float outline=max(d.x,d.y);
    // Brushed aluminium baffles beside the backlit print.
    float a=abs(hit.x);
    float u=abs(fract((a+.09)*3.)-.5);
    float rib=pow(u*2.,4.);
    vec3 c=mix(vec3(.05,.109,.21),vec3(.18,.46,.95),sat(hit.y*.132));
    c+=.18*vec3(.51,.87,1.)*rib+.02*sin(14.*a);
    c*=.47+.53*power;
    c+=ice*bell((hit.y-.23)*21.)*1.71;
    c+=.66*rim*bell((hit.y-.23)*2.);
    c+=.62*purple*bell((hit.y-.26)*.39)*(.54+.24*sin(a*1.97+t*2.));
    if(hit.y>7.59){
        c=mix(vec3(.04,.10,.27),vec3(.24,.48,.97),.38+.27*sin(t*.76+a*.6));
        c+=ice*band(hit.y-7.68,.035)*2.1;
    }
    for(int i=0;i<8;i++){
        float s=5.89+.69*float(i);
        float p=.35+.65*sat(power*3.-.32*float(i));
        float r=bell((a-s)*47.)+.13*bell((a-s)*9.);
        c+=(.47*ice+.61*rim)*r*p;
    }
    // The glass side wall has a coloured rim. The light box is recessed
    // below the ceiling. Overhead housings and spill are visible in the
    // polished floor at the matching mirror angles.
    c+=ice*bell((outline-.048)*48.)*1.94*power;
    c+=rim*bell((outline-.076)*10.);
    if(outline<0.){
        vec2 q=vec2(.5+hit.x/11.2,.5-(hit.y-3.93)/6.30);
        vec3 frame=pow(project(q,blur),vec3(2.18));
        float v=power*.95+.05;
        c=frame*v;
        c+=ice*.013*bell((q.x-.19*t)*16.);
    }
    float r=fract(a/1.31)-.5;
    float bulb=length(vec2(r*1.31,hit.y-7.37));
    if(bulb<.116)c=vec3(.017,.034,.083);
    c+=ice*(2.9*bell(bulb*16.)+.45*bell(bulb*3.8))*power;
    // Cone light in the shallow haze, fading toward the outside wall.
    float k=7.27-hit.y;
    if(k>0.){
        float s=a-.3*cos(.93*t)+k*(.29+.08*sin(1.8*t));
        float radius=.07+min(k*.074,.29);
        float ray0=abs(fract(s/1.31)-.5)*1.31;
        c+=ice*bell(ray0/radius)*.25*exp(-.64*k)*power;
    }
    return c;
}
void main(){
    float t=clock.x;
    vec2 v=(uv-.5)*vec2(1.77777778,-1.);
    vec3 eye=vec3(-.22+.21*t,1.45+1.17*exp(-t*2.3),14.92-2.12*t);
    vec3 aim=vec3(0.,3.46,0.);
    vec3 axis=normalize(aim-eye);
    vec3 right=normalize(cross(axis,vec3(0,1,0)));
    vec3 up=cross(right,axis);
    vec3 ray=normalize(axis*1.43+right*v.x+up*v.y);
    float floorY=eye.y-ray.y*eye.z/ray.z;
    vec3 col;
    if(floorY>0.){
        col=set(ray,eye,0.);
    }else{
        vec3 floorPoint=eye-ray*(eye.y/ray.y);
        float z=floorPoint.z;
        vec3 bounce=reflect(ray,vec3(0.,1.,0.));
        vec3 ref=set(bounce,floorPoint,1.94+.45*z);
        float fresnel=.19+.55*pow(1.+ray.y,4.);
        col=mix(vec3(.18,.245,.428)+purple*.08,ref,fresnel);
        float x=abs(floorPoint.x);
        float runner=bell((x-5.92)*34.)+.24*bell((x-5.92)*5.);
        col+=runner*rim*clock.y*2.1;
        float seams=band(fract(z*.54)-.5,.004)+band(fract(x*.41)-.5,.0023);
        col*=1.-.11*seams;
    }
    col+=ice*.16*bell((uv.y-.31)*10.)*bell((uv.x-.78)*4.)*sin(2.2*t);
    result=vec4(col,1.);
}
