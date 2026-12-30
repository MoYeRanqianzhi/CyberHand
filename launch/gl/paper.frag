#version 430
// Light from the travelling reflector. This is only the environment under
// the application planes, never the appearance of a product control.
uniform sampler2D desk;
uniform vec4 rig;       // time, paper/desk, crop scale, ray softening
uniform vec4 light;     // office palette, shimmer gain
in vec2 uv;
out vec4 outColor;
float bell(float x){return exp(-x*x);}
void main(){
    vec2 p=(uv-.5)*vec2(1.77777778,1.);
    float t=rig.x;
    vec3 mid=mix(vec3(.928,.966,1.),light.rgb,.55);
    vec2 axis=vec2(.52,.89);
    float v=dot(p,axis)+.043*sin(.54*t)+.15*sin(2.6*p.x+.44*t);
    vec3 body=mix(mid,light.rgb,smoothstep(.05,1.1,length(p*vec2(.81,.97))));
    body+=vec3(.099,.065,.028)*bell((v+.31)*3.8);
    body+=vec3(.043,.084,.098)*bell((v-.31)*4.);
    if(light.a>.001){
        for(int i=0;i<4;i++){
            float j=float(i);
            float h=v+.069*j+.3-.09*sin(.8*p.x+.52*t+j*.42)+.21*p.x*p.x;
            float r=bell(h*18.);
            float z=bell(h*180.)+.53*bell((h-.018)*154.);
            body+=light.a*(vec3(.07,.09,.114)*r-.125*vec3(.93,.71,.53)*bell((h-.04)*14.)
                 +vec3(.27,.16,.31)*z);
        }
    }
    if(rig.y>0.){
        vec2 uv2=.5+(uv-.5)/rig.z;
        vec3 film=textureLod(desk,uv2,rig.w).rgb;
        body=mix(body,pow(film,vec3(2.18)),rig.y);
    }
    outColor=vec4(body,1.);
}
