// Inspector engines do not expose CDP's columnar document snapshot.
// Read in the frame's isolated world so the page cannot replace DOM
// accessors. A flat representation bounds protocol nesting and lets
// Rust apply the same filtering to all three browser families.
budget => {
    const strings=[], index=new Map()
    const nodes={parentIndex:[],nodeType:[],nodeName:[],nodeValue:[],attributes:[],inputValue:{index:[],value:[]}}
    let truncated=false
    function intern(text){
        if(index.has(text))return index.get(text)
        // Charge before transport, including the most expensive JSON
        // escape. Repeated attribute names share one string entry.
        const cost=text.length*6+4
        if(cost>budget){truncated=true;return -1}
        budget-=cost
        const id=strings.length
        index.set(text,id)
        strings.push(text)
        return id
    }
    function visit(n,parent,depth){
        if(n.nodeType!==1&&n.nodeType!==3)return
        if(depth>64||nodes.nodeType.length>=32768||budget<64){truncated=true;return}
        budget-=32
        const i=nodes.nodeType.length
        nodes.parentIndex.push(parent)
        nodes.nodeType.push(n.nodeType)
        nodes.nodeName.push(intern(n.nodeName))
        nodes.nodeValue.push(n.nodeType===3?intern(n.nodeValue):-1)
        const attrs=[]
        nodes.attributes.push(attrs)
        if(n.nodeType===3)return
        for(const attr of n.attributes){
            budget-=16
            const key=intern(attr.name), value=intern(attr.value)
            if(key<0||value<0||budget<0){truncated=true;break}
            attrs.push(key,value)
        }
        if(n instanceof HTMLInputElement && !['password','hidden','file'].includes(n.type)){
            const value=intern(n.value)
            if(value>=0){
                nodes.inputValue.index.push(i)
                nodes.inputValue.value.push(value)
            }
        }
        for(let child=n.firstChild;child;child=child.nextSibling){
            if(truncated)break
            visit(child,i,depth+1)
        }
    }
    const documentURL=intern(location.href)
    if(document.documentElement)visit(document.documentElement,-1,0)
    return {strings,documents:[{documentURL,nodes,truncated}],remaining:Math.max(0,budget)}
}
