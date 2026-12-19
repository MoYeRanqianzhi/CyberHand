uniform sampler2D scene;
void main(){
    vec3 c=textureLod(scene,uv,1.).rgb;
    float l=dot(c,vec3(.25,.65,.1));
    outColor=vec4(min(vec3(3.),c)*fade(.64,1.3,l),1.);
}
