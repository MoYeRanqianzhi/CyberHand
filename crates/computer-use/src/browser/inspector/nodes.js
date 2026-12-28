// Each document has one table in the isolated world, or in the page's
// main world on a page-only Web Inspector. A new document receives a
// new world number even if the engine reuses its native context ID.
// Weak references let the page discard detached trees between actions.
function registry() {
  if (globalThis.__cyberhandNodes) return globalThis.__cyberhandNodes
  const ids=new WeakMap(), nodes=new Map()
  let next=0
  const id=node=>{
    let value=ids.get(node)
    if (value && nodes.has(value)) return value
    if (nodes.size>=32768) nodes.delete(nodes.keys().next().value)
    if (next>=4294967295) throw Error("Document node limit reached")
    value=++next
    ids.set(node,value)
    nodes.set(value,new WeakRef(node))
    return value
  }
  const resolve=key=>{
    const node=nodes.get(key)?.deref()
    if (!node?.isConnected || node.ownerDocument!==document) throw Error("Stale element reference")
    return node
  }
  const table=Object.freeze({id,resolve})
  Object.defineProperty(globalThis,"__cyberhandNodes",{value:table})
  return table
}
