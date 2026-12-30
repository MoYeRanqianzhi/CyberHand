#version 430 core
// The lens sees physical panels. Tilt, spacing, yaw and the depth of
// each screen are independent of both the cursor and the content inside.
uniform float t, span, scale;
uniform vec3 angles;
uniform vec2 aim;
in vec2 quad;
in vec4 place;
in vec4 cue;
out vec2 coords;
flat out vec4 data;
flat out vec4 info;

mat2 rot(float a) { return mat2(cos(a),sin(a),-sin(a),cos(a)); }
float E(float a, float b) { return smoothstep(a,b,t); }
void main(){
    float r=cue.z;
    bool hero=r<.001;
    float loose=(1.-E(7.,10.75))*smoothstep(.04,2.,r);
    vec3 central=vec3(place.xy,place.z);
    // An outward-moving idea. Some screens tilt into the light, others
    // are already waiting on the far face of the large glass pointer.
    float switchOn=smoothstep(-.75,.35,t-1.45*log(1.+r)-.39*cue.w+.92);
    float bank=sin(central.x*.39+central.y*.28-t*1.5);
    central.z+=loose*(.55*bank+.24*sin(central.x*.7+t*1.2)+.55*(1.-switchOn));
    central.z*=1.-E(8.,11.);
    central.x+=loose*.054*cos(.6*t+central.y*.7);
    central.y+=loose*.038*sin(central.x*.9+.7*t);
    vec3 p=vec3(quad.x*1.052,quad.y*.617,0.);
    p.xz=rot(loose*(-.31*(1.-switchOn)+.15*(cue.y-.5)+.106*bank))*p.xz;
    p.yz=rot(loose*(.14*cue.w-.07))*p.yz;
    p+=central;
    p.xy-=aim;
    p.xz=rot(angles.x)*p.xz;
    p.yz=rot(angles.y)*p.yz;
    p.xy=rot(angles.z)*p.xy;
    float d=span*1.17;
    float z=d+p.z;
    gl_Position=vec4(p.xy*vec2(2.,3.555555556)*1.17, z-.12, z);
    coords=quad*vec2(1.052,.617);
    data=vec4(cue.x,cue.y,cue.w,hero?1.:switchOn);
    info=vec4(place.xy/scale,place.w,clamp(d/max(.01,z),.32,1.55));
}
