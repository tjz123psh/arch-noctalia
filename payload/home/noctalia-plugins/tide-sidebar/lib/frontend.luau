--!nonstrict
-- One GTK child and private, atomic view snapshots. Data ownership stays in service.luau.
local M = {}
local names={notes=true,timer=true,stopwatch=true,system=true,calc=true,preferences=true,feedback=true,control=true,geometry=true,config=true}
function M.new(api,base,onCommand,onError)
  local self={api=api,dir=base and (base.."/frontend") or nil,started=false,ready=false,dead=false,
    instance=tostring(math.floor(api.nowMs())).."-"..tostring(math.random(100000,999999)),
    latest={},pending={},encoded={},chunks={},serial=0,visible=false,page="notes",reducedMotion=false,
    lastSeen=0,startedAt=0,failed=false,idleExitMs=0,hiddenAt=nil,restartPending=false,
    capable=base~=nil and type(api.runStream)=="function" and type(api.renameFile)=="function"}
  local function errorMessage(message)
    if onError then onError(message) end
  end
  function self:publish(name,value)
    if not names[name] then return false end
    self.latest[name]=value
    if not self.capable then return false end
    local ok,raw=pcall(api.json.encode,value)
    if not ok or type(raw)~="string" then return false end
    if self.encoded[name]==raw then return false end
    self.encoded[name]=raw
    self.pending[name]=value
    return true
  end
  function self:flush()
    if not self.ready or self.dead then return end
    for name,value in pairs(self.pending) do
      local ok,raw=pcall(api.json.encode,{instance=self.instance,data=value})
      if ok and type(raw)=="string" then
        local temporary=self.dir.."/"..name..".pending"
        local target=self.dir.."/"..name..".json"
        if api.writeFile(temporary,raw) and api.renameFile(temporary,target) then self.pending[name]=nil end
      end
    end
  end
  function self:setVisible(value)
    value=value==true
    if value then self.hiddenAt=nil
    elseif self.visible then self.hiddenAt=api.nowMs() end
    self.visible=value
  end
  function self:control(action,page,reduced)
    if page then self.page=page end
    if type(reduced)=="boolean" then self.reducedMotion=reduced end
    if action=="toggle" then self:setVisible(not self.visible)
    elseif action=="show" then self:setVisible(true)
    elseif action=="hide" then self:setVisible(false) end
    self.serial=self.serial+1
    self:publish("control",{serial=self.serial,visible=self.visible,page=self.page,reducedMotion=self.reducedMotion,quit=action=="quit"})
    self:flush()
  end
  function self:receive(line)
    if self.dead or type(line)~="string" or #line>65536 then return end
    local ok,packet=pcall(api.json.decode,line)
    if not ok or type(packet)~="table" or packet.protocol~=1 or packet.instance~=self.instance then return end
    local now=api.nowMs()
    for id,chunk in pairs(self.chunks) do if now-chunk.at>10000 then self.chunks[id]=nil end end
    if packet.chunk then
      local id,part,parts,text=packet.chunk,packet.part,packet.parts,packet.text
      if type(id)~="string" or #id>64 or not id:match("^[%w_-]+$") or type(part)~="number" or type(parts)~="number"
        or part%1~=0 or parts%1~=0 or parts<1 or parts>128 or part<1 or part>parts or type(text)~="string" or #text>40000 then return end
      local chunk=self.chunks[id]
      if not chunk then
        local count=0;for _ in pairs(self.chunks) do count=count+1 end
        if count>=4 then errorMessage("界面请求过多，尚未保存，请重试");return end
        chunk={parts=parts,items={},count=0,bytes=0,at=now};self.chunks[id]=chunk
      end
      if chunk.parts~=parts then self.chunks[id]=nil;return end
      if not chunk.items[part] then chunk.items[part]=text;chunk.count=chunk.count+1;chunk.bytes=chunk.bytes+#text end
      if chunk.bytes>1048576 then self.chunks[id]=nil;errorMessage("界面请求过大，尚未保存");return end
      if chunk.count<parts then return end
      self.chunks[id]=nil
      local joined=table.concat(chunk.items)
      ok,packet=pcall(api.json.decode,joined)
      if not ok or type(packet)~="table" or packet.protocol~=1 or packet.instance~=self.instance then return end
    end
    if type(packet.action)=="string" and #packet.action<80 then
      onCommand(packet)
      self:flush()
    end
  end
  local function gpuEnvArgs()
    local override=type(api.getenv)=="function" and api.getenv("TIDE_SIDEBAR_RENDERER") or nil
    if override and override~="" and override~="auto" then
      if override=="vulkan" then
        local radeonIcd="/usr/share/vulkan/icd.d/radeon_icd.json"
        local mesaEgl="/usr/share/glvnd/egl_vendor.d/50_mesa.json"
        local args={"GSK_RENDERER=vulkan"}
        if type(api.fileExists)=="function" and api.fileExists(radeonIcd) then
          table.insert(args,"VK_DRIVER_FILES="..radeonIcd)
        end
        if type(api.fileExists)=="function" and api.fileExists(mesaEgl) then
          table.insert(args,"__EGL_VENDOR_LIBRARY_FILENAMES="..mesaEgl)
        end
        return args
      end
      return {"GSK_RENDERER="..override}
    end
    local radeonIcd="/usr/share/vulkan/icd.d/radeon_icd.json"
    local mesaEgl="/usr/share/glvnd/egl_vendor.d/50_mesa.json"
    if type(api.readFile)~="function" or type(api.fileExists)~="function" then return {} end
    local vendor=api.readFile("/sys/class/drm/renderD128/device/vendor")
    if type(vendor)=="string" and vendor:find("0x1002",1,true)
      and api.fileExists(radeonIcd) and api.fileExists(mesaEgl) then
      return {
        "GSK_RENDERER=vulkan",
        "VK_DRIVER_FILES="..radeonIcd,
        "__EGL_VENDOR_LIBRARY_FILENAMES="..mesaEgl,
      }
    end
    return {}
  end
  local function useRustBackend()
    local forced=type(api.getenv)=="function" and api.getenv("TIDE_SIDEBAR_BACKEND") or nil
    if forced=="gjs" then return false end
    local bin=api.pluginDir().."/native/bin/tide-sidebar-ui"
    if forced=="rust" then return type(api.fileExists)=="function" and api.fileExists(bin) end
    return type(api.fileExists)=="function" and api.fileExists(bin)
  end
  function self:start()
    if self.started or self.dead or not self.capable then return false end
    if self.restartPending then
      self.restartPending=false
      self.instance=tostring(math.floor(api.nowMs())).."-"..tostring(math.random(100000,999999))
    end
    local rust=useRustBackend()
    if rust then
      if type(api.fileExists)=="function" and not api.fileExists(api.pluginDir().."/native/style.css") then
        self.failed=true;errorMessage("插件文件不完整：native/style.css");return false
      end
    else
      local assets={"main.js","ui.js","palette.js","transport.mjs","style.css","views/home.js","views/notes.js","views/tools.js","views/system.js"}
      for _,name in ipairs(assets) do
        if type(api.fileExists)=="function" and not api.fileExists(api.pluginDir().."/native/"..name) then self.failed=true;errorMessage("插件文件不完整：native/"..name);return false end
      end
    end
    if not api.mkdirAll(self.dir) then errorMessage("无法创建界面私有通信目录");return false end
    self.started=true;self.startedAt=api.nowMs();self.failed=false
    local generation=self.instance
    local accepted=api.runAsync({"chmod","700","--",self.dir},function(result)
      if self.dead or not self.started or self.instance~=generation then return end
      if result.exitCode~=0 then self.started=false;errorMessage("无法保护界面通信目录");return end
      self.ready=true
      self:control(nil,self.page,self.reducedMotion)
      for name,value in pairs(self.latest) do self.pending[name]=value end
      self:flush()
      -- Prefer AMD/Mesa Vulkan when detected to drop the ~9.4 MiB NVIDIA EGL
      -- glvnd preload and cut GL heap overhead while keeping hardware acceleration.
      -- Falls back to the session renderer on other machines or when overridden.
      -- API32 runStream accepts a shell string, unlike runAsync's argv overload.
      -- Every argument is a quoted, owned path/constant; no note/password text enters it.
      local arguments={"env","GDK_BACKEND=wayland","GTK_IM_MODULE=wayland"}
      if not rust then table.insert(arguments,"LD_PRELOAD=/usr/lib/libgtk4-layer-shell.so") end
      for _,item in ipairs(gpuEnvArgs()) do table.insert(arguments,item) end
      if rust then
        table.insert(arguments,api.pluginDir().."/native/bin/tide-sidebar-ui")
      else
        table.insert(arguments,"gjs"); table.insert(arguments,"-m")
        table.insert(arguments,api.pluginDir().."/native/main.js")
      end
      table.insert(arguments,"--bridge-dir"); table.insert(arguments,self.dir)
      table.insert(arguments,"--instance"); table.insert(arguments,self.instance)
      local quoted={"exec"}
      for _,argument in ipairs(arguments) do table.insert(quoted,"'"..tostring(argument):gsub("'","'\\''").."'") end
      local callOK,launched=pcall(api.runStream,table.concat(quoted," "),function(line) self:receive(line) end)
      if not callOK or not launched then self.started=false;self.failed=true;errorMessage(rust and "原生侧栏无法启动，请检查 Rust 前端与 GTK4" or "原生侧栏无法启动，请检查 GJS / GTK4");end
    end,5000)
    if not accepted then self.started=false;errorMessage("无法初始化界面通信目录") end
    return accepted
  end
  function self:ensure()
    local t=api.nowMs()
    if self.started and ((self.lastSeen==0 and t-self.startedAt>15000) or (self.lastSeen>0 and t-self.lastSeen>24000)) then
      -- A stuck child still owns the instance id and D-Bus name. Ask it to quit
      -- and force a fresh instance so the replacement can actually take over.
      self:control("quit")
      self.restartPending=true
      self.started=false;self.failed=true
    end
    if self.failed then self:setVisible(false);self.failed=false end
    if self.started then return true end
    return self:start()
  end
  function self:restart()
    self:control("quit")
    self.relaunchAt=api.nowMs()+600
  end
  -- Hidden long enough: drop the whole GTK child. The backend (notes, timer,
  -- stopwatch, hotspot/window service) keeps running; the next show respawns it.
  function self:idleQuit()
    if not self.started then return false end
    self:control("quit")
    self.started=false;self.ready=false;self.lastSeen=0;self.startedAt=0;self.hiddenAt=nil
    self.restartPending=true
    self.idleExits=(self.idleExits or 0)+1
    return true
  end
  function self:pulse()
    local t=api.nowMs()
    if not self.relaunchAt and self.started and not self.visible and (self.idleExitMs or 0)>0 then
      local since=self.hiddenAt or self.startedAt
      if since>0 and t-since>=self.idleExitMs then self:idleQuit() end
    end
    if self.relaunchAt and t>=self.relaunchAt then
      self.relaunchAt=nil;self.started=false;self.ready=false;self.lastSeen=0
      self.instance=tostring(math.floor(t)).."-"..tostring(math.random(100000,999999))
      -- Do not restore the visibility captured 600ms ago: a show/hide during
      -- the reload is the user's latest intent, and start() publishes it.
      self:start()
    end
  end
  function self:shutdown()
    if self.dead then return end
    if self.started then self:control("quit") end
    self.dead=true;self.started=false
  end
  return self
end
return M
