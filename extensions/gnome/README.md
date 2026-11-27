# GNOME platform bridge

Optional GNOME 48 extension for Askoala on Fedora 42 Wayland. The daemon works
without it; the window lifecycle never goes through the extension. Package
version and D-Bus protocol version are independent.

Protocol 2:

- bus and interface: `com.lonestack.askoala.Platform.Gnome`;
- object: `/com/lonestack/askoala/Platform/Gnome`;
- `launcher-supervisor-v1`: `EnsureLauncher()`, `GetLauncherState(app_id)`.
  The extension spawns the daemon through `Meta.WaylandClient`, the only way
  GNOME lets a window be hidden from the Dock, Alt+Tab and the overview, and
  marks each new daemon window once at creation;
- `window-style-v1`: `ConfigureWindows(app_id, blur)` centers new windows on
  the current monitor (`blur` is ignored; windows use solid rounded panels
  with drop shadows);
- `window-position-v1`: `SetWindowPosition(percent)` sets the vertical
  placement percentage (`0` top, `30` default, `50` center).

The extension never shows, hides or minimizes the window: Mutter refuses to
minimize skip-taskbar windows, and toggling list state per hide crashed
gnome-shell in package version 4.

Install a development build, then log out and back in:

```bash
extensions/gnome/install-dev
```

Inspect it with:

```bash
extensions/gnome/askoala-gnome --capabilities
extensions/gnome/askoala-gnome --launcher-state
journalctl --user -t askoala -f
```
