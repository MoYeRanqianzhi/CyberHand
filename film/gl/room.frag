#version 430 core
// Indirect lighting for the open desktop. The light palettes alternate
// between folded warm paper, blue studio glass and the charcoal edit bay.
uniform float t, day;
in vec2 uv;
out vec4 frag;
float bell(float a){return exp(-a*a);}
void main(){
    vec2 p=(uv-vec2(.5))*vec2(1.77778,1.);
    float drift=sin(.48*t+.9*p.x);
    float h=p.y-.18*drift;
    vec3 slate=vec3(.0019,.0031,.0075);
    slate+=vec3(.009,.032,.067)*bell(length((p-vec2(.54,.05))*vec2(1.3,1.35)));
    slate+=vec3(.019,.008,.026)*bell(length(p+vec2(.75,.48))*1.6);
    vec3 paper=mix(vec3(.48,.63,.74),vec3(.93,.934,.92),.5+.5*sin(2.3*p.x-.64*h+.35*t));
    float u=h-1.39*p.x*p.x+.67*p.x;
    float v=h+.42*p.x-.6*p.y*p.y;
    for(int i=0;i<4;i++){
        float n=float(i);
        float f=u+.21*n-.07*sin(.39*t+.73*n);
        float g=v+.22*n-.41;
        float sh=smoothstep(-.007,.01,f)*bell(f*6.);
        float edge=bell(f*240.)+.52*bell(g*198.);
        paper+=vec3(.15,.13,.09)*edge-.097*vec3(.83,.81,.62)*sh;
        paper+=vec3(.09,.062,.047)*bell(g*8.);
        slate+=vec3(.0009,.0018,.0034)*(sh+.39*edge);
    }
    vec3 room=mix(slate,paper,day);
    frag=vec4(room*(1.-.16*dot(p,p)),1.);
}
