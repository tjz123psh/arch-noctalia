#!/usr/bin/env python3
"""Offline checks only: never toggles a hotspot or opens/closes a real window."""
from pathlib import Path
import json
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
PLUGIN = ROOT / "tide-sidebar"


def run(argv):
    print("+ " + " ".join(map(str, argv)), flush=True)
    try:
        result = subprocess.run(argv, cwd=ROOT, check=False, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    except FileNotFoundError as error:
        print("Missing test tool: " + str(error.filename), file=sys.stderr)
        raise SystemExit(2)
    print(result.stdout, end="", flush=True)
    if result.returncode:
        raise SystemExit(result.returncode)
    return result.stdout


# Channels the service publishes but no view consumes (diagnostics only).
WRITE_ONLY_CHANNELS = {"geometry"}


def check_motion_enums():
    """GTK4 has no SLIDE_RIGHT_LEFT; passing it silently becomes NONE (instant switch)."""
    js = (PLUGIN / "native/main.js").read_text(encoding="utf-8")
    if "Gtk.StackTransitionType.SLIDE_RIGHT_LEFT" in js:
        raise SystemExit("native/main.js uses Gtk.StackTransitionType.SLIDE_RIGHT_LEFT, which does not exist in GTK4")
    if "Gtk.StackTransitionType.SLIDE_LEFT_RIGHT" not in js:
        raise SystemExit("native/main.js lost the (valid) SLIDE_LEFT_RIGHT page transition")
    print("PASS: page transitions use a GTK4 enum that exists")


def check_channel_parity():
    """Every published snapshot channel must be one the native front ends read."""
    lua = (PLUGIN / "lib/frontend.luau").read_text(encoding="utf-8")
    declared = set(re.findall(r"([a-z_]+)=true", re.search(r"local names=\{([^}]*)\}", lua).group(1)))
    js = (PLUGIN / "native/main.js").read_text(encoding="utf-8")
    raw = re.search(r"const channels = \[([^\]]*)\]", js).group(1)
    bridged = {item.strip().strip("'\"") for item in raw.split(",") if item.strip()}
    missing = sorted(declared - bridged - WRITE_ONLY_CHANNELS)
    if missing:
        raise SystemExit("native/main.js never reads published channels: " + ", ".join(missing))
    extra = sorted(bridged - declared)
    if extra:
        raise SystemExit("native/main.js listens to unpublished channels: " + ", ".join(extra))
    for rs_rel in ("ui-rs/src/bridge.rs", "ui-cpui/src/bridge.rs"):
        rs_bridge = PLUGIN / rs_rel
        if rs_bridge.exists():
            rs = rs_bridge.read_text(encoding="utf-8")
            rs_raw = re.search(r"pub const CHANNELS: &\[&str\] = &\[([^\]]*)\];", rs).group(1)
            rs_bridged = {item.strip().strip('"') for item in rs_raw.split(",") if item.strip()}
            rs_missing = sorted(declared - rs_bridged - WRITE_ONLY_CHANNELS)
            rs_extra = sorted(rs_bridged - declared)
            if rs_missing:
                raise SystemExit(rs_rel + " never reads published channels: " + ", ".join(rs_missing))
            if rs_extra:
                raise SystemExit(rs_rel + " listens to unpublished channels: " + ", ".join(rs_extra))
    print("PASS: " + str(len(declared)) + " snapshot channels wired to native front ends")


def check_native_lifecycle():
    """The drawer's close path and control guard are load-bearing; lock them."""
    js = (PLUGIN / "native/main.js").read_text(encoding="utf-8")
    required = {
        "window.set_focus(null)": "hidden surface must drop keyboard focus",
        "Layer.KeyboardMode.NONE": "hidden surface must stop taking keyboard input",
        "window.connect('destroy'": "destroyed toplevel must run shutdown",
        "Number.isFinite(serial)": "non-numeric control serials must be rejected",
        "for (const view of Object.values(views))": "every view timer must stop on shutdown",
        "view?.onHide?.()": "view cleanup must run on shutdown",
        "bytes.length > 16777216": "note channel limit must cover 160 x 64 KiB snapshots",
        "const from = Math.min(Layer.get_margin": "reopening must resume from the current margin",
        "stack.set_visible_child_name(name)": "page switch must use the baseline Stack slide",
        "pageHosts[page] = host": "page hosts must be created in navigation order",
        "set_transition_duration(visible ?": "hidden page switches must not queue a slide",
    }
    missing = [message for token, message in required.items() if token not in js]
    if missing:
        raise SystemExit("native lifecycle contract missing: " + "; ".join(missing))
    if "Number(control.serial)" in js:
        raise SystemExit("native/main.js compares control serials without a finite guard")
    if "drawer = new Gtk.Fixed" in js or "syncShellHeight" in js:
        raise SystemExit("native/main.js reintroduced the Gtk.Fixed drawer")
    # Floating card: the open drawer sits at SHELL_INSET (8px of wallpaper on
    # the left/top/bottom) and the parked state keeps 1px on screen with the
    # shell painted out so no dark line is left behind.
    if "SHELL_INSET = 8" not in js or "DRAWER_OPEN_MARGIN = SHELL_INSET" not in js:
        raise SystemExit("drawer no longer floats with an 8px inset")
    if "return -Math.max(0, appliedWidth - 1);" not in js:
        raise SystemExit("drawer no longer parks one pixel on screen")
    if "timeout_add(GLib.PRIORITY_DEFAULT, 7" not in js:
        raise SystemExit("drawer timer is no longer matched to the 144 Hz output")
    # Icon-only 48px rail: the page header is the label, the rail is the map.
    if "rail.set_size_request(64, -1)" not in js or "UI.icon(glyph, 20)" not in js:
        raise SystemExit("navigation rail drifted from the 64px labelled contract")
    if "nav-label" not in js:
        raise SystemExit("navigation rail lost its text labels")
    css = (PLUGIN / "native/style.css").read_text(encoding="utf-8")
    palette_js = (PLUGIN / "native/palette.js").read_text(encoding="utf-8")
    # The parked sliver must be painted out, otherwise the closed drawer leaves
    # a dark 1px line down the screen edge.
    if "drawer-parked" not in js or ".tide-window.drawer-parked .sidebar-shell" not in css:
        raise SystemExit("closed drawer would leave a dark 1px line on the screen")
    if "background-clip: padding-box" not in css:
        raise SystemExit("drawer must clip its background to the padding box")
    ui = (PLUGIN / "native/ui.js").read_text(encoding="utf-8")
    if "drawerOpen: 620" not in ui or "drawerClose: 560" not in ui:
        raise SystemExit("drawer durations drifted from 620/560")
    perf = json.loads((PLUGIN / "docs/performance-observation.json").read_text(encoding="utf-8"))
    durations = perf.get("motion", {}).get("durations_ms", {})
    if durations.get("drawer_open") != 620 or durations.get("drawer_close") != 560:
        raise SystemExit("performance-observation.json still records old drawer durations")
    print("PASS: drawer lifecycle, focus handoff, destroy cleanup and duration contract")


def check_palette_tokens():
    """style.css must be token-only: a stray hex silently ignores the wallpaper
    palette, and a misspelt @t_* token silently drops the whole declaration."""
    style = (PLUGIN / "native/style.css").read_text(encoding="utf-8")
    palette = (PLUGIN / "native/palette.js").read_text(encoding="utf-8")
    hexes = sorted(set(re.findall(r"#[0-9a-fA-F]{3,8}\b", style)))
    if hexes:
        raise SystemExit("style.css hardcodes colours: " + ", ".join(hexes))
    used = set(re.findall(r"@(t_[a-z0-9_]+)", style))
    defined = set(re.findall(r"\b(t_[a-z0-9_]+):", palette))
    missing = sorted(used - defined)
    if missing:
        raise SystemExit("style.css references undefined palette tokens: " + ", ".join(missing))
    unused = sorted(defined - used)
    if unused:
        raise SystemExit("palette.js defines unused tokens: " + ", ".join(unused))
    # The material must stay glass: the shell, cards and rail paint with the
    # glass tokens, and the reading surfaces keep the higher-opacity one.
    for selector, token in (("background-color: @t_glass;", "shell"),
                            ("background-color: @t_group;", "group plate"),
                            ("background-color: @t_glass_rail;", "rail hover"),
                            ("background-color: @t_glass_read;", "reading surface")):
        if selector not in style:
            raise SystemExit("the " + token + " is no longer painted with " + selector.split(": ")[1])
    print("PASS: " + str(len(used)) + " palette tokens resolve, no hardcoded colours in style.css")

def check_visual_contracts():
    """Cheap contracts for visual behaviour that offscreen GTK cannot query
    (animation delays, focus rings, hit areas). They catch the "docs say it,
    stylesheet disagrees" drift the 2026-11-07 review found."""
    style = (PLUGIN / "native/style.css").read_text(encoding="utf-8")
    required = [
        ("tide-row-in 170ms", "row entrance duration"),
        (".note-row.row-in-2", "note row stagger selector"),
        ("animation-delay: 36ms", "note row stagger delay"),
        (".window-row.row-in-2", "window row stagger selector"),
        (".editor-scroll:focus-within { box-shadow: inset 0 0 0 1px @t_accent_line", "editor focus ring"),
        (".note-menu-action.danger", "danger delete action"),
        ("min-width: 32px; min-height: 32px;", "drag grip hit area"),
    ]
    for needle, label in required:
        if needle not in style:
            raise SystemExit("visual contract missing (" + label + "): " + needle)
    plugin = (PLUGIN / "plugin.toml").read_text(encoding="utf-8")
    service = (PLUGIN / "service.luau").read_text(encoding="utf-8")
    main = (PLUGIN / "native/main.js").read_text(encoding="utf-8")
    if "min = 440" not in plugin or "450,440,640" not in service or "Math.max(440" not in main:
        raise SystemExit("panel width floor is not the measured 440px in plugin.toml/service.luau/main.js")
    if "scale(0.99)" in style:
        raise SystemExit("style.css uses scale(0.99) in keyframes, which leaks ~3 MiB/show in GTK 4.24 GPU renderers")
    print("PASS: row stagger, editor focus ring, danger delete, 32px grip and 440px panel floor")


def check_documentation_links():
    """Relative links (and their anchors) in the repository docs must resolve."""
    broken, checked = [], 0
    for path in [ROOT / "README.md", PLUGIN / "README.md", *sorted((PLUGIN / "docs").glob("*.md"))]:
        for target in re.findall(r"\]\(<?([^)>]+)>?\)", path.read_text(encoding="utf-8")):
            if target.startswith(("http://", "https://")):
                continue
            checked += 1
            file_part, _, anchor = target.partition("#")
            destination = path.parent / (file_part or path.name)
            if not destination.exists():
                broken.append(path.name + " -> " + target)
                continue
            if anchor and destination.suffix == ".md":
                headings = {re.sub(r"^#+\s*", "", line).strip()
                            for line in destination.read_text(encoding="utf-8").splitlines() if line.startswith("#")}
                if anchor not in headings:
                    broken.append(path.name + " -> " + target + " (no such heading)")
    if broken:
        raise SystemExit("Broken documentation links: " + "; ".join(broken))
    print("PASS: " + str(checked) + " documentation links and anchors resolve")

def check_plugin_settings():
    """Declared settings must be complete, translated, and the only keys read."""
    manifest = tomllib.loads((PLUGIN / "plugin.toml").read_text(encoding="utf-8"))
    settings = manifest.get("setting", [])
    if not settings:
        raise SystemExit("plugin.toml declares no settings")
    keys = []
    for entry in settings:
        for field in ("key", "type", "label_key", "default"):
            if field not in entry:
                raise SystemExit("Setting is missing " + field + ": " + repr(entry))
        keys.append(entry["label_key"])
        if "description_key" in entry:
            keys.append(entry["description_key"])
        for option in entry.get("options", []):
            keys.append(option["label_key"])
    for name in ("en.json", "zh-Hans.json"):
        data = json.loads((PLUGIN / "translations" / name).read_text(encoding="utf-8"))
        for key in keys:
            node = data
            for part in key.split("."):
                if not isinstance(node, dict) or part not in node:
                    raise SystemExit(name + " is missing translation " + key)
                node = node[part]
            if not isinstance(node, str) or not node.strip():
                raise SystemExit(name + " has an empty translation for " + key)
    declared = {entry["key"] for entry in settings}
    service = (PLUGIN / "service.luau").read_text(encoding="utf-8")
    used = set(re.findall(r'setting\("([a-z0-9_]+)"', service))
    used |= set(re.findall(r'getConfig\("([a-z0-9_]+)"', service))
    undeclared = sorted(used - declared)
    if undeclared:
        raise SystemExit("service.luau reads undeclared settings: " + ", ".join(undeclared))
    print("PASS: " + str(len(settings)) + " plugin settings, " + str(len(keys)) + " translation keys resolved in en and zh-Hans")


for test in ("notes_spec.lua", "tools_spec.lua", "stopwatch_spec.lua", "service_spec.lua", "frontend_spec.lua", "panel_spec.lua"):
    run(["lua", str(PLUGIN / "tests" / test)])
run([sys.executable, "-B", str(PLUGIN / "tests/system_spec.py"), "-q"])
run(["node", str(PLUGIN / "tests/native_transport_spec.mjs")])
native_env = ["env", "LD_PRELOAD=/usr/lib/libgtk4-layer-shell.so", "GDK_BACKEND=wayland", "G_DEBUG=fatal-warnings"]
run([*native_env, "gjs", "-m", str(PLUGIN / "native/main.js"), "--check"])
for name in ("native_notes_spec.js", "native_tools_spec.js", "native_system_spec.js"):
    run([*native_env, "gjs", "-m", str(PLUGIN / "tests" / name)])
# Palette-only math: no GTK/window, validates dark/light/fallback text contrast.
run(["gjs", "-m", str(PLUGIN / "tests" / "native_palette_spec.js")])
if (PLUGIN / "ui-rs/Cargo.toml").exists():
    run(["cargo", "test", "--manifest-path", str(PLUGIN / "ui-rs/Cargo.toml"), "--offline"])
if (PLUGIN / "ui-cpui/Cargo.toml").exists():
    run(["cargo", "test", "--manifest-path", str(PLUGIN / "ui-cpui/Cargo.toml"), "--offline"])
if (PLUGIN / "native/bin/tide-sidebar-ui").exists():
    run(["env", "GDK_BACKEND=wayland", "G_DEBUG=fatal-warnings",
         "GSK_RENDERER=vulkan",
         "VK_DRIVER_FILES=/usr/share/vulkan/icd.d/radeon_icd.json",
         "__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json",
         str(PLUGIN / "native/bin/tide-sidebar-ui"), "--check"])

sources = ["panel.luau", "service.luau", "widget.luau", "shortcut.luau",
           "lib/notes.luau", "lib/calculator.luau", "lib/countdown.luau",
           "lib/frontend.luau", "lib/stopwatch.luau"]
for name in sources + ["README.md", "open.sh", "translations/en.json", "translations/zh-Hans.json", "docs/sdk-notes.md"]:
    text = (PLUGIN / name).read_text(encoding="utf-8")
    if any(ord(char) < 32 and char not in "\n\r\t" for char in text):
        raise SystemExit("Unexpected control character in " + name)
check_plugin_settings()
check_channel_parity()
check_motion_enums()
check_native_lifecycle()
check_documentation_links()
check_palette_tokens()
check_visual_contracts()
run(["bash", "-n", str(PLUGIN / "open.sh")])
run(["luac", "-p", *[str(PLUGIN / name) for name in sources]])
report = run(["noctalia", "plugins", "lint", str(PLUGIN)])
# Noctalia v5.2.1 can return exit 0 even when author lint reports errors.
summary = re.search(r"(?m)^\s*(\d+) errors?, (\d+) warnings?\s*$", report)
if not summary or int(summary.group(1)):
    raise SystemExit("Noctalia lint did not confirm zero errors")
print("PASS: logic, native GTK construction, callbacks, transport and metadata checks. No user data or visible windows changed.")
