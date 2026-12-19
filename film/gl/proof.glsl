// Gold index lines across concentric tracks recall the dial of a compass.
// A circular aperture at its centre leads back to the rising vermilion sun.
uniform sampler2D leaves, numeral, unitGlyph, line, scroll;
float letters(sampler2D face,vec2 p,float width,float a){
    vec2 sz=textureSize(face,0);
    vec2 at=p/width*vec2(1,sz.x/sz.y)+.5;
    if(max(abs(at.x-.5),abs(at.y-.5))>=.5)return 0.;
    float lod=log2(sz.x/(res.y*width))-.48+5.*(1.-a);
    return textureLod(face,at,lod).r*a;
}
void main(){
    vec2 p=(uv-.5)*ar;
    float t=time-41.6;
    vec4 card=texelFetch(leaves,ivec2(gl_FragCoord.xy),0);
    float d=length(p);
    float angle=atan(p.y,p.x);
    float wide=fade(1.26,2.14,t);
    float flight=fade(3.52,4.78,t);
    vec3 c=vec3(.011,.049,.068);
    c+=vec3(.014,.12,.126)*bell((d-.325)/.19);
    c+=vec3(.085,.32,.389)*bell((p.x-.09+.21*sin(t))/.24)*bell((p.y+.2)/.38)*.34;
    float blur=max(0.,card.a-1.);
    if(card.a>.5)c=card.rgb;
    float ring=.345+.24*flight;
    float k=d-ring;
    float shade=.54+.46*cos(4.*angle+t*1.83);
    float spoke=fract(92.*angle/6.283-t*.36);
    float linework=.68*bell(k/.001)+.22*bell((k+.009)/.001);
    linework+=bell((k+.016)/.0041)*bell((spoke-.5)/.094)*.47;
    linework+=bell((k-.03)/.012)*.15;
    c+=gold*linework*wide*(.29+.77*shade);
    c+=vec3(.03,.26,.24)*bell(k/.066)*wide*.36;
    c+=dust(p,t,.41*wide);
    float show=pulse(1.23,1.89,3.67,4.11,t);
    float caption=pulse(1.48,2.06,3.64,4.02,t);
    float size=.462+.055*(1.-show)+.009*t;
    float n=letters(numeral,p+vec2(.044,.033-.027*(1.-show)),size,show);
    n+=letters(unitGlyph,p-vec2(size*.5+.006,.001),.066,show);
    float l=letters(line,p-vec2(.0,.112+.018*(1.-caption)),.477,caption);
    float mirror=bell((p.x-p.y*.36+.65-.31*t)/.13);
    vec3 leaf=mix(vec3(.938,.69,.403),vec3(1.,.989,.887),fade(.1,-.09,p.y));
    leaf+=gold*.34*mirror;
    c=mix(c,leaf,n);
    c=mix(c,paper,l);
    blur*=1.-fade(.0,.024,n+l);
    c=mix(vec3(.99,.821,.57),c,fade(0.,.26,t));
    float portal=fade(3.75,4.39,t);
    float breakOut=pow(fade(4.24,4.8,t),2.);
    float aperture=.168*portal+1.04*breakOut;
    float edge=d-aperture;
    vec3 sun=texture(scroll,(vec2(1220.,310.)+p*540.)/vec2(1920,1080)).rgb;
    c+=gold*bell(edge/(.021+.082*breakOut))*(.49+.54*breakOut)*portal;
    c=mix(c,sun,fade(.057,-.035,edge)*portal);
    outColor=vec4(c,blur);
}
