-- Memory-only regression harness for magnifier service + panel adapter.
local servicePath = arg[1] or "magnifier/service.luau"
local panelPath = arg[2] or "magnifier/panel.luau"
local count, assertions = 0, 0
local function check(v, msg) assertions = assertions + 1; assert(v, msg or "assertion failed") end
local function equal(a, b, msg) check(a == b, (msg or "mismatch") .. ": " .. tostring(a) .. " ~= " .. tostring(b)) end

local function harness(cfg)
  local h = {
    now = 1000,
    files = {},
    removed = {},
    streams = {},
    async = {},
    copied = {},
    notified = {},
    state = {},
    watchers = {},
    config = cfg or {
      position_mode = "dodge",
      remember_view = true,
      default_zoom_pct = 200,
      show_pixel_grid = false,
      copy_format = "hex",
    },
    output = "eDP-1",
    closed = 0,
  }
  local function makeNoctalia()
    return {
      nowMs = function() return h.now end,
      getenv = function(k) if k == "XDG_RUNTIME_DIR" then return "/memory/runtime" end end,
      expandPath = function(p) return (p:gsub("^~", "/memory/home")) end,
      pluginDataDir = function() return "/memory/data" end,
      focusedOutputName = function() return h.output end,
      getConfig = function(k) return h.config[k] end,
      tr = function(k, subst)
        if k == "copied" and subst then return "copied:" .. tostring(subst.color) end
        return k
      end,
      mkdirAll = function() return true end,
      readFile = function(p) return h.files[p] end,
      writeFile = function(p, v) h.files[p] = v; return true end,
      removeFile = function(p) h.removed[#h.removed + 1] = p; h.files[p] = nil; return true end,
      setUpdateInterval = function(ms) h.interval = ms end,
      notify = function(title, body) h.notified[#h.notified + 1] = { title = title, body = body } end,
      copyToClipboard = function(txt, mime) h.copied[#h.copied + 1] = { text = txt, mime = mime }; return true end,
      json = {
        encode = function(v)
          return string.format('{"zoom":%.12g,"mode":"%s","grid":%s}', v.zoom, v.mode, tostring(v.grid))
        end,
        decode = function(s)
          local z = s:match('"zoom":([%d.e+-]+)')
          local m = s:match('"mode":"(%a+)"')
          local g = s:match('"grid":(%a+)')
          if not z and not m and not g then return nil end
          return { zoom = tonumber(z), mode = m, grid = (g == "true") }
        end,
      },
      runStream = function(cmd, cb)
        local entry = { cmd = cmd, cb = cb }
        h.streams[#h.streams + 1] = entry
        return true
      end,
      runAsync = function(cmd)
        h.async[#h.async + 1] = cmd
        return true
      end,
      state = {
        set = function(k, v)
          h.state[k] = v
          if h.watchers[k] then h.watchers[k](v) end
        end,
        get = function(k) return h.state[k] end,
        watch = function(k, fn) h.watchers[k] = fn end,
      },
    }
  end
  h.svcEnv = setmetatable({ noctalia = makeNoctalia() }, { __index = _G })
  assert(loadfile(servicePath, "t", h.svcEnv))()
  h.panelEnv = setmetatable({
    noctalia = makeNoctalia(),
    panel = { close = function() h.closed = h.closed + 1 end },
  }, { __index = _G })
  assert(loadfile(panelPath, "t", h.panelEnv))()
  return h
end

local function test(name, fn) fn(); count = count + 1; print("ok " .. count .. " - " .. name) end

test("service toggle starts lens with configured flags and stops cleanly on second toggle", function()
  local h = harness({
    position_mode = "follow",
    remember_view = true,
    default_zoom_pct = 350,
    show_pixel_grid = true,
    copy_format = "rgb",
  })
  h.svcEnv.onIpc("toggle", "")
  equal(#h.streams, 1)
  local cmd = h.streams[1].cmd
  check(cmd:find("--lens", 1, true), "missing --lens")
  check(cmd:find("--zoom 3.500", 1, true), "expected config zoom 3.500: " .. cmd)
  check(cmd:find("--mode 'follow'", 1, true), "expected follow mode: " .. cmd)
  check(cmd:find("--grid", 1, true), "expected --grid: " .. cmd)
  check(cmd:find("--copy-format 'rgb'", 1, true), "expected rgb copy format: " .. cmd)
  check(cmd:find("--output 'eDP-1'", 1, true), "expected focused output: " .. cmd)

  h.streams[1].cb("PID 4242")
  h.files["/memory/runtime/pang-magnifier/lens.pid"] = "4242\n"
  h.svcEnv.onIpc("toggle", "")
  equal(#h.async, 1)
  equal(h.async[1][1], "kill")
  equal(h.async[1][3], "4242")
  equal(h.files["/memory/runtime/pang-magnifier/lens.hb"], nil)
end)

test("stdout COPY and STATE lines copy to clipboard and persist view.json", function()
  local h = harness()
  h.svcEnv.onIpc("open", "")
  local cb = h.streams[1].cb
  cb("PID 5151")
  cb("COPY #93CDF6")
  equal(#h.copied, 1)
  equal(h.copied[1].text, "#93CDF6")
  equal(h.copied[1].mime, "text/plain")
  equal(#h.notified, 1)

  h.now = 2500
  cb("STATE 4.000 1200.5 340.0 1 1")
  local raw = h.files["/memory/data/view.json"]
  check(raw and raw:find('"zoom":4', 1, true), "view.json zoom not saved")
  check(raw:find('"mode":"follow"', 1, true), "view.json mode not saved")
  check(raw:find('"grid":true', 1, true), "view.json grid not saved")

  -- Reopen restores saved state when remember_view is true.
  h.files["/memory/runtime/pang-magnifier/lens.pid"] = nil
  h.svcEnv.onIpc("close", "")
  h.svcEnv.onIpc("open", "")
  equal(#h.streams, 2)
  check(h.streams[2].cmd:find("--zoom 4.000", 1, true), "remember_view did not restore zoom")
end)

test("self-exited child (Esc/click) clears pid file so next toggle reopens immediately", function()
  local h = harness()
  h.svcEnv.onIpc("toggle", "")
  h.streams[1].cb("PID 7777")
  -- Child exited via Esc/click and unlinked its pid file.
  h.files["/memory/runtime/pang-magnifier/lens.pid"] = nil
  h.svcEnv.update()
  h.svcEnv.onIpc("toggle", "")
  equal(#h.streams, 2, "expected immediate reopen after child exit")
end)

test("panel adapter forwards panel-toggle to service and closes itself", function()
  local h = harness()
  h.panelEnv.onOpen("")
  equal(h.closed, 1)
  equal(h.state.command.action, "toggle")
  equal(#h.streams, 1)
end)

test("onExit stops running lens cleanly", function()
  local h = harness()
  h.svcEnv.onIpc("open", "")
  h.streams[1].cb("PID 8888")
  h.files["/memory/runtime/pang-magnifier/lens.pid"] = "8888\n"
  h.svcEnv.onExit(15, "reload")
  equal(#h.async, 1)
  equal(h.async[1][3], "8888")
end)

print(string.format("PASS: magnifier %d scenarios, %d assertions (memory mocks only)", count, assertions))
