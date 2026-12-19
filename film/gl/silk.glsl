// Light through a bank of pleated silk. The pleats are described in their
// own moving coordinates to keep the fine warp threads attached to the cloth.
vec3 fabric(vec2 p,float t,float intensity){
    vec3 c=mix(vec3(.66,.795,.8),vec3(1.,.975,.9),fade(-.96,.33,p.x-.32*p.y));
    c+=vec3(.056,.032,.001)*bell((p.x-.36)*1.91)*bell((p.y+.22)*3.14);
    vec3 light=vec3(.59,.822,.843), shade=vec3(.028,.182,.234);
    float n=fb(p*3.+vec2(.07*t,77.));
    c+=.043*(n-.5);
    for(int j=0;j<6;j++){
        float i=float(j);
        float z=i/5.;
        float k=1.-z*.35;
        float x=p.x*(1.+.25*z)+.032*t*(1.-1.8*z)-.153*i;
        float theta=3.48*x+.54*i+t*.091;
        float arc=.115*sin(theta)-.064*cos(theta*1.87+.83*z)+.022*sin(6.7*x-.44*t);
        float y=p.y+arc+.12-.118*i+.061*n;
        float across=y+.019*sin(x*4.03+y*16.-.84*t+i*.177);
        float thread=across*(1360.-z*572.)+3.*n;
        float lit=sat(.45+.55*sin(2.62*x+i*.26-.24*t));
        vec3 silk=mix(light,shade,sat(z*1.19+.03));
        silk=mix(silk,vec3(.015,.245,.268),sat(.2+.6*lit)*z);
        float rolling=sin(across*18.+.84*sin(x*6.2-i+.19*t)+i*2.);
        silk=mix(silk,vec3(.88,.95,.88),(.14+.19*(1.-z))*bell(across/.21)*(.5+.5*rolling));
        silk*=.89+.15*rolling;
        float crease=across+.021*i+.033*cos(2.*theta);
        silk+=vec3(.092,.128,.13)*bell(crease/.042);
        silk+=.039*cos(thread)*(1.-fade(.0,.26,abs(y)));
        silk+=gold*sat(.46+.65*sin(21.*x+2.9*sin(y*92.)))*
            (.25*bell((across-.036)/.0019)+.18*bell((across-.045)/.0012));
        silk+=.1*pow(sat(.5+.5*sin(106.*across+6.*n)),2.)*bell(y/.077)*lit;
        float width=mix(.035,.002,fade(.0,.57,z))+.016*sat(x+.3);
        float frontier=fade(-width,width,across);
        c=mix(c,silk,frontier);
        float rim=bell(across/(width*.43+.001));
        float line=bell((across-.006)/.0016)+.48*bell((across+.0027)/.00094);
        float leaf=n2(vec2(x*391.,i*87.+across*200.));
        c+=rim*mix(vec3(.16,.21,.22),vec3(.29,.22,.16),lit)*(.55+.45*lit);
        c+=line*gold*(.17+.78*leaf)*(.28+.88*lit)*(.24+.76*z);
    }
    return c*intensity;
}

void main(){
    float t=time-4.8;
    vec2 p=(uv-.5)*ar;
    float side=fade(2.47,4.9,t);
    float roll=-.22+.101*sin(.8*t)-.12*side;
    vec2 q=rot(roll)*p;
    q+=vec2(.083*t-.27,.049-.08*sin(t*.8));
    q*=.93+.09*sin(t*.73);
    float lift=fade(4.3,5.73,t);
    q.y-=lift*(.185-.094*q.x);
    vec3 c=fabric(q,t,1.);
    float valley=fade(-.03,-.255,p.y)*lift;
    c=mix(c,mix(vec3(.806,.899,.867),vec3(1.,.974,.901),fade(-.68,.3,p.x)),valley*.86);
    c+=dust(p,t*.68,.62);
    outColor=vec4(c,1.);
}
