# GNOME Shell platform bridge spike

This GNOME 48-only extension validates the privileged desktop operations that
a normal Wayland client cannot perform:

- find the GPUI window by Wayland app ID;
- toggle, center, minimize, restore, and activate the window without Shell's
  minimize/unminimize animation;
- hide the launcher by default when focus moves to another window;
- apply `Shell.BlurEffect` in background mode;
- observe clipboard owner changes;
- restore the previous window and inject Shift+Insert.

The interface is deliberately marked P0 and is not a stable product API.

## Local validation

Package and install without modifying the source directory:

```bash
cd spikes/gnome-extension
gnome-extensions pack --force
gnome-extensions install --force askoala-p0@askoala.io.shell-extension.zip
gnome-extensions enable askoala-p0@askoala.io
```

On a Wayland session, a newly installed extension may require logging out and
back in. Once active, verify the bridge with:

```bash
gdbus call --session \
  --dest io.askoala.Platform.P0 \
  --object-path /io/askoala/Platform/P0 \
  --method io.askoala.Platform.P0.Ping
```

With the GPUI smoke window running, exercise the same command surface intended
for a GNOME custom shortcut:

```bash
./askoala-p0 --toggle
./askoala-p0 --show
./askoala-p0 --hide
./askoala-p0 --auto-hide
./askoala-p0 --no-auto-hide
./askoala-p0 --blur
./askoala-p0 --no-blur
./askoala-p0 --paste 'P0 paste probe'
```

Disable and remove the spike after validation:

```bash
gnome-extensions disable askoala-p0@askoala.io
gnome-extensions uninstall askoala-p0@askoala.io
```
