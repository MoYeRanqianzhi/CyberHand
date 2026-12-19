// Gold index lines across concentric tracks recall the dial of a compass.
// A circular aperture at its centre leads back to the rising vermilion sun.
uniform sampler2D leaves, scroll;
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
    c=mix(vec3(.99,.821,.57),c,fade(0.,.26,t));
    // The circular opening in the film wheel becomes a moon gate. As
    // the camera flies through it, settle on the exact sun coordinates
    // and field of view of the first live frame on the river.
    float portal=fade(1.34,2.42,t);
    float flightIn=fade(2.23,4.8,t);
    float breakOut=pow(fade(3.61,4.8,t),2.2);
    float aperture=.311*portal+.819*breakOut;
    float edge=d-aperture;
    vec2 center=mix(vec2(1100.,437.),vec2(1220.,310.),flightIn);
    float span=mix(1330.,540.,.17*portal+.83*flightIn);
    vec2 page=center+p*span;
    vec3 sun=texture(scroll,page/vec2(1920,1080)).rgb;
    float clouds=fb(page*vec2(.005,.031)+vec2(t*.24,.01*t));
    float fog=bell((page.y-520.+144.*(clouds-.46))/88.);
    sun=mix(sun,paper,.41*fog*clouds*(1.-flightIn));
    float highlight=bell((sin(angle-.83*t))/.29);
    float rim=bell((edge-.0045)/.0015)+.32*bell((edge-.012)/.0011);
    float width=.0024+.019*(1.-portal)+.036*breakOut;
    c+=gold*(rim*(.51+.62*highlight)+bell(edge/(.018+.064*breakOut))*
        (.19+.36*highlight+.53*breakOut))*portal;
    float opening=fade(width,-width,edge)*fade(.0,.34,portal);
    c=mix(c,sun*(1.-.23*bell((edge+.003)/.012)),opening);
    blur*=1.-opening;
    outColor=vec4(c,blur);
}
