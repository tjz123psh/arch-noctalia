--!nonstrict
-- pang/magnifier — 后台服务：管理原生 Wayland 放大镜进程、剪贴板取色与持久化倍率。
-- 切换命令：noctalia msg plugin pang/magnifier:service all toggle

local function shq(s)
  return "'" .. tostring(s):gsub("'", "'\\''") .. "'"
end

local function runtimeDir()
  local rt = noctalia.getenv("XDG_RUNTIME_DIR")
  if type(rt) ~= "string" or rt == "" or rt == "/" or rt:sub(1, 1) ~= "/" then
    rt = "/tmp"
  end
  return rt:gsub("/+$", "") .. "/pang-magnifier"
end

local DIR = runtimeDir()
local HB_PATH = DIR .. "/lens.hb"
local PID_PATH = DIR .. "/lens.pid"
local VIEW_PATH = (noctalia.pluginDataDir() or "/tmp") .. "/view.json"

local lensActive = false
local lensPid = nil
local lastSaveMs = 0
local lastSaved = { zoom = 2.0, mode = "dodge", grid = false }

local function loadView()
  local raw = noctalia.readFile(VIEW_PATH)
  if not raw or raw == "" then return false end
  local dec = noctalia.json.decode(raw)
  if type(dec) ~= "table" then return false end
  local ok = false
  local z = tonumber(dec.zoom)
  if z and z >= 1.0 and z <= 12.0 then
    lastSaved.zoom = z
    ok = true
  end
  if dec.mode == "follow" or dec.mode == "dodge" then
    lastSaved.mode = dec.mode
    ok = true
  end
  if type(dec.grid) == "boolean" then
    lastSaved.grid = dec.grid
    ok = true
  end
  return ok
end

local function saveView(force)
  local now = noctalia.nowMs()
  if not force and now - lastSaveMs < 1000 then return end
  lastSaveMs = now
  local enc = noctalia.json.encode(lastSaved)
  if enc then
    noctalia.writeFile(VIEW_PATH, enc)
  end
end

local function readPid()
  local raw = noctalia.readFile(PID_PATH)
  if not raw then return nil end
  return tonumber(raw:match("(%d+)"))
end

local function isRunning()
  local pid = readPid() or lensPid
  if not pid then
    lensActive = false
    lensPid = nil
    return false
  end
  -- Check both PID file presence and process liveness without touching unrelated PIDs.
  if not readPid() and not lensActive then
    lensPid = nil
    return false
  end
  return lensActive or (readPid() ~= nil)
end

local function stopLens()
  local pid = readPid() or lensPid
  noctalia.removeFile(HB_PATH)
  noctalia.removeFile(PID_PATH)
  lensActive = false
  lensPid = nil
  if pid and pid > 1 then
    noctalia.runAsync({ "kill", "-TERM", tostring(math.floor(pid)) })
  end
  saveView(true)
end

local function handleLine(line)
  if type(line) ~= "string" or line == "" then return end
  local pid = line:match("^PID%s+(%d+)")
  if pid then
    lensPid = tonumber(pid)
    lensActive = true
    return
  end
  local copied = line:match("^COPY%s+(.+)$")
  if copied then
    noctalia.copyToClipboard(copied, "text/plain")
    noctalia.notify(noctalia.tr("magnifier"), noctalia.tr("copied", { color = copied }))
    return
  end
  local z, _cx, _cy, m, g = line:match("^STATE%s+([%d.]+)%s+([%d.-]+)%s+([%d.-]+)%s+(%d+)%s+(%d+)")
  if z then
    local zn = tonumber(z)
    if zn and zn >= 1.0 and zn <= 12.0 then
      lastSaved.zoom = zn
    end
    lastSaved.mode = (tonumber(m) == 1) and "follow" or "dodge"
    lastSaved.grid = (tonumber(g) == 1)
    saveView(false)
  end
end

local function startLens()
  local hasSaved = loadView()
  noctalia.mkdirAll(DIR)
  noctalia.removeFile(PID_PATH)
  noctalia.writeFile(HB_PATH, tostring(math.floor(noctalia.nowMs())))

  local remember = noctalia.getConfig("remember_view") ~= false
  local defaultPct = tonumber(noctalia.getConfig("default_zoom_pct")) or 200
  local zoom = (remember and hasSaved) and lastSaved.zoom or math.max(1.0, math.min(8.0, defaultPct / 100.0))
  local cfgMode = noctalia.getConfig("position_mode")
  local mode = (remember and hasSaved) and lastSaved.mode or ((cfgMode == "follow") and "follow" or "dodge")
  local grid = (remember and hasSaved) and lastSaved.grid or (noctalia.getConfig("show_pixel_grid") == true)
  local copyFmt = (noctalia.getConfig("copy_format") == "rgb") and "rgb" or "hex"

  local bin = noctalia.expandPath("~/bin/cursor-track")
  local out = noctalia.focusedOutputName and noctalia.focusedOutputName() or ""
  local args = {
    shq(bin), "--lens",
    "--zoom", string.format("%.3f", zoom),
    "--mode", shq(mode),
    "--copy-format", shq(copyFmt),
    "--heartbeat", shq(HB_PATH),
    "--pid-file", shq(PID_PATH),
  }
  if grid then
    table.insert(args, "--grid")
  end
  if type(out) == "string" and out ~= "" then
    table.insert(args, "--output")
    table.insert(args, shq(out))
  end

  local cmd = table.concat(args, " ")
  lensActive = true
  noctalia.runStream(cmd, handleLine)
end

local function toggleLens()
  if isRunning() then
    stopLens()
  else
    startLens()
  end
end

function update()
  if not lensActive then return end
  if not readPid() then
    lensActive = false
    lensPid = nil
    noctalia.removeFile(HB_PATH)
    saveView(true)
    return
  end
  noctalia.writeFile(HB_PATH, tostring(math.floor(noctalia.nowMs())))
end

function onConfigChanged()
  -- 新配置会在下一次唤醒放大镜时生效。
end

function onIpc(event, payload)
  if event == "toggle" then
    toggleLens()
  elseif event == "open" or event == "start" then
    if not isRunning() then startLens() end
  elseif event == "close" or event == "stop" then
    if isRunning() then stopLens() end
  elseif event == "mode" then
    if payload == "follow" or payload == "dodge" then
      lastSaved.mode = payload
      saveView(true)
    end
  elseif event == "status" then
    local stateStr = isRunning() and "运行中" or "待机"
    noctalia.notify(noctalia.tr("magnifier"),
      string.format("%s · %.0f%% · %s", stateStr, lastSaved.zoom * 100, lastSaved.mode))
  end
end

function onExit(_signal, _reason)
  if lensActive or readPid() then
    stopLens()
  end
end

noctalia.setUpdateInterval(1500)
noctalia.state.watch("command", function(cmd)
  if type(cmd) ~= "table" then return end
  if cmd.action == "toggle" then toggleLens()
  elseif cmd.action == "open" then if not isRunning() then startLens() end
  elseif cmd.action == "close" then if isRunning() then stopLens() end
  end
end)
