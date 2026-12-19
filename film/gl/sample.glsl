// Accumulate sub-frame samples in floating point before applying the lens.
uniform sampler2D src;
uniform float weight;
void main(){
    outColor=weight*texelFetch(src,ivec2(gl_FragCoord.xy),0);
}
