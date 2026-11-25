# Askoala plugin template

A complete third-party plugin: `wc <text>` counts words and characters, and
"Remember and Copy" keeps a counter in the plugin's private storage.

## Start your own plugin

1. Copy this directory into a new repository.
2. In `Cargo.toml`, switch `askoala-plugin-sdk` to the git dependency.
3. Change `id`, `name` and `entrypoint` in `plugin.toml`, and the package
   name in `Cargo.toml` to match the entrypoint. Each `[[commands]]` entry is
   one command in the launcher (`<plugin id>.<command id>`); `Query::command`
   tells the plugin which one is asked.

## Build, install, use, remove

```sh
./package                                   # dist/word-count-0.1.0.tar.gz
askoala plugin install dist/word-count-0.1.0.tar.gz
askoala --toggle --plugin word-count.count  # or type "wc hello world"
askoala plugin disable word-count
askoala plugin uninstall word-count --purge
```

You can also type the archive path into Askoala's Plugins command
(`plugin ~/…/dist/word-count-0.1.0.tar.gz`) and press Enter on the install
item. Installing shows the requested capabilities and asks for consent;
`--yes` grants them without asking.

## Rules the host enforces

- `plugin.toml` is validated: lowercase `id`, relative `entrypoint`, known
  capabilities, `protocol = 1`.
- Packages may contain only regular files and directories, at most 10 000
  files and 256 MiB; no absolute paths, `..`, links or device files.
- `host/call` fails with `-32001` for capabilities that are not granted.
  The user can revoke a grant at any time; the plugin then restarts.
- stdout carries the protocol only. Write logs to stderr; the host forwards
  them to the journal (`journalctl --user -t askoala --grep word-count`).
