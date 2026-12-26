# wyrda

A native desktop client for the [opencode](https://github.com/anomalyco/opencode) server, built on
[Rune](https://github.com/anomalyco/rune).

## Why

Day-to-day development here runs through a terminal multiplexer (herdr, previously tmux), an agent
harness and neovim, all configured as plaintext in nixos-cfg. That setup hits limits around proper
desktop features. OpenCode Desktop covers those, but its UI can't be configured the way the rest of
the setup is.

wyrda keeps opencode's server and widgets and replaces the shell around them. That shell is
configured in plaintext, uses herdr's keys and workflow, follows the stylix theme, and can be
extended with plugins.

## How it got here

wyrda started as a small Rune experiment: a PTY terminal drawn into a Rune grid. When the goal
became an opencode client, the options were weighed:

- **GPUI** (Zed's framework): mature, but it would mean rebuilding opencode's design from scratch.
  It has no story for plugin UI, and Zed's agent and vim code is GPL and tied to Zed's editor.
- **Tauri / a webview**: the only way to import opencode's SolidJS widgets directly, but in
  practice it means forking OpenCode Desktop, keeping its architecture and living with WebKitGTK on
  Linux.
- **Rune**: young, but `rune-kit` and `rune-theme-opencode` are a native port of `@opencode/ui`.
  OpenCode Desktop itself has been rewritten in Rust on Rune, so most of its crates can be used
  directly.

Rune won. The terminal demo was removed so chat could come first. wyrda was then rebuilt as a host
for OpenCode Desktop's crates, with wyrda's own features layered on top. Terminals came back later
as OpenCode's own terminal tabs.

## Principles

- **Reuse opencode, don't reimplement.** Depend on OpenCode Desktop's crates and follow their
  patterns. Code here is mostly the glue those crates expect a host to provide, plus wyrda-only
  features. When opencode moves, bump the pinned revision and fix the glue.
- **Stay close to the Rune team.** Plugin UI goes through `rune-psychoscript`, as in OpenCode
  Desktop, rather than a separate scripting layer of our own.
- **Plaintext config and state.** TOML files, not sqlite.
- **The server is the source of truth.** wyrda finds or starts `opencode serve` and keeps
  sessions, archives, credentials and terminals there, so it stays interoperable with OpenCode
  Desktop and the CLI.
- **Fit the existing workflow.** herdr's Ctrl-a leader and keybindings, tmt for tasks, the stylix
  theme, and vim-style editing through a plugin.
- **Performance and cross-platform builds** come first. Rune targets macOS, Linux and Windows.

## Architecture

wyrda is one binary crate. `App` (`src/app.rs`) holds the whole application state and implements
the host traits that OpenCode's crates are generic over, so their views and logic run against it
unchanged.

```
             opencode serve  (HTTP + SSE)
                    │
          opencode-kit (client, event stream, pairing)
                    │
      App ─ state + host trait impls, fed by server events
                    │
      view ─ sidebar · tabs · transcript · composer · side panel · dialogs
        ├ session-view, opencode-pickers, opencode-ui      chat, composer, pickers
        ├ opencode-feature-review / -terminal-surface       review panel, terminal tabs
        ├ opencode-feature-connect / -composer-input        providers, / and @ suggestions
        ├ opencode-plugin-runtime + rune-psychoscript       plugins (context panel, vim mode)
        └ wyrda-only                                        workspaces, steps, archive,
                                                            pairing, tmt finder, keybindings
```

Network work runs on opencode-kit's async runtime. Results come back over channels and wake the UI
through Rune's waker.

## Reused from opencode

Pinned in `Cargo.toml`; bump both together, because OpenCode Desktop pins its own Rune revision:

- **opencode** `anomalyco/opencode` @ `d31628b0d7cfbd9cb68dad2ad7cdec9c70736371` (crates under
  `packages/desktop`)
- **rune** `anomalyco/rune` @ `591bc516d500b169855c176a50eab40f38c11dec`

Beyond the crates, a few assets are copied unchanged from OpenCode Desktop at that revision: the
context plugin (`plugins/context/`), which Desktop loads from disk, and the OpenMono fonts
(`assets/fonts/`, OFL).

## What wyrda adds

- **Workspaces**: sessions are grouped by directory in a sidebar tree. A navigation mode lets you
  move through it with the keyboard.
- **herdr-style keys**: the Ctrl-a leader, numbered tabs per session (chat plus terminals), and
  renaming. `C-a ?` lists every binding; the list lives in `src/keys.rs`.
- **Steps**: a per-turn summary line and a timeline of thoughts and tool calls, modelled on pi's
  Roam transcript.
- **Archive**: archiving, not deleting, is the default way to get rid of a session or workspace.
- **tmt finder**: herdr's fzf-driven `tmt pick` / `create` / `close` flows, with tmt's own
  previews.
- **Plugins**: OpenCode's plugin contract, with a small wyrda extension for composer keys, which
  the vim-mode plugin uses.
- **Theme**: reads stylix / opencode theme files; dark or light follows the theme.
- **Remote pairing** and **provider setup**: OpenCode's own flows, hosted in wyrda.

## Configuration

`~/.config/wyrda/config.toml` (or `$WYRDA_CONFIG`); every field is optional. Machine state
(workspaces, paired servers) lives in TOML under `~/.local/state/wyrda/`. User plugins load from
`~/.config/wyrda/plugins/<id>/`.

## Build and test

```sh
direnv allow      # or: nix develop
cargo build
./target/debug/wyrda [--dir PATH] [--session ID]
```

The dev shell provides the toolchain extras the terminal library needs (Zig, and `cctools` on
macOS) and the Linux windowing and GPU libraries. `Cargo.lock` was seeded from OpenCode Desktop's
lockfile so dependency versions match theirs.

Changes are checked with Rune's headless mode, which renders a screenshot or element tree from
built-in scenes (`--scene`) or against the live server (`--live`), with scripted input
(`--script`). `cargo clippy --all-targets` should stay clean.

## Open directions

- Linux and Windows builds have not been run yet.
- ACP backend.
- Fuller plugin host coverage (OpenCode's other contribution types) and a richer vim mode.
- Remembering model choices across restarts, and switching servers without a restart.
