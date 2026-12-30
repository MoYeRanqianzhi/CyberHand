#version 430
// A panel and its children share the same real-world coordinate frame.
// Coordinates increase downward so the first byte in our buffer is the
// top left of the film. No post-hoc flipping of the type or the cursor.
uniform vec4 box;        // centre x,y followed by the printed dimensions
uniform vec4 move;       // altitude, roll, shadow margins, forced softness
uniform vec4 camera;     // point of interest, magnification, distance
uniform vec4 tilt;       // yaw, pitch, roll, focus slope
uniform float focal;
out vec2 pos;
out vec2 uv;
out float depth;
mat2 rotate(float a){return mat2(cos(a),sin(a),-sin(a),cos(a));}
void main(){
    vec2 v=vec2(gl_VertexID&1,gl_VertexID>>1)-.5;
    pos=v*(box.zw+2.*move.z);
    uv=pos/box.zw+.5;
    vec3 p=vec3(box.xy+rotate(move.y)*pos-camera.xy,-move.x);
    p.xz=rotate(tilt.x)*p.xz;
    p.yz=rotate(tilt.y)*p.yz;
    p.xy=rotate(tilt.z)*p.xy;
    float z=camera.w+p.z;
    depth=abs((p.z-focal)*camera.z*tilt.w)+move.w;
    gl_Position=vec4(p.xy*camera.z*camera.w/vec2(960.,540.),0.,z);
}
