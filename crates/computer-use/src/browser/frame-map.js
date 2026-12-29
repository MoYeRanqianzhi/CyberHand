// Return the affine map from an iframe's CSS viewport into its parent.
// The layout rectangle alone loses the direction of rotated, mirrored or
// skewed axes. Resolve those axes in the owner's document, including
// transforms on wrapping elements and shadow hosts. Page globals are not
// used to reach into a child, which may have a different origin.
function(x,y,align) {
  if(align)this.scrollIntoView({block:align,inline:align,behavior:"instant"})
  const r=this.getBoundingClientRect(), style=getComputedStyle(this)
  if(!r.width||!r.height)return {map:[1,0,0,1,0,0],visible:false}
  const px=key=>parseFloat(style[key])||0
  const left=px("borderLeftWidth")+px("paddingLeft")
  const top=px("borderTopWidth")+px("paddingTop")
  const outer=style.boxSizing==="border-box"
  const width=px("width")+(outer?0:left+px("borderRightWidth")+px("paddingRight"))||this.offsetWidth
  const height=px("height")+(outer?0:top+px("borderBottomWidth")+px("paddingBottom"))||this.offsetHeight
  let a,b,c,d
  const quad=this.getBoxQuads?.({box:"border"})[0]
  if(quad){
    a=(quad.p2.x-quad.p1.x)/width
    b=(quad.p2.y-quad.p1.y)/width
    c=(quad.p4.x-quad.p1.x)/height
    d=(quad.p4.y-quad.p1.y)/height
  }else{
    let axes=new DOMMatrix()
    for(let node=this;node;node=node.assignedSlot||node.parentElement||node.getRootNode().host){
      const s=node===this?style:getComputedStyle(node)
      if(s.transform && s.transform!=="none")
        axes=new DOMMatrix(s.transform).multiply(axes)
      if(s.scale && s.scale!=="none"){
        const [sx,sy=sx]=s.scale.split(/\s+/).map(Number)
        axes=new DOMMatrix().scale(sx,sy).multiply(axes)
      }
      if(s.rotate && s.rotate!=="none"){
        const parts=s.rotate.split(/\s+/)
        const angle=parts.pop()
        const factor=angle.endsWith("turn")?360:angle.endsWith("grad") ? 0.9 : angle.endsWith("rad")?180/Math.PI:1
        const degrees=parseFloat(angle)*factor
        const axis=parts.length===3?parts.map(Number):parts[0]==="x"?[1,0,0]:parts[0]==="y"?[0,1,0]:[0,0,1]
        axes=new DOMMatrix().rotateAxisAngle(...axis,degrees).multiply(axes)
      }
    }
    ;({a,b,c,d}=axes)
  }
  // Recover the translation from the measured bounds. This folds in
  // scrolling, layout offsets and all transform origins. Normalizing
  // each axis by the rendered span also includes inherited CSS zoom.
  const sx=r.width/(Math.abs(a)*width+Math.abs(c)*height)
  const sy=r.height/(Math.abs(b)*width+Math.abs(d)*height)
  a*=sx;c*=sx;b*=sy;d*=sy
  const e=r.left-Math.min(0,a*width)-Math.min(0,c*height)+a*left+c*top
  const f=r.top-Math.min(0,b*width)-Math.min(0,d*height)+b*left+d*top
  const map=[a,b,c,d,e,f]
  if(!map.every(Number.isFinite))return {map:[1,0,0,1,0,0],visible:false}
  let visible=style.visibility==="visible"
  if(x===undefined || !visible)return {map,visible}
  const pxX=a*x+c*y+e,pxY=b*x+d*y+f
  for(let node=this;node;){
    const root=node.getRootNode()
    if(root.elementFromPoint(pxX,pxY)!==node){visible=false;break}
    node=root.host
  }
  // Scrolling the entire owner can leave a distant point clipped by
  // a scroll container. The native scroll command takes a rectangle
  // relative to the untransformed border box.
  const reveal=!visible&&align?{x:x+left,y:y+top,width:1,height:1}:undefined
  return {map,visible,reveal}
}
