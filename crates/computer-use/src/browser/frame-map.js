// Map content coordinates to the parent viewport in the owner's world.
// Only the iframe element is read, even for a cross-origin document.
function(x,y,align) {
  if(align)this.scrollIntoView({block:align,inline:align,behavior:"instant"})
  const r=this.getBoundingClientRect(), style=getComputedStyle(this)
  const hidden={map:[1,0,0,1,0,0,0,0,1],visible:false}
  if(!r.width||!r.height)return hidden
  const px=key=>parseFloat(style[key])||0
  const left=px("borderLeftWidth")+px("paddingLeft")
  const top=px("borderTopWidth")+px("paddingTop")
  const outer=style.boxSizing==="border-box"
  const width=px("width")+(outer?0:left+px("borderRightWidth")+px("paddingRight"))||this.offsetWidth
  const height=px("height")+(outer?0:top+px("borderBottomWidth")+px("paddingBottom"))||this.offsetHeight
  const parent=node=>node.assignedSlot||node.parentElement||node.getRootNode().host
  let a,b,c,d,e=0,f=0,g=0,h=0,i=1
  let quad=this.getBoxQuads?.({box:"border"})[0]
  const view=this.ownerDocument.defaultView
  if(!quad && typeof view.webkitConvertPointFromNodeToPage==="function" && view.WebKitPoint){
    // WebKit ports can flatten 3D transforms differently from their
    // computed matrices. Sample actual layout in this document's CSS
    // coordinates. The bounding fit below removes the page offset.
    const corner=(x,y)=>view.webkitConvertPointFromNodeToPage(this,new view.WebKitPoint(x,y))
    quad={p1:corner(0,0),p2:corner(width,0),p3:corner(width,height),p4:corner(0,height)}
  }
  if(quad){
    // The images of four corners determine a planar projective map.
    // Solve for the two denominator coefficients on a unit square.
    const {p1:P,p2:Q,p3:R,p4:S}=quad
    const dx=Q.x-R.x,dy=Q.y-R.y,ux=S.x-R.x,uy=S.y-R.y
    const rx=P.x-Q.x+R.x-S.x,ry=P.y-Q.y+R.y-S.y
    const det=dx*uy-ux*dy
    if(!det)return hidden
    const u=(rx*uy-ux*ry)/det,v=(dx*ry-rx*dy)/det
    g=u/width;h=v/height
    a=(Q.x*(1+u)-P.x)/width;b=(Q.y*(1+u)-P.y)/width
    c=(S.x*(1+v)-P.x)/height;d=(S.y*(1+v)-P.y)/height
    e=P.x;f=P.y
  }else{
    // Flattening, perspective and transform origins matter only when
    // an axis leaves the plane. Ordinary frames need no offset walks.
    const layers=[]
    let spatial=false
    for(let node=this;node;node=parent(node)){
      const s=node===this?style:getComputedStyle(node)
      let matrix=s.transform && s.transform!=="none"?new DOMMatrix(s.transform):new DOMMatrix()
      if(s.scale && s.scale!=="none"){
        const [sx,sy=sx,sz=1]=s.scale.split(/\s+/).map(Number)
        matrix=new DOMMatrix().scale(sx,sy,sz).multiply(matrix)
      }
      if(s.rotate && s.rotate!=="none"){
        const parts=s.rotate.split(/\s+/)
        const angle=parts.pop()
        const factor=angle.endsWith("turn")?360:angle.endsWith("grad") ? 0.9 : angle.endsWith("rad")?180/Math.PI:1
        const degrees=parseFloat(angle)*factor
        const axis=parts.length===3?parts.map(Number):parts[0]==="x"?[1,0,0]:parts[0]==="y"?[0,1,0]:[0,0,1]
        matrix=new DOMMatrix().rotateAxisAngle(...axis,degrees).multiply(matrix)
      }
      if(s.translate && s.translate!=="none"){
        const t=s.translate.split(/\s+/).map((value,n)=>parseFloat(value)*
          (value.endsWith("%")?(n?node.offsetHeight:node.offsetWidth)/100:1))
        matrix=new DOMMatrix().translate(...t).multiply(matrix)
      }
      spatial ||= !matrix.is2D
      layers.push({node,s,matrix})
    }
    // Unlike a rendered bounding rectangle, offset geometry is
    // measured before projection. It locates each perspective origin in
    // the incoming plane without temporarily modifying document styles.
    function layout(node){
      let x=0,y=0
      for(let el=node;el;el=el.offsetParent){
        x+=el.offsetLeft||0;y+=el.offsetTop||0
        if(el.offsetParent){
          x+=el.offsetParent.clientLeft
          y+=el.offsetParent.clientTop
        }
      }
      for(let el=parent(node);el;el=parent(el)){
        x-=el.scrollLeft||0;y-=el.scrollTop||0
      }
      return {x,y}
    }
    const origin=value=>value.split(/\s+/).map(parseFloat)
    let axes=new DOMMatrix(),last
    for(const {node,s,matrix} of layers){
      if(!spatial){
        axes=matrix.multiply(axes)
        continue
      }
      const next=layout(node)
      if(last){
        axes=new DOMMatrix().translate(last.x-next.x,last.y-next.y).multiply(axes)
        if(s.perspective && s.perspective!=="none"){
          const [ox,oy]=origin(s.perspectiveOrigin)
          const lens=new DOMMatrix()
          lens.m34=-1/Math.max(1,parseFloat(s.perspective))
          axes=new DOMMatrix().translate(ox,oy).multiply(lens).translate(-ox,-oy).multiply(axes)
        }
        // A flat ancestor composites the child onto z=0. Preserve
        // homogeneous w, which still varies over the painted surface.
        if(s.transformStyle!=="preserve-3d")axes.m13=axes.m23=axes.m33=axes.m43=0
      }
      const [ox,oy,oz=0]=origin(s.transformOrigin)
      axes=new DOMMatrix().translate(ox,oy,oz).multiply(matrix).translate(-ox,-oy,-oz).multiply(axes)
      last=next
    }
    ;({a,b,c,d,e,f,m14:g,m24:h,m44:i}=axes)
  }
  // Fit the projected quadrilateral to the actual client rectangle.
  // This folds in scroll, fractional offsets and inherited CSS zoom.
  let minX=Infinity,minY=Infinity,maxX=-Infinity,maxY=-Infinity
  for(const u of [0,width])for(const v of [0,height]){
    const w=g*u+h*v+i
    if(!(w>0))return hidden
    const px=(a*u+c*v+e)/w,py=(b*u+d*v+f)/w
    minX=Math.min(minX,px);maxX=Math.max(maxX,px)
    minY=Math.min(minY,py);maxY=Math.max(maxY,py)
  }
  const sx=r.width/(maxX-minX),sy=r.height/(maxY-minY)
  const tx=r.left-sx*minX,ty=r.top-sy*minY
  a=a*sx+tx*g;c=c*sx+tx*h;e=e*sx+tx*i
  b=b*sy+ty*g;d=d*sy+ty*h;f=f*sy+ty*i
  e+=a*left+c*top;f+=b*left+d*top;i+=g*left+h*top
  const map=[a,b,c,d,e,f,g,h,i]
  if(!map.every(Number.isFinite))return hidden
  let visible=style.visibility==="visible"
  if(x===undefined || !visible)return {map,visible}
  const w=g*x+h*y+i
  if(!(w>0))return {map,visible:false}
  const pxX=(a*x+c*y+e)/w,pxY=(b*x+d*y+f)/w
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
