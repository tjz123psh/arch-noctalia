local Frontend=dofile("tide-sidebar/lib/frontend.luau")
local checks=0
local function check(value,message) assert(value,message);checks=checks+1 end
local function copy(value) if type(value)~="table" then return value end local result={} for k,v in pairs(value) do result[k]=copy(v) end return result end
local counter,clock,storage,encoded,received,errors=0,1000,{},{},{},{}
local stream,spawned
local api={
 nowMs=function()return clock end, pluginDir=function()return "/mock/plugin" end,
 json={encode=function(value)counter=counter+1;local key="json-"..counter;encoded[key]=copy(value);return key end,
       decode=function(raw)return copy(encoded[raw]) end},
 mkdirAll=function()return true end,fileExists=function(path)return not path:match("/bin/tide%-sidebar%-ui$") end,
 writeFile=function(path,raw)storage[path]=raw;return true end,
 renameFile=function(a,b)storage[b]=storage[a];storage[a]=nil;return true end,
 runAsync=function(args,callback)callback({exitCode=0});return true end,
 runStream=function(args,callback)spawned=args;stream=callback;return true end,
}
local f=Frontend.new(api,"/private",function(value)table.insert(received,value)end,function(message)table.insert(errors,message)end)
f:publish("notes",{ready=true,model={notes={{id="note-1",body="private note"}}}})
f:control("show","tools")
check(f:start(),"native child starts")
check(type(spawned)=="string" and spawned:match("^exec ") and spawned:find("'gjs' '-m'",1,true),"API32 stream receives a safely quoted command string")
check(f.visible and f.page=="tools","start preserves an earlier show request")
local wire=encoded[storage["/private/frontend/control.json"]]
check(wire.instance==f.instance and wire.data.visible,"control is private and scoped to runtime instance")
check(storage["/private/frontend/notes.pending"]==nil,"temporary snapshot is renamed after write")
local function line(value) return api.json.encode(value) end
stream(line({protocol=1,instance="wrong",action="note-delete",id="note-1"}))
check(#received==0,"foreign instance cannot issue commands")
stream(line({protocol=1,instance=f.instance,action="note-select",id="note-1"}))
check(#received==1 and received[1].id=="note-1","small command reaches existing service")
local large={protocol=1,instance=f.instance,action="note-edit",id="note-1",body=string.rep("x",65536)}
local joined="joined-large-message"
encoded[joined]=large
for index=3,1,-1 do
 local pieces={"joined-","large-","message"}
 stream(line({protocol=1,instance=f.instance,chunk="packet1",part=index,parts=3,text=pieces[index]}))
 if index>1 then check(#received==1,"partial note is not dispatched") end
end
check(#received==2 and #received[2].body==65536,"large message reassembles without losing note text")
stream(line({protocol=1,instance=f.instance,chunk="packet2",part=1,parts=2,text="bad"}))
clock=clock+10001
stream(line({protocol=1,instance=f.instance,action="flush"}))
check(f.chunks.packet2==nil,"abandoned fragments expire")
stream(line({protocol=1,instance=f.instance,chunk="packet3",part=0,parts=2,text="bad"}))
check(f.chunks.packet3==nil,"invalid fragment is rejected")
stream(line({protocol=1,instance=f.instance,chunk="packet4",part=1,parts=129,text="bad"}))
check(f.chunks.packet4==nil,"fragment count is bounded")
f:control("hide")
check(encoded[storage["/private/frontend/control.json"]].data.visible==false,"hide does not touch persisted timer state")
-- Idle exit: hidden long enough drops the GTK child; the next show respawns it.
local g=Frontend.new(api,"/private-idle",function()end,function()end)
g.idleExitMs=60000
g:publish("notes",{ready=true})
check(g:start(),"idle fixture child starts")
check(not spawned:find("GSK_RENDERER",1,true),"without AMD/ICD detection child keeps session renderer")
local amdApi={
 nowMs=api.nowMs,pluginDir=api.pluginDir,json=api.json,mkdirAll=api.mkdirAll,writeFile=api.writeFile,
 renameFile=api.renameFile,runAsync=api.runAsync,runStream=api.runStream,
 readFile=function(path) if path=="/sys/class/drm/renderD128/device/vendor" then return "0x1002\n" end return nil end,
 fileExists=function(path)
  if path=="/usr/share/vulkan/icd.d/radeon_icd.json" or path=="/usr/share/glvnd/egl_vendor.d/50_mesa.json" then return true end
  if path:match("/native/bin/tide%-sidebar%-ui$") then return true end
  return true
 end,
 getenv=function() return nil end,
}
local rust=Frontend.new(amdApi,"/private-rust",function()end,function()end)
rust:publish("notes",{ready=true})
check(rust:start(),"rust frontend starts when binary exists")
check(spawned:find("'GSK_RENDERER=vulkan'",1,true),"AMD/Mesa detection enables Vulkan renderer")
check(spawned:find("'__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json'",1,true),"Mesa EGL isolates NVIDIA glvnd preload")
check(spawned:find("tide-sidebar-ui",1,true),"existing Rust binary is preferred over GJS")
local gjsFallbackApi={
 nowMs=amdApi.nowMs,pluginDir=amdApi.pluginDir,json=amdApi.json,mkdirAll=amdApi.mkdirAll,
 writeFile=amdApi.writeFile,renameFile=amdApi.renameFile,runAsync=amdApi.runAsync,runStream=amdApi.runStream,
 readFile=amdApi.readFile,fileExists=amdApi.fileExists,
 getenv=function(key) if key=="TIDE_SIDEBAR_BACKEND" then return "gjs" end return nil end,
}
local fb=Frontend.new(gjsFallbackApi,"/private-gjs-fb",function()end,function()end)
fb:publish("notes",{ready=true})
check(fb:start(),"GJS fallback still starts when forced")
check(spawned:find("'gjs' '-m'",1,true),"TIDE_SIDEBAR_BACKEND=gjs forces GJS backend")
local firstInstance=g.instance
g:control("hide")
clock=clock+59999;g:pulse()
check(g.started,"child is kept before the idle deadline")
clock=clock+1;g:pulse()
check(not g.started and not g.ready,"idle quit stops the child after the deadline")
local quitWire=encoded[storage["/private-idle/frontend/control.json"]]
check(quitWire and quitWire.data.quit==true and quitWire.instance==firstInstance,"quit packet targets the running instance")
g:pulse()
check(not g.started,"stopped child is not respawned while hidden")
g:control("show","tools")
check(g:ensure(),"show respawns the child")
check(g.instance~=firstInstance,"respawn uses a fresh instance id")
check(g.visible and g.page=="tools","show state survives the respawn")
local showWire=encoded[storage["/private-idle/frontend/control.json"]]
check(showWire and showWire.instance==g.instance and showWire.data.visible==true,"respawned child receives the current show state")
g:control("hide")
local h=Frontend.new(api,"/private-idle-off",function()end,function()end)
h:publish("notes",{ready=true});h.idleExitMs=0;h:start();h:control("hide");clock=clock+600000;h:pulse()
check(h.started,"idle exit 0 keeps the child resident")
-- A pending reload-ui must relaunch, never be double-counted as an idle exit.
local r=Frontend.new(api,"/private-idle-reload",function()end,function()end)
r.publish("notes") ; r:publish("notes",{ready=true}); r.idleExitMs=1000; r:start(); r:control("hide")
clock=clock+2000;r:restart()
check((r.idleExits or 0)==0,"pending reload is not treated as idling out")
clock=clock+600;r:pulse()
check(r.started and r.relaunchAt==nil,"reload relaunches the child")
-- Quick hide/show inside the window resets the idle countdown.
local k=Frontend.new(api,"/private-idle-quick",function()end,function()end)
k.publish("notes",{ready=true});k.idleExitMs=60000;k:start();k:control("hide")
clock=clock+30000;k:control("show");clock=clock+40000;k:pulse()
check(k.started,"show resets the idle countdown")
k:control("hide");clock=clock+60000;k:pulse()
check(not k.started,"hide after the reset still idles out")
f:shutdown()
local before=#received
stream(line({protocol=1,instance=f.instance,action="note-delete",id="note-1"}))
check(#received==before,"unloaded runtime cannot accept late commands")
print("frontend_spec: "..checks.." checks passed")
