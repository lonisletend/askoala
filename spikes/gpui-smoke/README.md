# GPUI smoke spike

This spike validates GPUI on Fedora 42 GNOME Wayland before the production
workspace architecture is frozen.

Run it from the repository root:

```bash
WAYLAND_DISPLAY=wayland-0 cargo run -p askoala-gpui-smoke
```

Fedora 42 requires the linker name supplied by the development package even
for the Wayland-only GPUI feature set:

```bash
sudo dnf install libxkbcommon-x11-devel
```

Use the following mode to prove whether the compositor advertises the blur
protocol consumed by GPUI:

```bash
WAYLAND_DEBUG=1 cargo run -p askoala-gpui-smoke -- --blurred
```

Run the diagnostics below, focus the window, and type a key within five
seconds. This temporarily replaces the clipboard contents with a probe value
and exits after reporting:

```bash
cargo run -p askoala-gpui-smoke -- \
  --clipboard-probe --exit-after-diagnostics
```

The display report is intentionally delayed until Wayland has delivered the
initial `wl_output` events. The startup callback is too early on GPUI 0.2.2 and
would otherwise incorrectly report zero displays.

The spike validates native Wayland window creation, transparent composition,
rendering, GPU reporting, GPUI's text-input-v3 path, delayed multi-display
diagnostics, and opt-in clipboard read/write. D-Bus window control remains in
the GNOME extension spike so failures remain attributable.
