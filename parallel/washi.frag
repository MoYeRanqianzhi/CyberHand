#version 430
in vec2 uv;
uniform sampler2D noiseMap;
uniform vec4 sheet;
out vec4 color;
float fiber(vec2 xy){return texture(noiseMap,xy/1024.).r-.5;}
void main(){
    vec2 p=sheet.xy+uv*sheet.zw;
    vec2 paper=p/vec2(1920.,1080.);
    float broad=.62*fiber(p*.0042)+.31*fiber(p*.0134)+.16*fiber(p*.075)+.061*fiber(p*.22);
    float grain=.36*fiber(p*vec2(2.1,.71))+.47*fiber(p*vec2(1.77,2.31))+.38*fiber(p*vec2(.22,1.05));
    float line=fiber(vec2(.02*p.x,.82*p.y));
    vec3 base=mix(vec3(1.008,.965,.863),vec3(.797,.913,.904),
                  smoothstep(.04,.91,.57*paper.y+.32*paper.x+.37*broad));
    base+=.049*grain+.048*broad+.009*line;
    color=vec4(base,1.);
}
