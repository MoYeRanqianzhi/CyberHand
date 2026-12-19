uniform sampler2D desk;
uniform sampler2D glass;
uniform sampler2D wake;
uniform sampler2D request;
uniform sampler2D done;

void main(){
    vec2 p=(uv-.5)*ar;
    float t=time-4.8;
    float unfurl=1.-pow(1.-sat(t/2.24),3.4);
    float slide=fade(2.44,3.85,t);
    float sweep=fade(3.,5.81,t);
    float back=fade(4.67,6.38,t);
    float send=fade(7.73,8.29,t);
    float macro=slide-back;
    float size=mix(.0107,.00344,unfurl)+.0049*macro-.00328*send*send;
    float yaw=mix(.81,-.055,unfurl)-.73*slide+.88*back;
    float pitch=.31-.28*unfurl+.22*macro;
    float bank=-.26+.21*unfurl+.292*slide-.31*back+.048*sin(t*.92);
    mat3 basis=rz(bank)*ry(yaw)*rx(pitch);
    float track=(1.-unfurl)*.94+macro*(.353-.90*sweep);
    vec2 center=vec2(track,.085-.14*(1.-unfurl)-.052*macro+.059*send);
    vec3 lens=plane(p,center,1.78,basis);
    vec2 q=lens.xy/size;
    // Preserve the full 416 x 128 logical window with 32 units of margin
    // and the natural four-unit rise. The native layer is premultiplied.
    vec2 g=(q+vec2(208.,60.))/vec2(416.,128.);
    float bd=sdBox(q,vec2(176,32),32.);
    vec2 n=q-clamp(q,vec2(-144,0),vec2(144,0));
    n/=max(length(n),.001);
    float fall=pow(sat(1.+bd/14.),2.);
    vec2 bend=(basis*vec3(fall*10.2*n+q*.025,0.)).xy*size;
    float diff=2.4+1.22*macro+.5*sin(t*.8)+log2(res.y/720.);
    float vis=fade(.01,.27,t)*fade(8.34,8.13,t);
    vec3 ambient=textureLod(desk,uv,.25).rgb;
    float focus=abs(lens.z-1.);
    float blur=.07+focus*(14.+8.*macro);
    vec3 c=ambient;
    float coc=1.+macro*9.;
    if(max(abs(g.x-.5),abs(g.y-.5))<.5 && lens.z>0.){
        float lod=log2(max(1.,8.*lens.z/(size*res.y)))-.42;
        vec4 over=textureLod(glass,g,lod);
        vec2 refr=uv-bend/ar;
        vec3 behind=textureLod(desk,refr,diff).rgb;
        vec2 split=bend*.05/ar;
        behind.r=textureLod(desk,refr+split,diff).r;
        behind.b=textureLod(desk,refr-split,diff).b;
        float edge=fade(.31,-.31,bd);
        vec3 field=mix(ambient,behind,edge);
        vec3 layer=premult(field,over);
        c=mix(ambient,layer,vis);
        coc=mix(coc,blur,fade(3.,-1.,bd)*vis);
    }
    // Voice annotations occupy the air above the application. Their
    // baselines stay horizontal while the camera travels along the lip.
    float first=pulse(.58,1.17,2.39,2.81,t);
    float last=pulse(5.99,6.41,7.76,8.22,t);
    float alpha=max(first,last);
    bool early=t<3.;
    vec2 dims=early?textureSize(wake,0):textureSize(done,0);
    float w=(early?.38:.623)*(1.03-.03*alpha);
    vec2 at=(p-vec2(0.,-.213+.016*(1.-alpha)))/w*vec2(1.,dims.x/dims.y)+.5;
    if(alpha>0. && max(abs(at.x-.5),abs(at.y-.5))<.5){
        float lod=log2(dims.x/(w*res.y))-.5+3.6*(1.-alpha);
        float a=early?textureLod(wake,at,lod).r:textureLod(done,at,lod).r;
        c=mix(c,ink,a*alpha);
        coc=mix(coc,0.,fade(0.,.015,a*alpha));
    }
    // Let the two pigments in the request anticipate the painting.
    // The reveal runs with the travelling lens, clear of the native UI.
    if(t>2.72 && t<6.01){
        vec2 pixels=textureSize(request,0);
        float width=.954;
        vec2 st=(p-vec2(0.,-.341))/width*vec2(1.,pixels.x/pixels.y)+.5;
        float reveal=pulse(2.72,3.12,5.54,6.01,t-.48*sat(st.x)*fade(5.3,3.86,t));
        st.y-=.164*(1.-reveal);
        if(max(abs(st.x-.5),abs(st.y-.5))<.5){
            float level=log2(pixels.x/(width*res.y))-.5+3.9*(1.-reveal);
            vec3 masks=textureLod(request,st,level).rgb*reveal;
            float a=dot(masks,vec3(1.));
            c=c*(1.-a)+ink*masks.r+vec3(.009,.371,.366)*masks.g
              +vec3(.749,.166,.062)*masks.b;
            coc=mix(coc,0.,fade(0.,.015,a));
        }
    }
    // The pulse is an editorial light passing into the paper, outside
    // the glass. No click, status glyph or artificial button is added.
    vec2 light=vec2(.46*(1.-send),.097+.048*send);
    c+=vec3(.54,.77,.85)*bell(length(p-light)/(.02+.68*send))*bell((t-8.21)/.18);
    c=mix(vec3(.76,1.01,1.07),c,fade(-.015,.27,t));
    c=mix(c,paper,fade(8.075,8.4,t));
    outColor=vec4(c,coc);
}
