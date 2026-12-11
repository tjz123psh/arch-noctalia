--!nonstrict
-- 兼容转接入口：旧版 panel-toggle pang/magnifier:panel 转发给原生后台服务后立即收起面板。
function onOpen(_context)
  noctalia.state.set("command", { action = "toggle", ts = noctalia.nowMs() })
  panel.close()
end

function onIpc(event, _payload)
  if event == "close" then
    noctalia.state.set("command", { action = "close", ts = noctalia.nowMs() })
  elseif event == "open" then
    noctalia.state.set("command", { action = "open", ts = noctalia.nowMs() })
  elseif event == "toggle" then
    noctalia.state.set("command", { action = "toggle", ts = noctalia.nowMs() })
  end
end
