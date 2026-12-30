#version 430 core
// All local measurements in 1920x1080 production coordinates. Each
// assembly (a window and everything inside it) shares a camera. The
// plane and clip-space W are transformed together for perspective-
// correct type, corners and click positions even at oblique angles.
uniform vec4 rect;        // screen centre, size in world units
uniform vec4 camera;      // look-at, zoom and lens distance
uniform vec3 angles;      // yaw pitch roll
uniform vec4 pose;        // local depth, roll, margin, reserved
out vec2 q;
out vec2 uv;
mat2 rot(float a) {return mat2(cos(a),sin(a),-sin(a),cos(a));}
void main(){
    vec2 v=vec2(gl_VertexID & 1, gl_VertexID>>1)-.5;
    q=v*(rect.zw+2.*pose.z);
    uv=q/rect.zw+.5;
    vec3 p=vec3(rot(pose.y)*q+rect.xy-camera.xy,pose.x);
    p.xz=rot(angles.x)*p.xz;
    p.yz=rot(angles.y)*p.yz;
    p.xy=rot(angles.z)*p.xy;
    float z=camera.w+p.z;
    gl_Position=vec4(p.xy/(vec2(960.,540.))*camera.z*camera.w,0.,z);
}
