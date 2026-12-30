#version 430
uniform sampler2D negative;
uniform vec4 grade; // exposure, saturation, grain, shutter weight
uniform int mode;
in vec2 uv;
out vec4 color;
float noise(vec2 p){
    return fract(52.982*fract(dot(p,vec2(.06711056,.00583715))))-.5;
}
void main(){
    vec3 ink=textureLod(negative,uv,0.).rgb;
    if(mode==0){color=vec4(ink*grade.w,grade.w);return;}
    ink*=grade.x;
    float luma=dot(ink,vec3(.213,.715,.072));
    vec3 c=pow(clamp(mix(vec3(luma),ink,grade.y),0.,1.),vec3(1./2.18));
    color=vec4(c+noise(gl_FragCoord.xy)*grade.z/255.,1.);
}
