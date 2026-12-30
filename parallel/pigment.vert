#version 430
// Floating point attributes store a timed, variable pressure brush
// ribbon. Coordinates are measured on paper before the lens moves.
in vec2 point;
in vec4 shape;
in vec2 kind;
in vec4 dye;
in float seed;
in vec2 speed;
out vec2 motion;
uniform vec4 sheet;
out vec2 surface;
out vec4 nib;
out vec2 type;
out vec4 paint;
flat out float salt;
void main(){
    gl_Position=vec4((point-sheet.xy)*2./sheet.zw-1.,0.,1.);
    surface=point;
    nib=shape;
    type=kind;
    paint=dye;
    salt=seed;
    motion=speed;
}
