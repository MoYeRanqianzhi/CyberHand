// OPFS handles are rooted at the isolated document's own origin. Never
// turn a site path into a local file name or write through a page handle.
async (origin, entries, remaining) => {
    if(location.origin!==origin)throw Error("Storage origin changed")
    if(!navigator.storage?.getDirectory){
        if(entries?.length)throw Error("Origin private storage is unavailable for this site")
        return []
    }
    const root=await navigator.storage.getDirectory()
    const output=[]
    if(entries){
        for(const entry of entries){
            const parts=entry.path.split("/")
            let folder=root
            const file=entry.type==="file"?parts.pop():undefined
            for(const part of parts)folder=await folder.getDirectoryHandle(part,{create:true})
            if(file!==undefined){
                const handle=await folder.getFileHandle(file,{create:true})
                const writer=await handle.createWritable()
                try{
                    await writer.write(Uint8Array.from(atob(entry.base64),c=>c.charCodeAt(0)))
                    await writer.close()
                }catch(error){
                    await writer.abort().catch(()=>{})
                    throw error
                }
            }
        }
        return
    }
    async function visit(folder,prefix,depth){
        if(depth>64)throw Error("Origin file tree is too deep")
        // Firefox isolated realms can call next() even when a wrapped
        // iterator does not expose the realm's Symbol.asyncIterator.
        const items=folder.entries()
        while(true){
            const entry=await items.next()
            if(entry.done)break
            const [name,handle]=entry.value
            const path=prefix+name
            if(path.length>4096 || output.length>=remaining.entries)throw Error("Too many origin file entries")
            if(handle.kind==="directory"){
                output.push({type:"directory",path})
                await visit(handle,path+"/",depth+1)
            }else{
                const file=await handle.getFile()
                remaining.bytes-=Math.ceil(file.size/3)*4
                if(remaining.bytes<0)throw Error("Origin files exceed 16 MiB of base64 data")
                // A file may cross a Firefox realm boundary. Ask the
                // browser to encode it without indexing a wrapped view.
                const base64=await new Promise((resolve,reject)=>{
                    const reader=new FileReader()
                    reader.onload=()=>resolve(reader.result.slice(reader.result.indexOf(",")+1))
                    reader.onerror=()=>reject(reader.error)
                    reader.readAsDataURL(file)
                })
                output.push({type:"file",path,base64})
            }
        }
    }
    await visit(root,"",0)
    return output.sort((a,b)=>a.path<b.path?-1:a.path>b.path?1:0)
}
