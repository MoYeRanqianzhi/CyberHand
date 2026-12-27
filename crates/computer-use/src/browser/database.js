// Work in the isolated document realm. A transaction is not durable just
// because its last request succeeded, so wait for the commit on restore.
async (restore, origin) => {
  if (location.origin!==origin) throw Error("Storage origin changed")
  const read = request => new Promise((resolve,reject)=>{
    request.onsuccess=()=>resolve(request.result)
    request.onerror=()=>reject(request.error)
  })
  const output=[]
  for (const entry of restore || await indexedDB.databases()) {
    const open=indexedDB.open(entry.name,entry.version)
    open.onupgradeneeded=()=>{
      if (!restore) return
      for (const store of entry.stores) {
        const s=open.result.createObjectStore(store.name,{keyPath:store.keyPath,autoIncrement:store.autoIncrement})
        for (const idx of store.indexes) s.createIndex(idx.name,idx.keyPath,{unique:idx.unique,multiEntry:idx.multiEntry})
      }
    }
    const db=await read(open)
    try {
      const stores=[]
      for (const name of db.objectStoreNames) {
        if (restore) {
          const data=entry.stores.find(s=>s.name===name)
          if (!data) continue
          const tx=db.transaction(name,"readwrite")
          const done=new Promise((ok,no)=>{tx.oncomplete=ok;tx.onabort=()=>no(tx.error)})
          const s=tx.objectStore(name)
          for (const row of data.records) s.keyPath===null?s.put(row.value,row.key):s.put(row.value)
          await done
        } else {
          const s=db.transaction(name).objectStore(name)
          const indexes=Array.from(s.indexNames,n=>{
            const {keyPath,multiEntry,unique}=s.index(n)
            return {name:n,keyPath,multiEntry,unique}
          })
          const [keys,values]=await Promise.all([read(s.getAllKeys()),read(s.getAll())])
          const records=values.map((value,i)=>s.keyPath===null?{value,key:keys[i]}:{value})
          stores.push({name,autoIncrement:s.autoIncrement,keyPath:s.keyPath,indexes,records})
        }
      }
      output.push({name:db.name,version:db.version,stores})
    } finally {db.close()}
  }
  return restore?null:output
}
