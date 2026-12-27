// Paths have already been authorized and opened by the host browser.
// Use only native FileList data here. Neither selectors nor file contents
// are treated as markup, JavaScript source or a path to another file.
function(point,data,payloads,input){
  if(!this.isConnected)throw Error("File target detached")
  const transfer=new DataTransfer()
  for(const file of input?.files??[])transfer.items.add(file)
  for(const file of payloads){
    const bytes=Uint8Array.from(atob(file.base64),c=>c.charCodeAt(0))
    transfer.items.add(new File([bytes],file.name,{type:file.mimeType,lastModified:file.lastModified??Date.now()}))
  }
  if(!point){
    if(this.localName!=="input"||this.type!=="file")throw Error("Expected a file input")
    this.files=transfer.files
    this.dispatchEvent(new Event("input",{bubbles:true,composed:true}))
    this.dispatchEvent(new Event("change",{bubbles:true}))
    return true
  }
  for(const [name,text] of Object.entries(data??{}))transfer.setData(name,text)
  const rect=this.getBoundingClientRect()
  if(["x","y","width","height"].some(k=>Math.abs(rect[k]-point.box[k])>1))
    throw Error("Drop target moved before delivery")
  const dispatch=type=>this.dispatchEvent(new DragEvent(type,{
    bubbles:true,cancelable:true,composed:true,view:window,
    clientX:point.x,clientY:point.y,dataTransfer:transfer
  }))
  dispatch("dragenter")
  if(dispatch("dragover")){
    dispatch("dragleave")
    throw Error("Drop target did not accept the drop")
  }
  dispatch("drop")
  return true
}
