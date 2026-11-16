# GNOME platform bridge

This GNOME 48 extension is Askoala's production window-control backend for
Fedora 42 Wayland. Package version and D-Bus protocol version are independent.

P1 protocol:

- bus: `io.askoala.Platform.Gnome`;
- object: `/io/askoala/Platform/Gnome`;
- protocol version: 1;
- capabilities: `window-control-v1`, `focus-policy-v1`.

Install a development build:

```bash
extensions/gnome/install-dev
```

GNOME Shell caches extension modules for the session. Log out and back in when
disable/enable does not load the newly installed package version.

After installation, inspect the protocol with:

```bash
extensions/gnome/askoala-gnome --ping
extensions/gnome/askoala-gnome --capabilities
extensions/gnome/askoala-gnome --state
```
