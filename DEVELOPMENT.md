# cubby

A native desktop client for the [opencode](https://github.com/anomalyco/opencode) server, built on
[Rune](https://github.com/anomalyco/rune).

## Why

Day-to-day development here runs through a terminal multiplexer (herdr, previously tmux), an agent
harness and neovim, all configured as plaintext in nixos-cfg. That setup hits limits around proper
desktop features. OpenCode Desktop covers those, but its UI can't be configured the way the rest of
the setup is.

cubby keeps opencode's server and widgets and replaces the shell around them. That shell is
configured in plaintext, uses herdr's keys and workflow, follows the stylix theme, and can be
extended with plugins.

## How it got here

cubby started as a small Rune experiment: a PTY terminal drawn into a Rune grid. When the goal
became an opencode client, the options were weighed:

- **GPUI** (Zed's framework): mature, but it would mean rebuilding opencode's design from scratch.
  It has no story for plugin UI, and Zed's agent and vim code is GPL and tied to Zed's editor.
- **Tauri / a webview**: the only way to import opencode's SolidJS widgets directly, but in
  practice it means forking OpenCode Desktop, keeping its architecture and living with WebKitGTK on
  Linux.
- **Rune**: young, but `rune-kit` and `rune-theme-opencode` are a native port of `@opencode/ui`.
  OpenCode Desktop itself has been rewritten in Rust on Rune, so most of its crates can be used
  directly.

Rune won. The terminal demo was removed so chat could come first. cubby was then rebuilt as a host
for OpenCode Desktop's crates, with cubby's own features layered on top. Terminals came back later
as OpenCode's own terminal tabs.

## Principles

- **Reuse opencode, don't reimplement.** Depend on OpenCode Desktop's crates and follow their
  patterns. Code here is mostly the glue those crates expect a host to provide, plus cubby-only
  features. When opencode moves, bump the pinned revision and fix the glue.
- **Stay close to stock OpenCode.** Don't deviate far from upstream's API or behavior. The patches
  in `nix/` are only for small, additive gaps that stock OpenCode can't express; never move core
  functionality into them. Prefer stock config, plugins or client-side behavior first.
- **Stay close to the Rune team.** Plugin UI goes through `rune-psychoscript`, as in OpenCode
  Desktop, rather than a separate scripting layer of our own.
- **Plaintext config and state.** TOML files, not sqlite.
- **The server is the source of truth.** cubby finds or starts `opencode serve` and keeps
  sessions, archives, credentials and terminals there, so it stays interoperable with OpenCode
  Desktop and the CLI.
- **Fit the existing workflow.** herdr's Ctrl-a leader and keybindings, the stylix
  theme, and vim-style editing.
- **Performance and cross-platform builds** come first. Rune targets macOS, Linux and Windows.

## Architecture

cubby is one binary crate. `App` (`src/app.rs`) holds the whole application state and implements
(mostly in `src/app/hosts.rs`) the host traits that OpenCode's crates are generic over, so their views and logic run against it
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
        ├ opencode-feature-find                            in-session find
        ├ opencode-feature-terminal-surface                  terminal tabs
        ├ opencode-feature-connect / -composer-input        providers, / and @ suggestions
        ├ opencode-feature-dictation                        voice dictation through Hex
        ├ opencode-plugin-runtime + rune-psychoscript       plugins (context panel, user plugins)
        └ cubby-only                                        task review, vim mode, tags and lineage breadcrumbs, steps,
                                                            archive, pairing, keybindings
```

Network work runs on opencode-kit's async runtime. Results come back over channels and wake the UI
through Rune's waker.

## Reused from opencode

Pinned in `Cargo.toml`; bump both together, because OpenCode Desktop pins its own Rune revision:

- **opencode** `anomalyco/opencode` @ `09fb927b6d2ec0baf56c7049d5c442efc4db52d8` (crates under
  `packages/desktop`)
- **rune** `anomalyco/rune` @ `1b03928e806150bd57155a6361e612a6f43629d9`

Beyond the crates, a few assets are copied from OpenCode Desktop at that revision: the context
plugin (`plugins/context/`), which Desktop loads from disk, its plugin type declarations
(`plugins/types/opencode.d.ts`), and the OpenMono fonts (`assets/fonts/`, OFL). The context plugin carries local changes: a tool-definition browser
(`tool_defs.ts`) and markdown / highlighted-code rendering in the raw context reader
(`raw_modal.js`). Re-apply them when bumping the pinned revision. The copied files stay JavaScript so
they can be compared with upstream; cubby's own plugin host script is TypeScript.

The opencode server built by cubby's flake also patches the server's system prompts
(`nix/cubby-prompts.patch`, applied in `nix/opencode.nix`) so the agent is told it is running in
Cubby, a soft fork of OpenCode with small changes that relies on the OpenCode API. Keep these
patches minimal and additive; they are for narrow gaps in stock OpenCode, not core behavior, and
should stay easy to refresh when bumping the pinned revision.

`nix/cubby-default-model.patch`, applied after it, adds `experimental.cubby_default_model` to
OpenCode's config and to `PATCH /api/experimental/config`, and makes the `session.create` tool use
it (see Default model). It carries its own test in `packages/core/test/tool-cross-session.test.ts`.
Refresh it with the other patch.

A second patch, `nix/cubby-session-lookup.patch`, gives every local session
`opencode.session.list`, `search` and `read`, so an agent can find an earlier session the user
refers to and prompt it instead of starting over. They cover all projects, read tags from
`metadata["cubby.tags"]`, and include a test
(`packages/core/test/tool-session-lookup.test.ts`, run with `bun test` there). `search` always
matches titles, tags and directories, but scans only the newest 50,000 messages for text and says
so with `partial`. They replace upstream's `search` and `read` when its `sqlite_fts` flag is on.
`busy` covers only work run by the server answering the call.

## What cubby adds

- **Default model**: `default_model` in `config.toml`, or the Default model section in Settings,
  sets the model new top-level sessions start on: composer drafts, voice requests that start a
  session, and `session.create` calls that name no model. The Settings choice wins over
  `config.toml` and is saved in `~/.local/state/cubby/default_model.toml`; "From cubby's config"
  drops it, and "Automatic" means no default, even if `config.toml` has one. A model named
  explicitly or picked in the composer wins, then the agent's own model, then this default, then
  what would have happened without it. Existing sessions keep their model. A default the server
  doesn't offer raises a notice and is skipped. So that `session.create` can use it, cubby writes
  the value to `experimental.cubby_default_model` in the server's global OpenCode config
  (`~/.config/opencode/opencode.jsonc`) on connect and on change. It never touches `model`, which
  other OpenCode clients read, and does not write to paired remote servers. A server built without
  the patch is left alone and cubby says so; restart it with cubby's build.
- **Shallow sidebar and lineage**: the sidebar is a flat list of top-level sessions, including
  forks as their own entries; subagents are not nested under a parent row. Server lineage
  (`parent` for subagents and `fork_source` for forks) appears above the transcript as clickable
  breadcrumbs from root to the active session. Subagent rows in the timeline are clickable and
  open the child session, whose breadcrumb links back to its parent. Drag the sidebar's inner edge
  to resize it between 136 and 640 pt; the width is remembered in state while the default comes
  from `sidebar_width`. A navigation mode moves through and reorders the flat list with vim keys,
  opens sessions, edits tags, and archives or restores them.
- **Tags**: sessions carry flat descriptive tags (`spike`, `key=value`), kept on the server in each
  session's metadata as `cubby.tags`, the full list (see Tag sync below); `archived` is the server's
  own archive and `voice` marks sessions that voice started or spoke to. The tag picker (`C-a t`) edits tags, and the sidebar can be
  filtered to sessions carrying every selected tag (`C-a b t`). The task picker (`C-a G`) stores
  a per-session TMT task association in `~/.local/state/cubby/tags.toml`. New sessions are
  tagged from their first message, or their first two if the first gives no tags, using the
  predefined tags and a model configured under `[auto_tags]` or the Settings page. Decision
  models answer predicate questions; chat models are asked for a JSON list of matching tags, so
  providers without a decision model still work. Automatic selection prefers a decision model
  from the session's provider, then any decision model, then a chat model. Sessions created
  elsewhere since cubby last ran are queued a few at a time; progress and the model chosen in
  Settings are kept in `~/.local/state/cubby/auto_tags.toml`. Editing a session's tags by hand stops auto-tagging it. Legacy `workspace=`, `parent=`
  and `swept=` entries from older state files are ignored and dropped. `C-a C` starts a new
  session in another directory. `tags.toml` also stores the defined tags and the dragged sidebar width and navigation
  state, so `config.toml` is not rewritten at runtime.
- **Tag sync** (`src/tag_sync.rs`): `tags.toml` holds a copy of every session's tags plus `synced`,
  the list last agreed with the server. A session whose two lists differ has an unsent edit, so
  edits made offline are sent later, even after a restart. Session lists and
  `session.metadata.updated` events only flag sessions that differ; cubby then reads that session,
  merges both sides' additions and removals, and writes back only if needed, keeping other metadata.
  If both sides set the same `key=`, cubby's value wins. Tags saved before syncing are copied to
  sessions without the key, while an empty list on the server means no tags. OpenCode has no
  conditional metadata write, so two writers within the same few milliseconds can still lose one.
  Tags from elsewhere join the defined tags and stop auto-tagging that session, except `voice`.
  Forks start with a copy of their source's tags. Subagents inherit the metadata too, but cubby
  ignores it until a subagent gets a tag its parent lacks. Archived sessions are compared when the
  archived list loads.
- **Tag tool** (`nix/cubby-session-tags.patch`): sessions can call
  `tools.opencode.session.tag({ sessionID?, add?, remove? })` to read or change tags on themselves
  or any other session. `archived` is refused; `voice` is allowed, but cubby puts it back on a
  session whose messages include a voice request. `tools.opencode.session.create` tags the new
  session `voice` when the caller's latest user message is a voice delegation, or came from another
  session while the caller is tagged `voice`; a subagent whose own message is neither follows its
  parent. A typed prompt in a voice session doesn't pass the tag on. Refresh the patch when bumping
  the pinned revision.
- **herdr-style keys**: the Ctrl-a leader, numbered tabs per session (chat plus terminals), and
  renaming. `C-a G` picks the TMT task associated with a session; `C-a S-<number>` opens that
  terminal in the associated task's worktree, falling back to the active session's task worktree,
  then the most recent task for its base. `C-a ?` lists every binding; all of them are configurable
  (see Configuration).
- **Shell commands** (`src/shell.rs`): a message starting with `!` runs in the session's folder
  without going through the agent, on the machine the server runs on. The server picks the shell:
  `shell` in OpenCode's config, else `$SHELL`. It is not a login or interactive shell, so aliases
  from `.zshrc` are missing. The transcript shows the command unfolded, with its output once it
  finishes, and the agent then replies to them; a busy agent reads them at its next step. OpenCode stores the output without
  starting the agent, so cubby moves that inbox item to `queue` and back to `steer`, which does.
  Stop interrupts the agent if it is working, otherwise the command; a stopped command loses its
  output and gets no reply. Quitting cubby leaves the command running, and the agent sees its
  output with the next message. Start with a space to send a message that begins with `!`.
- **Steps**: a per-turn summary line and a timeline of thoughts and tool calls, modelled on pi's
  Roam transcript.
- **Archive**: archiving, not deleting, is the default way to get rid of a session (`C-a h`
  archives or restores it); `C-a H` shows or hides archived sessions inline in the sidebar.
  Removing or deleting takes two presses; after the first, the session's row shows what the
  second will do and its key.
- **Plugins**: OpenCode's plugin contract, with a small cubby extension for composer keys.
- **Vim mode** (`src/vim.rs`): one native engine drives the composer, review comments, question
  answers and modal text fields. Options (`showInsert`, `startInNormal`) stay under the `vim`
  plugin id, and listing `vim` in `disabled_plugins`, or a user plugin with the id `vim`, turns it
  off in the composer, question answers and modal fields.
- **Task Review** (`src/review/`): a native panel that reviews changes across every git
  worktree in the active session's associated or containing tmt task (working tree or branch vs
  the default branch), with
  inline line/range comments, Neovim-style modal keys (`j`/`k`, `gg`/`G`, `v`, `c`, `d`, `gd`,
  `<leader>rc`/`rd`/`rC`/`rr`/`rl`/`rh`, `q`, `Q`, `R`, `<C-o>`/`<M-i>`), optional split layout,
  and structured XML feedback copied to the clipboard. `tab`/`S-tab` view the next or previous
  file, skipping collapsed ones, without changing pane; `<C-w>h`/`<C-w>l` or `<leader>b` switch
  between the sidebar and the diff. The sidebar is one tree of repos, directories and files, where
  `h` collapses (the containing directory when on a file) and `l` expands or opens. Code is
  coloured by Rune's built-in lexers from the file name, one side of a hunk at a time. Git
  and parsing run on a background thread, polled every second while the panel is open. Review
  always fills the window. `task-review` in `disabled_plugins` hides it.
- **Panel toggles**: `C-a d r` (`review`), `C-a d s` (`steps`, also `C-a s`) and `C-a d c`
  (`context`) open a panel for the active session; the same keys close it and return focus to the
  session. `C-a d v` (`voice`) opens or switches to the voice transcript panel in the tool drawer.
  `C-a d d` cycles timeline detail. Closing review mid-comment keeps the draft.
- **Theme**: reads stylix / opencode theme files; dark or light follows the theme.
- **Find in session**: OpenCode's `opencode-feature-find`, with its match highlighting, previews
  and count bar, bound like Neovim search (`/` when not typing in the composer, `n`/`N` for next
  and previous, `enter` to stop editing; `C-a f s` always opens it, matching `<leader>fs` live
  grep). The keys are configurable under `[keys.find]`, and the leader binding is `find`
  (`C-a f s`).
- **Session search**: `C-a f f` opens a palette for searching across sessions by
  title, tags, folder and message text; recent sessions are listed while the field is empty,
  content matches show a snippet, and archived matches restore before opening. `ctrl+h` toggles
  whether archived sessions are searched (`toggle-archived` under `[keys.dialog]`). The action is
  `session-search` under `[keys.leader]`.
- **MCPs**: OpenCode's MCPs dialog (`C-a N`, `mod+;` or `/mcp`) lists the MCP servers for the
  active session's folder with their connection status, toggles them, signs in to OAuth servers,
  signs out stored credentials, and shows or copies connection errors. The shortcuts are the
  `mcp` action under `[keys.leader]` and `[keys.global]`. With a local OpenCode server, cubby loads
  global `mcpServers` and the active MCP profile from `~/.config/cubby/mcp.json`, plus `mcpServers`
  from `.mcp.json` files for the repo the session is working in, following shell `workdir`, `cd`,
  and file-tool paths in the transcript into repos (and their ancestors). Profiles hold their own
  `mcpServers` that add to or override the shared global servers; only the active profile's servers
  are loaded. The dialog separates these Global MCPs from the Local MCPs discovered in the focused
  folder's `.mcp.json` files. The profile bar under the MCP dialog switches profiles by click or the
  `mcp-profile` action under `[keys.dialog]` (default `ctrl+tab`, which cycles); the choice is saved in
  `~/.local/state/cubby/mcp.toml`, falling back to `mcp_profile` in `config.toml`, then the first
  profile. Switching profiles reloads the server's MCP list once the selection settles, after a
  two-second pause or when the dialog closes, so cycling through profiles does not churn servers.
  Repo files override global and profile servers with the same name. `${VAR}` and
  `${VAR:-default}` references expand from the process environment and `.env`/`.env.mcp` files
  along the repo path. Navigating to another repo swaps the resulting servers in the session's
  location and refreshes the MCP list. Changes reload while the session is active; runtime servers
  are re-applied after `location.shutdown` or a server reconnect. Toggling a server off in Cubby
  records a persistent override in `~/.local/state/cubby/mcp.toml`; matching global, profile or
  `.mcp.json` servers stay disabled until toggled back on. Servers that need OAuth sign-in also
  have an off switch beside Sign in, so they can be disabled without authenticating; disabled
  servers show the regular off switch without the sign-in prompt. While Cubby is still discovering
  or syncing the server list, the dialog shows a spinner. A server that fails to connect shows a
  warning indicator with its error as a tooltip; clicking the row or View error expands the error
  view without a pop-up toast.
- **Skills** (`src/skills.rs`): `/<skill>` runs a skill. The `/` menu lists the skills available in
  the session's folder after the commands, repo ones first and marked `Local skill`; whatever follows
  the name is sent with it, and the skill's instructions are attached to the message. A command with
  the same name wins. Skills are defined in layers, the later ones replacing earlier ones of the same
  name: OpenCode's own (including `~/.claude/skills`), `~/.config/cubby/skills/<name>/SKILL.md`, the
  active MCP profile's `~/.config/cubby/profiles/<profile>/skills/<name>/SKILL.md`, then
  `.claude/skills`, `.agents/skills`, `.agent/skills` and `.opencode/skills` in the repo the session is
  working in and its ancestors, nearest last. That repo is found the same way as for `.mcp.json`, so a
  session started above a repo picks up its skills once it works there. The agent can also load any of
  them by itself. Edits are picked up within a second or so. `nix/cubby-client-skills.patch` adds the
  route cubby sends these files to, `PUT /api/experimental/client-skill`, which replaces the location's
  whole set and lasts until the location shuts down. A server built without it still lists and runs the
  skills it finds itself, and cubby says so when others are missing. Paired remote servers only list
  their own. Claude Code's `$ARGUMENTS` placeholder is not substituted. Refresh the patch when bumping
  the pinned revision; its test is in `packages/server/test/skill.test.ts`.
- **Remote pairing** and **provider setup**: OpenCode's own flows, hosted in cubby.
- **Dictation**: OpenCode's own, through a running [Hex](https://anoma.ly/hex/). `C-a m`
  (`dictate` under `[keys.leader]`) toggles it, or talks while held; without Hex the mic is hidden.
- **Voice call**: the phone button or `C-a M` (`voice-call` under `[keys.leader]`) starts a realtime
  voice conversation. The voice model talks with you and only delegates to a coding session
  when you ask for research or an action, or to tell or ask a session something; after a
  delegation it can't send another until you speak again. The first call prompts
  for an OpenAI API key and model; settings are stored privately in
  `~/.local/state/cubby/voice.toml`. The call card provides mute and end controls. The Settings
  button opens a full-page settings view with Voice, Tagging and Default model sections; Tagging chooses the
  tagging provider and model from the models the current OpenCode server offers. Amazon Bedrock's
  Nova Sonic models skip OpenCode: `src/voice_bedrock.rs` opens Bedrock's bidirectional stream with
  the AWS SDK and the usual AWS credentials (environment, `~/.aws` profile, SSO). Settings can pin a
  profile and region, saved under `[aws]` in `voice.toml`. Bedrock API keys don't work for voice.
  Bedrock ends a stream after eight minutes, so cubby moves the call to a new one with its history
  during a pause from six minutes on; a changed voice applies the same way.
- **Voice agent and sessions**: the voice agent is not a session. A call is attached to the open
  session, which is only the default recipient. `src/voice_sessions.rs` gives the agent
  `list_sessions` and `read_session` over every open and archived top-level session, and `delegate`
  takes an optional session name. Spoken names match loosely against titles, folders and tags; an
  unclear name returns choices and sends nothing. Another session keeps its own agent and model.
  Reads say when a reply is older than the latest request or the session is still working.
- **Voice updates**: `src/voice_watch.rs` follows each session voice messaged and, through the
  `sessionOrigin` metadata on prompts, each session those go on to start or message. The agent is
  told when one finishes a turn, fails or needs input, during a pause and with simultaneous news
  combined. News from between calls opens the next call; it is kept in memory, so restarting cubby
  drops it. Typing in an idle session stops following it, and interrupted turns aren't reported.
- **Voice log**: `~/.local/state/cubby/voice_log.jsonl` records calls, tool calls with their
  results, and updates, each with a time. It rotates at 2 MB, keeping one older file; deleting a
  session removes the lines that mention it. Entries in `voice_transcripts.toml` also carry a time.
- **Interrupting a voice call**: `src/voice_audio.rs` cancels the assistant's echo using the exact
  mix it plays, then looks for a voice in what is left. About 60 ms of voice lowers the assistant's
  volume; about 90 ms opens the microphone to the voice service, which first gets the previous
  300 ms so opening words aren't lost. The service confirms the interruption and playback stops;
  otherwise the volume returns and the microphone closes after 800 ms of quiet. Detection is
  stricter for the first two seconds of playback and after an audio device change. OpenAI is also
  told how much of the reply was heard; other services aren't until that is verified with them.
  The Interruptions setting is saved as `barge_in` in `voice.toml`: `auto` (the default), `always`
  keeps the microphone open and suits headphones, and `off` silences it while the assistant
  speaks. `auto` behaves like `off` if echo cancellation is unavailable. The wake word listener
  hears the microphone in every mode, and mute always wins.
- **Audio device recovery**: Bluetooth headsets change profile and sample rate when their
  microphone opens, so `src/voice_audio.rs` reopens a stream with a freshly read format when it is
  interrupted or stops delivering audio, for both calls and wake-word listening. Retries back off.
  A chosen microphone that keeps failing gives way to the system default for 30 seconds or until it
  reconnects. A call or listener only reports an error after the audio stays unavailable.
- **Wake word**: the Wake word button in the Voice panel turns on hands-free calls; it is off by
  default and saved as `wake_word` in `voice.toml`. While it is on, cubby streams the system default
  microphone to a running [Hex](https://anoma.ly/hex/) for local transcription: "hammer" starts a
  voice call for the active session and "anvil" ends any call. "Hammer" is an everyday word, so it
  counts only as a whole sentence in finished text, optionally after a lead-in such as "hey" or
  "okay": "let's hammer out the plan" does nothing, and neither does "hammer, start a call". Both
  words also match common mishearings; forms of "anvil" that are ordinary English, such as "and
  will", end a call only when they are the whole utterance (a lead-in such as "okay" or "thanks" is
  allowed). Cubby follows each pause in the audio it sends Hex with a replay of recent room noise,
  so Hex transcribes a lone word promptly. The voice service's own transcript is also checked, so
  "anvil" ends a call even while the button is off. Both wake-word listening and call audio follow
  the system default input device, switching streams when it changes, such as when Bluetooth earbuds
  connect. The Microphone setting in Voice settings can pick a specific input device instead; it is
  saved as `microphone` (and `microphone_name` for display) in `voice.toml`, applies to both
  wake-word listening and call audio, and falls back to the system default while the chosen device
  is unavailable. During a call Hex hears the call's echo-cancelled audio, so muting also mutes
  "anvil". Turning it off releases the microphone and Hex. Hex runs one such stream at a time, so
  only one cubby can listen.

## Configuration

`~/.config/cubby/config.toml` (or `$CUBBY_CONFIG`); every field is optional. Machine state
(tags, paired servers) lives in TOML under `~/.local/state/cubby/`. User plugins load from
`~/.config/cubby/plugins/<id>/`, and global MCP servers load from `~/.config/cubby/mcp.json` in the
same `{ "mcpServers": { ... } }` shape as `.mcp.json` (including `oauth` with `clientId` and
`callbackPort`), with optional named profiles:

```json
{
  "mcpServers": { "shared": { "url": "https://example.com/mcp" } },
  "profiles": {
    "work": { "mcpServers": { "notion": { "url": "https://mcp.notion.com/mcp" } } },
    "personal": { "mcpServers": {} }
  }
}
```

By default cubby uses OpenCode's managed service when `~/.local/state/opencode/service.json`
names one that answers; it never starts, upgrades or stops that service. Otherwise it reuses its own
server, recorded in `~/.local/state/cubby/opencode.toml`, or starts
`<opencode> serve --hostname 0.0.0.0 --port 0` and saves the loopback address and password there. A lock
file keeps two cubby launches from both starting one. The server runs from cubby's state directory
and outlives cubby. Cubby also records the executable and build fingerprint of the server it
started; if the configured executable has changed since then (for example after upgrading
OpenCode), it stops that server and starts a new one. It never stops the managed service or a
server configured with `server`. If the server in use disappears, cubby waits ten seconds for it
or the managed service to return, then falls back the same way, starting at most three servers in
ten minutes.
On Apple silicon the home-manager module sets `opencode` to a build of the revision cubby's crates
are pinned to, so no separate OpenCode install is needed; other systems use `opencode` on `PATH`
until their hash is added to `nodeModulesHashes` in `flake.nix`. Set `server` (and `password` when needed) to connect to an
existing OpenCode server instead; `opencode` selects the executable used for the local server. OpenCode servers sharing a database do
not share live events, so cubby also refreshes its session list every five seconds to pick up
sessions created through another server, such as the one OpenCode mobile connects to.

Keybindings live under `[keys.<section>]` in the same file, by action id: `global`, `leader`,
`nav`, `dialog`, `picker`, `filter` and `find`. A value is a key spec or a list of alternatives,
in Rune's chord syntax (`"ctrl+a"`, `"mod+shift+r"`, `"escape"`, `"J"` for shift+j); leader keys may be
space-separated sequences (`"b t"`). `"none"` or `[]` unbinds; anything left out keeps its default.
`cubby --print-keys` prints every action with its defaults, and the table itself is
`ACTIONS` in `src/keymap.rs`. Unknown sections or actions and bad specs are skipped, and clashes
within a section are left bound as written; a notice at startup lists the first six until it is
dismissed. A config file that can't be read or parsed also shows a notice, and cubby then runs on
its defaults. `nav` actions work on the flat session list; `picker` binds tag editing, `filter`
binds the sidebar tag filter, and `find` binds the in-session find bar.

```toml
default_model = "amazon-bedrock/us.anthropic.claude-sonnet-5-5#high" # "#variant" is optional

[keys.global]
leader = "ctrl+b"

[keys.leader]
sidebar = "e"

[keys.nav]
down = ["j", "down", "ctrl+n"]

[auto_tags]
enabled = true
model = "openrouter/google/gemini-decision-2" # omit to auto-pick a decision model, then a chat model
threshold = 0.5
```

The flake exports a Home Manager module (`homeModules.default`) that installs cubby and writes this
file. Only `enable` is required; `package = null` skips the install and just writes configuration:

```nix
programs.cubby = {
  enable = true;
  server = "http://192.168.1.10:4096";
  password = "...";
  settings.remove = "delete";
  keys.global.leader = "ctrl+b";
  keys.nav.down = [ "j" "down" "ctrl+n" ];
  mcpServers.grafana = {
    command = "mcp-grafana";
    env.GRAFANA_URL = "https://stats.example.com";
  };
  mcpProfiles.work.mcpServers.notion = {
    type = "http";
    url = "https://mcp.notion.com/mcp";
  };
  mcpProfile = "work";
  skills.release-notes = ./skills/release-notes;
  skillProfiles.work.oncall = ./skills/oncall;
  defaultModel = "amazon-bedrock/us.anthropic.claude-sonnet-5-5";
  dictation = {
    enable = true;
    model = "parakeet_unified_en";
    language = "en";
  };
};
```

`dictation` keeps Hex running and downloads the model; `hex model list` prints the ids. On Linux it
installs Hex through Hex's own Home Manager module. Hex has no Nix package for macOS, so install the
`anomaly-hex` cask there (`homebrew.casks` in nix-darwin); the first launch opens Hex's setup for the
Microphone and Accessibility permissions, and later ones stay in the menu bar.

## Build and test

`nix build` produces the packaged release binary (`nix/cubby.nix`). When bumping the pinned opencode
or Rune revision, update the matching `hash` in `nix/vendor.nix`, and point the `opencode` flake
input at the same revision and the `ghostty` input at the `GHOSTTY_COMMIT` in opencode's `terminal`
crate; the build fails if they disagree.

The package is built in three layers, each reused until its inputs change:

| Layer | Rebuilt when |
| --- | --- |
| Vendored sources (`nix/vendor.nix`) | `Cargo.lock`, a new stdenv from nixpkgs |
| Compiled dependencies (`cubby-deps`) | `Cargo.lock`, `Cargo.toml`, ghostty, a new rustc or stdenv from nixpkgs |
| cubby itself | `src/`, `plugins/`, `assets/` |

Only the last layer is referenced by the installed package, so `nix-collect-garbage` deletes the
other two. Set `programs.cubby.keepBuildCache = true` on machines that build cubby to keep them.

Within the dependency layer, rustc runs through [kache](https://github.com/kunobi-ninja/kache), so a
changed `Cargo.lock` only recompiles the crates it affects. The cache lives outside the store in
`/nix/var/cache/kache` (`compilerCacheDir` in `nix/cubby.nix`) and must be writable by the `nixbld`
group; the kache module in nixos-cfg creates it. Without it the build carries on uncached. Anything
that can write to that directory can change what gets built, and sandboxed builds also need it in
`extra-sandbox-paths`.

`cargo build --release` in the dev shell shares that cache. kache only matches crates read from the
same path, so the shell's `cargo` (`nix/cargo.nix`) points at nix's vendored sources through
`.cargo/vendor.toml` while `Cargo.toml` and `Cargo.lock` match the ones the shell was built from. After
changing either, cargo downloads as usual until direnv reloads. Dev-profile builds share between
worktrees, but not with nix, which only builds the release profile.

Release builds set `lto = "off"`, which skips the thin LTO Cargo otherwise runs within each crate.
That makes cubby's own crate compile about 30% faster for a slightly larger binary.

For development:

```sh
direnv allow      # or: nix develop
cargo build
./target/debug/cubby [--dir PATH] [--session ID]
```

`cubby --version` (or `cubby-version`) prints the Git revision the binary was built from, with
`-dirty` for local builds with tracked changes.

The dev shell provides the toolchain extras the terminal library needs (Zig, and `cctools` on
macOS) and the Linux windowing and GPU libraries. `Cargo.lock` was seeded from OpenCode Desktop's
lockfile so dependency versions match theirs.

Changes are checked with Rune's headless mode, which renders a screenshot or element tree from
built-in scenes (`--scene`) or against the live server (`--live`), with scripted input
(`--script`). `cargo clippy --all-targets` should stay clean.

The application icon is `assets/icon/icon.png`: a 1024×1024 photo crop of a gray jay, color-graded and
masked to the same rounded tile as the previous icon. cubby embeds it and sets it at startup, for the
Dock and app switcher on macOS and the window icon on Linux.

The plugin host (`src/plugins/host.ts`) and cubby's own plugin code are TypeScript. Rune strips the
types when it loads a script, so there is no build step, but `cargo build` does not check them: run
`tsc` as well. cubby's additions to the plugin contract are declared in `plugins/types/cubby.d.ts`.
`enum`, `namespace` and constructor parameter properties are not supported.

## Releasing

1. Set `version` in `Cargo.toml`, run `cargo check` so `Cargo.lock` follows, and merge to `main`.
2. Tag that commit `v<version>` (`v1.2.3` or `v1.2.3-rc.1`) and push the tag.
3. Publish a release for the tag in Gitea, or run the `release` workflow from the Actions tab with the
   tag as `version`, which creates the release if there is none.

The workflow (`.gitea/workflows/release.yaml`) fails unless the tag matches `Cargo.toml`, then builds
the x86_64 Linux package and attaches a tarball and its SHA-256 checksum. Running it again for the same
tag replaces those two files and leaves the title and notes alone. Publishing a saved draft whose tag
already exists does not start it; run it by hand for that.

A Nix-built cubby only runs with its dependencies at their `/nix/store` paths, so the tarball holds
the whole closure as a local binary cache, and installing it needs Nix with flakes enabled:

```sh
sha256sum -c cubby-v1.2.3-x86_64-linux.tar.sha256
tar -xf cubby-v1.2.3-x86_64-linux.tar
cd cubby-v1.2.3-x86_64-linux
sudo nix copy --no-check-sigs --from "file://$PWD/store" "$(cat store-path)"
nix profile install "$(cat store-path)"
```

The closure is unsigned, hence `--no-check-sigs`. There is no build for machines without Nix. Outside
NixOS, Nix's graphics libraries usually cannot find the distribution's GPU drivers, so expect to need a
wrapper such as nixGL; this has not been tried. On NixOS the flake is the simpler way to install.

## Open directions

- Linux and Windows builds have not been run yet.
- ACP backend.
- Fuller plugin host coverage (OpenCode's other contribution types) and a richer vim mode.
- Remembering model choices across restarts, and switching servers without a restart.
