# Deliberate differences from OpenCode Desktop

Upstream loses to anything under Keep. Ask before changing an entry.

## Keep

| Area | cubby's behaviour | Where |
| --- | --- | --- |
| Shell | Own sidebar, tabs, panels and layout; upstream's `apps/desktop` is reference only | `src/view.rs`, `src/workspace.rs`, `src/ui.rs` |
| Session organisation | Tags, tag filter and TMT task associations instead of projects and directories | `src/tags.rs`, `src/filter.rs` |
| Keys | herdr-style `Ctrl-a` leader and navigation mode; every cubby action configurable | `src/keymap.rs`, `src/keys.rs`, `src/workspace.rs` |
| In-session find | OpenCode's `opencode-feature-find` with Neovim-style `leader f s`, `/`, `n`, `N`, enter and escape keys | `src/find.rs`, `src/keymap.rs` |
| Removing sessions | Archive by default, delete only when configured | `src/archive.rs`, `src/config.rs` |
| Steps | Per-turn summary line and timeline panel, through `message_footer` | `src/steps.rs` |
| Agent picker | Hidden: `picker_agent_enabled` is `false` | `src/app/hosts.rs` |
| Notifications | `opencode-ui`'s toast stack for failures, plugin toasts and `AppFeedback` calls; no routine confirmations of cubby's own actions, no Alt+T hotkey, no system notifications | `src/toasts.rs` |
| Timeline notices | Hide agent/model switch and session move notices; the server transcript keeps them, but the timeline relies on the step view | `src/notices.rs`, `src/events.rs` |
| Config and state | Plaintext TOML, never sqlite; Home Manager module | `src/config.rs`, `nix/hm-module.nix` |
| Theme | Follows stylix / opencode theme files, including dark or light | `src/theme.rs` |
| Plugin host | A subset of upstream's API plus composer key handling | `src/plugins/` |
| Vim editing | Native modal editing for the composer and review comments | `src/vim.rs`, `src/vim/` |
| Task Review | Native panel reviewing changes across a tmt task's worktrees | `src/review/` |
| Context plugin | Tool-definition browser; markdown and highlighted code in the raw reader; only the `en` locale | `plugins/context/tool_defs.ts`, `plugins/context/raw_modal.js` |
| Slash commands | cubby's own built-in list, then skills as `/<skill>` | `src/suggest.rs`, `src/skills.rs` |
| System prompts | The opencode server built by cubby identifies the harness as Cubby, a soft fork of OpenCode that relies on the OpenCode API | `nix/cubby-prompts.patch`, `nix/opencode.nix` |

## Dropped

Don't port changes to these. Mention one only if it becomes newly attractive.

- Browser pane, office preview, MCP apps, automations, inbox and prompt queue
- Projects, session switcher, multi-window, split panes, tab previews
- Settings UI, updater, installer, tips, diagnostics export
- Web and mobile builds, touch and narrow layouts, WSL and SSH plugins
- Locales other than English

## Declined

Specific upstream changes considered and turned down, with the commit and the reason.

None yet.
