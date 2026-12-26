# wyrda

A native desktop client for the [opencode](https://github.com/anomalyco/opencode) server, built on
[Rune](https://github.com/anomalyco/rune). It exists because OpenCode Desktop works well but can't
be configured the way the rest of the setup (herdr, neovim, stylix, plaintext config in nixos-cfg)
is. wyrda keeps opencode's widgets and server and replaces the shell around them.

This file records what has been built, how it fits together, the decisions behind it, and what is
still open.

## Status

Working, against a live `opencode serve`:

- Chat: OpenCode's own transcript (markdown, reasoning, tool cards, diagrams), composer, send.
- Sessions grouped by workspace (directory) in a sidebar tree; new / archive / restore / delete;
  per-session status dots (green working, orange finished-unseen, ringed orange waiting on permission or question).
- Model, provider, agent and variant pickers, with search.
- Inference provider setup (OpenCode's Connect dialog): sign in, manage accounts, pick starting
  models. OpenRouter and Amazon Bedrock have direct shortcuts.
- `/` command and `@` file mention suggestions.
- Permission prompts and agent questions (the dock).
- Review panel (session diffs) and Context panel (OpenCode's own context plugin).
- Steps panel and per-turn run line, modelled on pi's Roam transcript.
- Terminal tabs per session, using OpenCode's Ghostty-based terminal.
- herdr-style leader keys (Ctrl-a) and a workspace navigation mode.
- JS plugins (OpenCode's plugin contract) with hot reload; a vim-mode plugin.
- Theme from stylix / opencode theme files; dark or light follows the theme, not the OS.
- Remote pairing: show a pairing link and QR for this server, redeem a link to use another.
- Slide animations for the side panel, sidebar and workspace groups.

## Decisions and constraints

These came out of the planning discussion and later feedback. They hold unless revisited.

- **Rune, not GPUI or Tauri.** Rune already has a native port of `@opencode/ui`
  (`rune-kit`, `rune-theme-opencode`), and OpenCode Desktop itself is now a Rust/Rune app, so most
  of its crates can be reused directly. GPUI would mean rebuilding opencode's design with no
  scripting story; Tauri would mean forking the web app and living with WebKitGTK on Linux.
- **Reuse opencode, don't reimplement.** Prefer depending on OpenCode Desktop crates and
  following their patterns. Code in this repo should be the glue those crates expect a host to
  provide, plus wyrda's own features. When opencode moves, bump the pinned revision and fix the
  glue.
- **Stay close to the Rune team.** Plugin UI goes through `rune-psychoscript`, as in OpenCode
  Desktop. No separate scripting layer (Lua etc.) for now.
- **wyrda starts its own server** (`opencode serve --service`) unless one is configured or
  already running.
- **Plaintext config**, not sqlite. User config in `config.toml`; machine state (workspaces,
  paired servers) in small TOML files under the state dir.
- **Chat first.** The original PTY/terminal demo was removed; terminals came back later as
  OpenCode's terminal tabs.
- **Leader is Ctrl-a**, matching herdr.
- **Performance and cross-platform builds** are the priorities. Rune targets macOS, Linux and
  Windows; only macOS has been run so far.

## Architecture

wyrda is one binary crate. `App` (in `src/app.rs`) is the whole application state and implements
the host traits that OpenCode's crates are generic over, so their views and logic run against it
unchanged.

```
             opencode serve  (HTTP + SSE)
                    │
          opencode-kit (Server, stream, pairing)
                    │
src/service.rs ─ finds or starts the server
src/events.rs  ─ SSE → transcripts, session list, busy/unseen state
src/app.rs     ─ App state; implements session-view / composer / picker / kernel host traits
                    │
src/view.rs    ─ layout: sidebar, header, transcript, composer, side drawer, overlays
   ├ session-view           transcript, dock, composer chrome
   ├ opencode-pickers       model / agent / variant pickers
   ├ opencode-feature-review + opencode-code-view   Review panel (src/review.rs)
   ├ opencode-feature-terminal-surface              terminal tabs (src/term.rs)
   ├ opencode-plugin-runtime + rune-psychoscript    plugin panels/dialogs (src/plugins, src/bridge.rs)
   └ wyrda-only: steps, remote, workspaces, archive
```

All network work runs on opencode-kit's async runtime. Results come back over `mpsc` channels and
wake the UI through Rune's waker; `main.rs::poll` drains them each frame.

### Source map

| File | Role |
| --- | --- |
| `src/main.rs` | Entry point, per-frame `poll`, key routing, headless fixture scenes |
| `src/app.rs` | `App` state, connection, catalog fetch, sending prompts, host trait impls |
| `src/events.rs` | Applies server events to transcripts and the session list |
| `src/service.rs` | Finds a running opencode service, or starts one; honours a paired remote |
| `src/config.rs` | `config.toml` schema and the timeline-detail mapping |
| `src/theme.rs` | Loads opencode theme JSON (including stylix's), polls for changes, picks polarity |
| `src/view.rs` | Layout, sidebar tree, header, drawer and sidebar animation, status dots |
| `src/workspace.rs` | Workspaces, leader key handling and timeout, navigation mode, new-workspace prompt |
| `src/term.rs` | Terminal tabs on top of `opencode-feature-terminal-surface` |
| `src/review.rs` | Review panel host |
| `src/dock.rs` | Permission and question dock glue |
| `src/suggest.rs` | `/` and `@` suggestions on `opencode-feature-composer-input`; wyrda slash commands |
| `src/steps.rs` | Roam-style run summary line and Steps timeline panel |
| `src/remote.rs` | Pairing dialog, Servers dialog, paired-server store |
| `src/connect.rs` | Host for `opencode-feature-connect` (provider sign-in and accounts) |
| `src/archive.rs` | Archiving and restoring sessions and workspaces; the archived sidebar list |
| `src/plugins/` | Plugin host: discovery, psychoscript runtime, services, `host.js` shim |
| `src/bridge.rs` | Connects plugin actions/contributions to the app; themed plugin rendering |
| `src/ui.rs` | Small shared helpers: background tasks, list keys, opencode-styled modal |
| `plugins/context/` | OpenCode's context plugin, vendored unchanged (see below) |
| `plugins/vim/` | wyrda's vim-mode plugin |

## What is reused from opencode

Pinned revisions (in `Cargo.toml`):

- **opencode**: `anomalyco/opencode` @ `d31628b0d7cfbd9cb68dad2ad7cdec9c70736371`
- **rune**: `anomalyco/rune` @ `591bc516d500b169855c176a50eab40f38c11dec`

The opencode crates live under `packages/desktop` in that repo. Bump both revisions together:
OpenCode Desktop pins its own Rune revision, and wyrda must match it.

| Crate | Used for |
| --- | --- |
| `opencode-kit` | HTTP client, SSE stream, session/message model, pairing, async runtime |
| `session-view` | Transcript, dock (permissions/questions), timeline detail presets, palette |
| `opencode-ui` | Widgets, dialog/modal chrome, type styles |
| `opencode-pickers` | Model / agent / variant pickers |
| `opencode-feature-connect` | Provider Connect dialog: sign-in methods, accounts, starting models, catalog sync |
| `opencode-feature-composer-input` | Slash command and mention suggestion engine |
| `opencode-feature-review`, `opencode-code-view` | Review panel and diff viewer |
| `opencode-feature-terminal-surface` | Terminal tabs (pulls in the Ghostty VT library) |
| `opencode-kernel` | Host traits (`AppEnv`, `AppFeedback`, `AppOverlays`) |
| `opencode-plugin-runtime`, `opencode-plugin-spec` | Plugin manifest/contract, QR encoding, theme schema |
| `rune`, `rune-kit-core`, `rune-theme-opencode`, `rune-psychoscript`, `rune-knobs` | UI framework, opencode design tokens/icons/fonts, plugin UI scripting, motion tuning |

**Vendored context plugin.** `plugins/context/` is OpenCode Desktop's
`packages/desktop/plugins/context/` at the pinned revision, byte-for-byte, with only the English
locale kept and its `LICENSE` added. No opencode crate embeds it (Desktop loads it from disk), so
wyrda embeds it with `include_str!` in `src/plugins/mod.rs`. To resync after a bump:

```sh
rsync -a --delete --exclude LICENSE --exclude 'locales/*' \
  <opencode>/packages/desktop/plugins/context/ plugins/context/
cp <opencode>/packages/desktop/plugins/context/locales/en.json plugins/context/locales/
```

If a file is added or removed upstream, update the list in `src/plugins/mod.rs`.

**Plugin host.** OpenCode Desktop's plugins call about a dozen host services. `src/plugins/host.js`
and `src/plugins/mod.rs` provide the ones the context plugin needs, following the shapes in
Desktop's `apps/desktop/src/plugin_host`. Three calls are wyrda-only, because OpenCode's contract
has no way to intercept composer keys: `Composer.OnKey`, `Composer.SetMode`, `Composer.Send`.

## wyrda-only features

### Workspaces and leader keys

A workspace is a directory. The sidebar shows every directory that has sessions on the server,
plus pinned ones, minus archived ones. Pinned, open, current and archived workspaces are saved in
`$XDG_STATE_HOME/wyrda/workspaces.toml` (default `~/.local/state/wyrda/`).

Leader is Ctrl-a; it times out after `leader_timeout` seconds (default 1.5).

| Keys | Action |
| --- | --- |
| `C-a c` | New workspace (path prompt with Tab completion) |
| `C-a n` | New session in the current workspace |
| `C-a w` | Toggle workspace navigation mode |
| `C-a 1`…`9`, `0` | Go to tab N of this session; tab 1 is chat, others are terminals (created on demand) |
| `C-a q` | Close the current terminal tab |
| `C-a x` | Archive the current workspace (its sessions are kept on the server) |
| `C-a a` | Toggle the archived list |
| `C-a b` | Toggle the sidebar |
| `C-a s` | Open Steps for the latest turn |
| `C-a d` | Cycle timeline detail preset |
| `C-a p` | Pair a device with this server |
| `C-a o` | Servers (switch, or redeem a pairing link) |
| `C-a i` | Inference providers (Connect dialog) |
| `C-a C-a` | Send a literal Ctrl-a to the focused terminal |
| `Cmd/Ctrl-Shift-R` | Toggle the Review panel |

Navigation mode: `j`/`k` move, `g`/`G` top/bottom, `h` collapses a workspace, `l` expands it or
opens a session, Enter/`o` opens and leaves, `n` new session in the workspace under the cursor,
`d d` removes a session (archives it by default, see `remove`), `D D` deletes a session
permanently, `x` archives a workspace, `a` toggles the archived list, `c` new workspace, `q`/Esc
leaves. In the archived list: `u` restores, Enter/`o`/`l` opens a session read-only, `D D`
deletes permanently, `a` goes back.

Terminal tabs are created on the server with the tab number as their title, so `C-a 2` finds the
same shell after a restart.

### Steps (Roam-style transcript)

Modelled on pi's Roam (`apps/roam/plugins/transcript`): each finished turn gets one summary line,
e.g. "Ran 4 commands, read 3 files · 12 steps · 40s · 1 failed". Clicking it, or `C-a s`, opens a
Steps tab in the side panel with a timeline of thoughts, notes and tool calls; each row expands to
its input and output. It plugs into `session-view` through the `TimelineHost::message_footer`
hook, so the transcript itself is unchanged. Tool durations are estimated (start of the next
step minus this one's start), because opencode only records a start time for tools.

### Remote pairing

Same flow as OpenCode Desktop / `opencode pair`, using `opencode-kit::pairing`.

- `C-a p` or `/pair`: asks the server for a one-time code (`POST /api/pair`) and shows links for
  each address in `/api/info` (tunnel first), a localhost link, Copy buttons, a QR code and a
  countdown.
- `C-a o` or `/servers`: lists this machine and paired servers. Paste a pairing link and press
  Enter to redeem it; the server is saved and wyrda restarts against it. Ctrl-d forgets a server.
  A remote server's name shows in the header; click it to open Servers.
- Paired servers and their tokens are in `$XDG_STATE_HOME/wyrda/servers.toml`, mode 0600.

### Inference providers

Provider setup is OpenCode Desktop's own Connect dialog (`opencode-feature-connect`), hosted by
`src/connect.rs`. The server describes each provider's sign-in methods, so the dialog shows
whatever the server supports:

- **OpenRouter**: API key (or `OPENROUTER_API_KEY` in the server's environment).
- **Amazon Bedrock**: an AWS profile (SSO or named, chosen from `~/.aws/config` on the server
  machine) or a Bedrock API key (or `AWS_BEARER_TOKEN_BEDROCK`).

Credentials are stored by the opencode server, not by wyrda. Open the dialog with `C-a i`,
`/connect`, or the `+` beside the model picker's search. Each id in the `providers` config list
also gets a direct command, `/connect-<id>` (by default `/connect-openrouter` and
`/connect-amazon-bedrock`), which opens that provider's sign-in or its accounts if already
connected. In the list, type to filter and use Down/Up then Enter, as in OpenCode.

The provider catalog is read when wyrda connects and again for the current folder when the
dialog opens; after a sign-in, wyrda reloads its model list so new models show in the picker.

### Archive

Archiving is the default way to get rid of a session or workspace; deleting is still there but
always asks twice.

- **Sessions** are archived on the server (`PATCH /api/session/:id {archived}` via
  opencode-kit's `Write::Archive` / `Write::Unarchive`), the same mechanism OpenCode Desktop
  uses, so both apps agree. The archived list is `GET /api/session?archived=true`, fetched when
  the list is shown and again when an archive, unarchive or delete event arrives.
- **Workspaces** are archived in wyrda only (`archived` in `workspaces.toml`; the older `hidden`
  key is still read). Their sessions stay live on the server and come back with the workspace.
  Restoring an archived session whose workspace is archived restores the workspace too.
- The sidebar's **Archived** toggle (also `C-a a`, `/archived`, `a` in navigation mode) swaps the
  workspace tree for archived workspaces and archived sessions grouped by directory, each with
  Restore and (sessions only) Delete.
- Session rows show an archive button; with `remove = "delete"` in config they show the old
  delete button instead and `d d` deletes. `/archive` archives the open session.

### Theme

wyrda reads opencode theme JSON from the usual opencode theme directories, including the one
stylix writes (`~/.config/opencode/themes`), and polls for changes every 2 s. With
`appearance = "theme"` (the default) it picks dark or light from the theme's background, so a
stylix dark theme stays dark when macOS is in light mode. Plugin panels render with the same
polarity.

## Configuration

`$WYRDA_CONFIG`, else `$XDG_CONFIG_HOME/wyrda/config.toml`, else `~/.config/wyrda/config.toml`.
Every field is optional:

```toml
server = "http://127.0.0.1:4096"   # connect here instead of finding/starting a local service
password = "..."                    # basic-auth password for `server`
opencode = "opencode"               # binary used to start the service
directory = "~/src/project"         # initial workspace (else --dir, else cwd)
appearance = "theme"                # theme | system | dark | light
theme = "stylix"                    # theme id; default is the stylix/opencode theme if present
sidebar_width = 260
panel_width = 640
zoom = 1.0
reduced_motion = false
leader_timeout = 1.5
remove = "archive"                  # archive | delete: what the row button and `d d` do
providers = ["openrouter", "amazon-bedrock"]   # providers with a /connect-<id> shortcut
detail = "compact"                  # everything | detailed | compact | quiet | text-only
disabled_plugins = []

[timeline]                          # per-category overrides of `detail`
shell = "separate+open"             # shell edit thinking subagents notices tools commentary
thinking = "hidden"                 # separate | grouped | hidden, optional "+open"

[plugins.vim]                       # per-plugin settings, passed to the plugin
```

Plugins load from `~/.config/wyrda/plugins/<id>/` (a `plugin.toml` plus an entry script) and the
bundled ones. To use the vim plugin, link `plugins/vim` to `~/.config/wyrda/plugins/vim`.

## Build, run, test

```sh
direnv allow           # or: nix develop
cargo build
./target/debug/wyrda [--dir PATH] [--session ID]
```

Notes:

- The dev shell provides Zig and (on macOS) `cctools`, which the Ghostty VT build needs, plus the
  Linux windowing/GPU libraries. The built Ghostty library is cached in `~/.cache/seer/ghostty-vt`.
- `Cargo.lock` was seeded from OpenCode Desktop's lockfile so transitive versions match theirs;
  without that one of their crates failed to compile. Keep it when bumping, or reseed it.
- `.cargo/config.toml` uses the git CLI for fetches. The first fetch of the opencode monorepo is
  large and slow.
- `target/` grows quickly (tens of GB) with repeated clippy/debug builds; `cargo clean -p wyrda`
  reclaims most of it without rebuilding dependencies.

### Headless checks

Rune can run the app headless and dump a screenshot or the element tree. This is how changes have
been verified.

```sh
./target/debug/wyrda --scene fixture --snap out.png --size 1300x760 --scale 1
./target/debug/wyrda --live [--session ID] [--panel review|context] [--theme light|dark] \
  --script keys.json --at 25 --snap out.png --size 1300x760 --scale 1
./target/debug/wyrda --live --tree out.json --at 25
```

- `--scene` uses built-in fixtures (`fixture`, `status`, `empty`, `permission`,
  `permission-menu`) with no server. `--live` connects to the real server.
- `--script` replays input: `{"t": 20, "type": "key", "name": "a", "ctrl": true}`,
  `{"t": 20.1, "type": "type", "text": "c"}`, `{"t": 21, "type": "tap", "key": "<element key>"}`.
- Live runs take up to ~20 s to connect; snapshot after that. Scripted typing is progressive, so
  leave a few seconds before a following Enter.
- Don't script Enter in the composer: that sends a real prompt. Delete scratch sessions and
  terminals afterwards.

`cargo clippy --all-targets` is clean and should stay that way.

## Known gaps and untested areas

Untested:

- Linux and Windows builds and runs (the flake only evaluates on Linux so far).
- Real-window use for most recent features: animation feel, clicking terminal tabs, plugin hot
  reload, the context plugin's raw-data dialog.
- Sending a prompt end to end from wyrda.
- Status dots during a real agent run; Steps updating live.
- Redeeming a real pairing link and working against a remote server; server switching/restart.
- Whether a removed workspace stays removed after restart.

Gaps:

- Plugin host: image service is a stub; plugin popovers and most contribution types other than
  panels, dialogs and commands are ignored; plugin text is English only.
- Vim plugin: no text objects, `.` repeat, `/` search, named registers or visual-block; the
  normal-mode cursor is a one-character selection.
- No workspace rename. Workspaces can be archived but not deleted (deleting would mean deleting
  every session in them).
- The archived list shows at most 200 sessions.
- ACP backend not started.
- Provider sign-in has only been exercised up to choosing a method; no credential has been
  added or removed through wyrda. Bedrock's region isn't part of the Connect flow; set it in
  opencode's provider config or `AWS_REGION`.
- Model picks aren't persisted across restarts, so the default model follows the server's
  provider order.
- Switching servers restarts the process rather than reconnecting in place.
