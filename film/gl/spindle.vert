#version 430
// Fifteen concentric tracks of hinged film leaves. Each adjacent pair
// carries a matched exposure. Cuboids are built in local coordinates and
// projected in 3D so their edges occlude one another as the table turns.
uniform vec2 jitter;
uniform float time;
out vec3 local;
out vec3 normal;
out vec4 state;
out vec3 view;
flat out int photo;
const float pi=3.141592654;
mat3 rx(float a){float c=cos(a),s=sin(a);return mat3(1,0,0,0,c,s,0,-s,c);}
mat3 ry(float a){float c=cos(a),s=sin(a);return mat3(c,0,-s,0,1,0,s,0,c);}
mat3 rz(float a){float c=cos(a),s=sin(a);return mat3(c,s,0,-s,c,0,0,0,1);}
const int index[36]=int[](
    4,5,7, 4,7,6, 0,3,1, 0,2,3,
    0,1,5, 0,5,4, 2,7,3, 2,6,7,
    0,4,6, 0,6,2, 1,7,5, 1,3,7);
const vec3 axes[6]=vec3[](
    vec3(0,0,1),vec3(0,0,-1),vec3(0,-1,0),vec3(0,1,0),vec3(-1,0,0),vec3(1,0,0));

void main(){
    int i=gl_InstanceID%228;
    int track=gl_InstanceID/228;
    int count=60+track*12;
    if(i>=count){gl_Position=vec4(0,0,3,1);return;}
    int vid=index[gl_VertexID];
    local=vec3(vid&1,(vid>>1)&1,(vid>>2)&1)*2.-1.;
    float t=time-41.6;
    float lane=float(track);
    float radius=1.103+lane*.212;
    float widen=smoothstep(.38,2.04,t);
    float turn=smoothstep(.01,2.51,t);
    float sweep=smoothstep(3.53,4.78,t);
    float angle=2.*pi*float(i)/float(count);
    float wheel=angle-.45*t/(1.+lane*.17)+.023*lane+.8*turn+1.16*sweep;
    float wave=sin(4.*angle-1.61*t-lane*.66);
    float blade=.18+.385*wave+.28*sin(1.8*t+lane);
    blade+=.45*widen+.71*sweep;
    float fold=.31*sin(.64*lane+1.21*t)+.154*sweep;
    mat3 axis=rz(wheel)*ry(fold)*rx(blade);
    vec3 center=vec3(radius*cos(wheel),radius*sin(wheel),.046*wave+.075*sin(lane*.57-3.16*t));
    vec3 vertex=center+axis*(local*vec3(.101,.054,.0054));
    photo=((i/2)+track*3+16)%24;
    float z=mix(.274+.145*t,2.47,widen)+.19*turn;
    z*=1.-.73*sweep;
    vec3 aim=vec3((1.26+.296*t)*(1.-widen),-.08*(1.-widen),0.);
    float roll=.21+.68*turn+.21*t+.5*sweep;
    mat3 rig=rz(roll)*ry(-.16*(1.-turn))*rx(.98-.903*widen-.071*turn);
    vec3 pos=rig*(vertex-aim);
    float f=1.78;
    float d=z*f-pos.z;
    vec2 ndc=2.*f*pos.xy/(vec2(16./9.,1.)*z);
    float w=d/z;
    gl_Position=vec4(ndc-jitter*2.*w,w-.035,w);
    normal=rig*axis*axes[gl_VertexID/6];
    view=vec3(pos.xy,-d);
    float blur=abs(pos.z/z)*mix(19.5,4.,widen);
    float pulse=cos(4.*angle+lane*.37-4.85*t);
    state=vec4(lane,blur,pulse,widen);
}
