# Vendored crates

## gpui 0.2.2

Copy of the crates.io release with two changes, recorded in
`gpui-askoala.patch`: on Linux Wayland, closing the last window no longer stops
the event loop. Askoala unmaps its launcher window on hide and opens a new one
on show, the lifecycle GTK4 and Qt launchers use on GNOME Wayland
(`docs/research-wayland-launchers.md`, `spikes/remap-spike/README.md`).
`App::quit` still stops the loop.

Second change (2026-11-25): when the Wayland seat re-announces its keyboard
capability, the previous `zwp_text_input_v3` is destroyed before a new one is
created. GPUI leaked it, and the input method then delivered every commit to
each leaked object, so typed characters appeared several times.

`examples/` and the release `Cargo.lock` were removed, and the `[[example]]`
entries dropped from `Cargo.toml`. To upgrade, copy the new release, apply the
patch again and update this file.
