// IndexedDB stores structured clones. Keep JSON values readable and use
// tagged records only when JSON would drop a type or duplicate a reference.
// All decoding runs in the site's isolated world, without dynamic code.
async (restore, origin, validateOnly, allowBlobs) => {
  if (!validateOnly && location.origin!==origin) throw Error("Storage origin changed")
  const types=new Map([
    ["i8",Int8Array],["ui8",Uint8Array],["ui8c",Uint8ClampedArray],
    ["i16",Int16Array],["ui16",Uint16Array],["i32",Int32Array],["ui32",Uint32Array],
    ["f16",globalThis.Float16Array],["f32",Float32Array],["f64",Float64Array],
    ["bi64",BigInt64Array],["bui64",BigUint64Array],["dv",DataView]
  ])
  const fail=message=>{ throw Error("IndexedDB state: "+message) }
  const decodeBytes=b=>Uint8Array.from(atob(b),c=>c.charCodeAt(0)).buffer
  const encodeBytes=bytes=>{
    let output=""
    for(let i=0;i<bytes.length;i+=24576)
      output+=btoa(String.fromCharCode(...bytes.subarray(i,i+24576)))
    return output
  }
  let budget=16<<20
  const charge=size=>{
    budget-=size
    if(budget<0)fail("snapshot exceeds 16 MiB")
  }
  const encoder=new TextEncoder()
  const blobs=[]
  function save(record,field,input){
    let special=false
    const refs=new Map()
    function pack(v,depth){
      if(depth>80)fail("record nesting limit")
      if(v===null)return {v:"null"}
      if(typeof v==="string"||typeof v==="boolean")return v
      if(typeof v==="number"){
        if(Number.isFinite(v)&&!Object.is(v,-0))return v
        special=true
        return {v:Object.is(v,-0)?"-0":String(v)}
      }
      if(v===undefined){special=true;return {v:"undefined"}}
      if(typeof v==="bigint"){special=true;return {bi:String(v)}}
      if(v instanceof Date){special=true;return {d:Number.isNaN(+v)?"Invalid Date":v.toISOString()}}
      if(v instanceof RegExp){special=true;return {r:{p:v.source,f:v.flags}}}
      if(v instanceof Error){special=true;return {e:{n:v.name,m:v.message,s:v.stack}}}
      if(v instanceof ArrayBuffer){
        special=true
        if(v.byteLength>budget)fail("buffer too large")
        return {ab:{b:encodeBytes(new Uint8Array(v))}}
      }
      if(ArrayBuffer.isView(v)){
        special=true
        const kind=Array.from(types).find(([,ctor])=>ctor===v.constructor)?.[0]
        if(!kind||v.byteLength>budget)fail("unsupported or oversized view")
        const bytes=new Uint8Array(v.buffer,v.byteOffset,v.byteLength)
        return {ta:{k:kind,b:encodeBytes(bytes)}}
      }
      // Blob reads are asynchronous. Schedule them after the cursor
      // finishes so they cannot cause the transaction to become inactive.
      if(v instanceof Blob){
        special=true
        charge(Math.ceil(v.size/3)*4)
        const blob={type:v.type}
        if(v instanceof File){blob.name=v.name;blob.lastModified=v.lastModified}
        blobs.push([blob,v])
        return {blob}
      }
      if(refs.has(v)){special=true;return {ref:refs.get(v)}}
      refs.set(v,refs.size+1)
      const next=item=>pack(item,depth+1)
      const result=[]
      if(Array.isArray(v)){
        result.push("a")
        for(const item of v)result.push(next(item))
      }else if(v instanceof Map){
        special=true
        result.push("m")
        for(const [k,value] of v)result.push(next(k),next(value))
      }else if(v instanceof Set){
        special=true
        result.push("s")
        for(const item of v)result.push(next(item))
      }else{
        if(Object.getPrototypeOf(v)!==Object.prototype && Object.getPrototypeOf(v)!==null)
          fail("unsupported structured clone type")
        result.push("o")
        for(const key of Object.keys(v)){
          // The protocol's ordinary JSON object conversion can treat
          // this data property as the prototype setter.
          if(key==="__proto__")special=true
          result.push(key,next(v[key]))
        }
      }
      return result
    }
    const packed=pack(input,0)
    if(special)record[field+"Encoded"]=packed
    else record[field]=input
  }

  function load(row,field){
    if(Object.hasOwn(row,field))return row[field]
    const refs=new Map()
    function unpack(v){
      if(v===null||typeof v!=="object")return v
      if(Object.hasOwn(v,"ref")){
        if(!refs.has(v.ref))fail("unknown reference")
        return refs.get(v.ref)
      }
      if(Object.hasOwn(v,"v")){
        if(v.v==="undefined")return undefined
        if(v.v==="null")return null
        if(["NaN","-0","Infinity","-Infinity"].includes(v.v))return Number(v.v)
        fail("invalid scalar")
      }
      if(Object.hasOwn(v,"d"))return new Date(v.d)
      if(Object.hasOwn(v,"bi"))return BigInt(v.bi)
      if(Object.hasOwn(v,"u"))return new URL(v.u)
      if(v.r)return new RegExp(v.r.p,v.r.f)
      if(v.e)return Object.assign(new Error(v.e.m),{name:v.e.n,stack:v.e.s})
      if(v.ab)return decodeBytes(v.ab.b)
      if(v.ta){
        const ctor=types.get(v.ta.k)
        if(!ctor)fail("unknown array type")
        return new ctor(decodeBytes(v.ta.b))
      }
      if(v.blob){
        if(!allowBlobs)fail("Blob and File records are unavailable in this WebKit context")
        const bytes=decodeBytes(v.blob.b)
        return typeof v.blob.name==="string" ? new File([bytes],v.blob.name,v.blob) : new Blob([bytes],v.blob)
      }
      // Older storage files use explicit reference numbers and pairs
      // with named fields. Do not assume those numbers are contiguous.
      const current=Array.isArray(v)
      const tag=current?v[0]:["o","a","m","s"].find(key=>Array.isArray(v[key]))
      const result=tag==="o"?{}:tag==="a"?[]:tag==="m"?new Map():tag==="s"?new Set():fail("unknown encoded value")
      const id=current?refs.size+1:v.id
      if(!Number.isSafeInteger(id)||id<1||refs.has(id))fail("invalid reference number")
      refs.set(id,result)
      const items=current?v:v[tag]
      for(let i=current?1:0;i<items.length;i++){
        if(tag==="s"){result.add(unpack(items[i]));continue}
        if(tag==="a"){result.push(unpack(items[i]));continue}
        const key=current?items[i]:items[i].k
        if(current && ++i===items.length)fail("missing entry value")
        const decodedKey=tag==="o"?key:unpack(key)
        const value=unpack(current?items[i]:items[i].v)
        if(tag==="m")result.set(decodedKey,value)
        else{
          if(typeof key!=="string")fail("invalid object key")
          Object.defineProperty(result,key,{value,enumerable:true,writable:true,configurable:true})
        }
      }
      return result
    }
    if(!Object.hasOwn(row,field+"Encoded"))fail("missing "+field)
    return unpack(row[field+"Encoded"])
  }
  const pathOf=s=>s.keyPathArray??s.keyPath??null
  const keyProps=s=>s.keyPath===null?{}:Array.isArray(s.keyPath)?{keyPathArray:s.keyPath}:{keyPath:s.keyPath}
  const checkNames=items=>{
    if(!Array.isArray(items)||items.some(x=>typeof x.name!=="string")||
       new Set(items.map(x=>x.name)).size!==items.length)fail("expected unique names")
  }
  if(validateOnly){
    checkNames(restore)
    for(const entry of restore){
      if(!Number.isSafeInteger(entry.version)||entry.version<1)fail("invalid version")
      checkNames(entry.stores)
      for(const store of entry.stores){
        checkNames(store.indexes)
        for(const descriptor of [store,...store.indexes]){
          const path=pathOf(descriptor)
          if(path===null && descriptor===store)continue
          const valid=key=>typeof key==="string" && (key==="" ||
            key.split(".").every(part=>/^[$_\p{ID_Start}][$\p{ID_Continue}\u200C\u200D]*$/u.test(part)))
          if(Array.isArray(path)){
            if(!path.length||!path.every(valid)||descriptor.autoIncrement||descriptor.multiEntry)
              fail("invalid compound key path")
          }else if(!valid(path)||(path==="" && descriptor.autoIncrement))fail("invalid key path")
        }
        if(!Array.isArray(store.records))fail("expected records")
        for(const row of store.records){
          load(row,"value")
          if(pathOf(store)===null){
            const key=load(row,"key")
            indexedDB.cmp(key,key)
          }
        }
      }
    }
    return null
  }

  // Move one cursor at a time. Each accepted record owns a bounded part
  // of the snapshot, including any deferred binary content.
  function records(store){
    return new Promise((resolve,reject)=>{
      const rows=[]
      const request=store.openCursor()
      request.onerror=()=>reject(request.error)
      request.onsuccess=()=>{
        const cursor=request.result
        if(!cursor){resolve(rows);return}
        try{
          const row={}
          if(store.keyPath===null)save(row,"key",cursor.key)
          save(row,"value",cursor.value)
          charge(encoder.encode(JSON.stringify(row)).length)
          rows.push(row)
          cursor.continue()
        }catch(error){reject(error)}
      }
    })
  }
  const output=[]
  const databases=restore??(await indexedDB.databases()).sort((a,b)=>a.name<b.name?-1:a.name>b.name?1:0)
  for(const entry of databases){
    const db=await new Promise((resolve,reject)=>{
      const open=indexedDB.open(entry.name,entry.version)
      open.onerror=()=>reject(open.error)
      open.onblocked=()=>{
        // There is no cancellation method on an IDBOpenDBRequest. If
        // the blocker later leaves, prevent an unattended upgrade.
        open.onupgradeneeded=()=>open.transaction.abort()
        open.onsuccess=()=>open.result.close()
        reject(Error("Database upgrade blocked by an open connection"))
      }
      open.onupgradeneeded=()=>{
        try{
          if(!restore){open.transaction.abort();return}
          for(const s of entry.stores){
            const store=open.result.createObjectStore(s.name,{keyPath:pathOf(s),autoIncrement:s.autoIncrement})
            for(const index of s.indexes)
              store.createIndex(index.name,pathOf(index),{unique:index.unique,multiEntry:index.multiEntry})
          }
        }catch(error){open.transaction.abort();reject(error)}
      }
      open.onsuccess=()=>resolve(open.result)
    })
    try{
      if(restore){
        if(!entry.stores.length)continue
        // A constraint error must roll back all stores of this database.
        await new Promise((resolve,reject)=>{
          const tx=db.transaction(entry.stores.map(s=>s.name),"readwrite")
          tx.oncomplete=resolve
          tx.onabort=()=>reject(tx.error??Error("Database transaction aborted"))
          try{
            for(const spec of entry.stores){
              const store=tx.objectStore(spec.name)
              for(const row of spec.records){
                const value=load(row,"value")
                if(store.keyPath===null)store.put(value,load(row,"key"))
                else store.put(value)
              }
            }
          }catch(error){tx.abort();reject(error)}
        })
      }else{
        const stores=[]
        for(const name of db.objectStoreNames){
          const store=db.transaction(name).objectStore(name)
          const indexes=Array.from(store.indexNames,key=>{
            const index=store.index(key)
            return {name:key,...keyProps(index),unique:index.unique,multiEntry:index.multiEntry}
          })
          stores.push({name,autoIncrement:store.autoIncrement,...keyProps(store),indexes,records:await records(store)})
        }
        output.push({name:db.name,version:db.version,stores})
      }
    }finally{db.close()}
  }
  // Let the browser encode the bytes. A Blob's ArrayBuffer can belong
  // to a different realm whose typed array indices Firefox protects.
  for(const [item,blob] of blobs)item.b=await new Promise((resolve,reject)=>{
    const reader=new FileReader()
    reader.onload=()=>resolve(reader.result.slice(reader.result.indexOf(",")+1))
    reader.onerror=()=>reject(reader.error)
    reader.readAsDataURL(blob)
  })
  return restore?null:output
}
