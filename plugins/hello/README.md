# Hello plugin

Example external plugin built with `askoala-plugin-sdk`. Copy this directory to
start a new plugin: rename the crate, then update `id`, `name`, `aliases`,
`entrypoint` and `capabilities` in `plugin.toml`.

A plugin directory contains `plugin.toml` and the executable named by
`entrypoint`:

```text
hello/
  plugin.toml
  bin/askoala-hello
```

`packaging/install-dev` builds this plugin and installs it into
`~/.local/share/askoala/plugins/hello/`. During development, point
`ASKOALA_PLUGIN_PATH` at a directory of plugin directories instead.

Rules (`docs/design.md` sections 6.2 and 6.3):

- stdout carries the protocol; log to stderr.
- `query` may call `render` several times; finish with a non-loading status and
  stop when `is_cancelled()` turns true.
- Only capabilities listed in `plugin.toml` are usable; other host calls fail
  with `CAPABILITY_DENIED`.
