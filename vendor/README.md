# Vendored crates

## gpui 0.2.2

Copy of the crates.io release with one change, recorded in
`gpui-askoala.patch`: on Linux Wayland, closing the last window no longer stops
the event loop. Askoala unmaps its launcher window on hide and opens a new one
on show, the lifecycle GTK4 and Qt launchers use on GNOME Wayland
(`docs/research-wayland-launchers.md`, `spikes/remap-spike/README.md`).
`App::quit` still stops the loop.

`examples/` and the release `Cargo.lock` were removed, and the `[[example]]`
entries dropped from `Cargo.toml`. To upgrade, copy the new release, apply the
patch again and update this file.
