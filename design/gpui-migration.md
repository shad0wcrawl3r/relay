# Relay on GPUI: migration plan

Status: 2026-12-11. These are decided:

- Wails3 → GPUI, fully native.
- Windows is third-class.
- Plain GPUI with Relay's own components (§3).
- The Go core runs as a process for now, with a single language later (§4).
- **New code is Rust** (decided 2026-12-12). Go is called, not extended: its
  existing services and tests stay until they're ported, and nothing new is
  written in Go (`uiprefs.go` was the last).

§7 lists what is still open.

## 1. Why

- **Performance.** The terminal is slow to start and glitches while scrolling.
  The app is slow to start.
- **Webview quirks.** Each platform has a different engine (WKWebView,
  WebKitGTK, WebView2).
- PR #88 fixes the worst webview costs, but the ceiling stays the webview's.

## 2. What the spike showed (`native/`, branch `spike/gpui`)

| Check | Result |
| --- | --- |
| Launch → first frame (release, M-series Mac) | 106–123 ms over 5 runs. This includes compiling Metal shaders at launch (`runtime_shaders`), which a build with full Xcode avoids. |
| Launch → shell prompt drawn | 140–176 ms |
| Memory once idle | 109 MB RSS, in one process with no WebContent helper |
| Binary | 15 MB (release, not stripped) |
| Terminal | Built on `alacritty_terminal`: your real zsh prompt, truecolor and 256 colours, Nerd Font icons through a bundled fallback font, every glyph forced onto the cell grid, scrollback, resize, ⌘V with bracketed paste. |
| Plane item | Plane's TipTap HTML is drawn natively: headings, marks, links (http/https only), mentions, nested lists, checklists with clickable boxes, code, quotes, image placeholders. |
| App behaviour | Standard title bar. ⌘Q needs a 1 s hold or a second press. ⌘W closes the window. |

A probe on gpui-kit, a third-party component library, showed its markdown
editor would cover the Dev.to editor. We chose not to depend on it (§3).
Plane descriptions use Relay's own renderer (`native/src/html.rs`) in any case.

### Step 1 progress (2026-12-11)

- **`relay-core` runs.** Build it with `go build -tags core`; see `core.go`,
  `internal/rpc` and `host.go`.
  - The UI starts it with a socketpair on fd 3.
  - Requests, replies and events are newline-delimited JSON. Service methods
    are called by name, as with the Wails bindings.
  - The handshake (`Core.Methods`) answers in about 100 ms and lists 140
    methods.
  - Plugins keep gRPC as `plugins.md` specifies. The UI link is first-party
    and ships with the core, so it doesn't need a versioned protocol.
- **The spike's Plane view is live.**
  - Items come from `PlaneService.Snapshot` and update from `plane:snapshot`
    events.
  - Opening an item calls `Detail`, and its description is drawn natively.
  - Checklist ticks go through `SetTask`.
  - Without `relay-core` the view falls back to the fixture.
- **Problem: opening an item during the first sync is slow.** `Detail` took
  37 s in one test.
  - The launch sync uses up Plane's per-minute API allowance, so `Detail`
    waits out the 429 retries.
  - The Wails app has the same problem.
  - Fix before step 4: give user-initiated calls priority over the
    background sync, or pace the sync.

### Step 2 progress (2026-12-12)

- **Frame and routes.** The sidebar matches `Sidebar.tsx`: Attention with its
  count, Timeline, the Plane projects (glyph colours, open counts, lock state),
  Write, Run, Settings and the sync line. ⌘\ folds it to an icon rail.
  Attention and each project list their items and open them in the native
  drawer; views not ported yet say which step brings them.
- **Shortcuts.** ⌘\, ⌘, (Settings), ⌘R (sync, through `PlaneService.SyncNow`),
  and when not typing E/B/L/T, G A and 1…9, as `lib/shortcuts.ts`.
- **Toasts and the inbox** (`native/src/toast.rs`): errors stay in an in-memory
  inbox unless the caller says not to, as `Toaster.tsx`; a checklist failure
  isn't kept because it names the item.
- **Tokens** live in `native/src/theme.rs`. Icons are Nerd Font glyphs from the
  bundled symbols font for now, drawn through a font fallback (naming it as the
  family draws nothing); a test checks each one is in the font.
- **The Plane rate limit** behind the 37 s `Detail` is fixed in Go (PR #82):
  the sync keeps under Plane's limit and leaves room for calls the user waits on.
- **Text input and ⌘K** (`native/src/ui/input.rs`, `palette.rs`): the input is
  adapted from GPUI's example (IME, selection, clipboard). ⌘K matches
  `Capture.tsx`: typed text becomes an item in the capture project
  (`PlaneService.Create`, Tab for another project), views and commands below.
  Single-key navigation only fires when the frame itself has focus.
- **⌘? sheet** (`shortcuts.rs`) lists only keys the native app handles.
- **Remembered view and sidebar** (`uiprefs.go`, `native/src/prefs.rs`):
  relay-core's `PrefsService` keeps them vault-encrypted in `ui-prefs.json`,
  IDs only; Go never stores a private project's board.
- **Settings** (`native/src/settings.rs`) through `SettingsService.Get`/`Save`:
  sync interval, agent, lock timeout, shell and tmux keys, with the Plane
  connection and storage paths shown. Sign-ins, keys, AI, privacy picks and
  logs stay in the Relay app until their dialogs and flows move.
- Step 2 is done apart from those Settings sections, which move with the views
  they belong to.
- **CI:** `build.yml` skips PRs from `spike/gpui`; run Build by hand. Remove
  that condition when the branch is ready to merge.

### Step 3 progress (2026-12-12)

- **`relay-term-host`** (`native/crates/term-host`, wire format in
  `crates/term-proto`): owns each shell and PTY plus a headless terminal, so a
  UI that attaches gets a snapshot (scrollback, screen, cursor, modes, title)
  then live output with nothing lost or repeated. Ported from `internal/term`.
  - Socket 0600 in a 0700 directory (`<app dir>/term`, or `$XDG_RUNTIME_DIR`
    on Linux), peer UID checked, one host per user (flock).
  - Exits on Shutdown (the user quits Relay) or after 30 s with no UI and no
    live shell.
  - Tests run the real binary: a session outlives its UI and reattaches with
    its screen, Kill, Shutdown, version refusal, socket permissions; the
    snapshot round-trips through a fresh terminal.
- **The UI** starts the host when it isn't running, reattaches to a live
  shell (after a crash) or makes one, and shuts the host down on quit. Checked
  by force-killing the UI: the shell kept its half-typed line and the new UI
  carried on.
- **Sessions sidebar** (`native/src/sessions.rs`, 248px as in the design):
  every session with a status dot, idle / running / done / exit N, and the
  running process; click to show one, × or ⌘W to close (hung up and hidden,
  removed once it exits), + or ⌘T for a new one, ⌘⇧] / ⌘⇧[ to step through
  them; ⌘⇧W closes the window. A shell that exits by itself is removed too,
  unless Settings → Terminal → "Close a session when its shell exits"
  (`[terminal] CLOSE_ON_EXIT`, on by default) is off. A shell that crashes
  (ended by a signal) is always kept with its output, marked "crashed" with
  the signal; Enter restarts it, ⌘W closes it. When the shown session goes,
  the pane moves to the nearest live one, or shows "No sessions" when none
  is left (a new shell starts only at launch).
- **Sessions, tabs, panes, as tmux** (`native/src/workspace.rs`, layout tree
  in `layout.rs`, decided 2026-12-12): the sidebar lists sessions; each
  session is a set of tabs (tags in its sidebar row); each tab a tree of split panes,
  each pane one host shell. A session has a working directory, and every tab
  and pane it opens starts there. It changes from ⌘K (type a path, "Choose
  the session's folder…", or "this pane's folder"), or by itself while the
  session has one tab: it follows that tab's focused shell, so `cd`, then ⌘T.
  Sessions are named after their folder. ⌘N new session, ⌘⌥↓/↑ sessions,
  ⌘T tab, ⌘D / ⌘⇧D split, ⌘W pane, ⌘] / ⌘[ panes, ⌘⇧] / ⌘⇧[ tabs.
  The terminal is styled after Rex (`theme::win`): sidebars and the tab bar sit
  on one window colour with no dividers, panes are slightly lighter cards
  (radius 12, gap 8) whose edge brightens when focused, and the selected
  session is a pill. There's no tab bar: a session's tabs are tags in its
  sidebar row (the current one brighter, the pane count beside it, + for a
  new tab). A pane's header shows its glyph, process and
  folder; split and close show on the focused or hovered pane. The host reports each shell's cwd and
  keeps the UI's layout in memory (protocol v2), so a UI crash comes back to
  the same sessions, tabs and splits. `RELAY_SPIKE_SPLITS=1` splits at launch; `=tabs` also opens a second tab and session.
- **Still to do in step 3:** dragging gutters to resize, zoom, Warp-style blocks, the tmux keymap (`tmuxconf.go` to port), the
  shell picker.

## 3. UI toolkit: plain GPUI, our own components

Decided 2026-12-11. Relay uses crates.io `gpui` only, with no third-party
component kit. We are then not tied to another project's pinned GPUI snapshot.

GPUI already provides:

- layout and styling;
- text shaping;
- `uniform_list` and `list` (virtualised);
- `anchored` and `deferred` (popovers and menus);
- focus, actions and key bindings;
- drag and drop.

Relay writes its own small kit in `native/src/ui/`, styled with the
`design/README.md` tokens:

- button, checkbox, switch, badge, tooltip;
- single-line text input;
- select and menu;
- dialog;
- toast;
- command palette;
- resizable split.

**The large piece is the markdown editor (step 5).** It needs:

- a rope buffer;
- selections and undo;
- IME;
- soft wrap;
- tree-sitter highlighting.

It gets its own step and tests.

## 4. Architecture: Go stays, as a core process

```
┌──────────────── Relay.app ────────────────┐
│ relay (Rust, GPUI)  ── gRPC, Unix socket ──│── relay-core (Go)
│  views, terminal renderer, theme           │   plane, devto, buffer, ai,
│                                            │   vault, keychain, unlock,
│                                            │   term sessions (PTYs), logs
└────────────────────────────────────────────┘
```

Decided 2026-12-11: **keep the Go backend for now, as a child process.** The
long-term goal is one language, so Go is ported to Rust later, package by
package, behind the same RPC surface. The UI
talks to it over the same transport `design/plugins.md` already fixes for
plugins: gRPC over a 0600 Unix socket in a 0700 per-launch directory. The
reasons:

- **The Go code barely depends on Wails.** About 19k lines of Go, with
  `internal/` packages that are almost framework-free; only the root
  `*service.go` files bind to Wails. There are about 144 service methods and
  10 events (`plane:snapshot`, `term:sessions`, `buffer:failed`, …). They map
  onto RPC methods and one server stream.
- **The plugin backend design survives unchanged.** The core is already
  specified as a supervisor of gRPC processes, and the UI becomes its first
  client.
- **Every rule in CLAUDE.md keeps its code and tests:**
  - vault encryption;
  - the keychain fallback;
  - Touch ID unlock (cgo LocalAuthentication);
  - the AI privacy gate;
  - Dev.to publish rules;
  - Buffer rate limits.
- **Terminal sessions belong to `relay-term-host`,** a Rust process of their
  own (decided 2026-12-12, replacing "Go-owned"). It streams PTY bytes to the
  UI, which parses and draws them (`alacritty_terminal`'s `Term` and vte
  parser, without its PTY event loop). A UI crash doesn't kill shells.
- **The Rust port of the backend comes after the UI migration,** one package
  at a time behind the same RPC surface, so the UI never notices.
  - Porting everything now would double the migration and re-implement
    tested security logic in one go.

**Risk:** a separate `relay-core` binary has a different identity, so the
keychain may ask once to let it read the items the Wails build created. Test
this in step 1.

## 5. Order of work

Each step ships in the Wails app or the GPUI app, never half in both. The
Wails app stays the release until step 6.

1. **Core process.**
   - `relay-core` is `main.go` without Wails.
   - The protobuf API is generated from the existing service methods.
   - An event stream carries the existing events.
   - The GPUI app starts and supervises the core.
   - Proof: the spike's Plane item loads live from Plane through the core.
2. **App frame.**
   - Sidebar, routing, the dark zinc theme from `design/README.md` tokens,
     the command palette, shortcuts.
   - Settings reads and writes through the core.
   - Toasts and the in-memory inbox.
3. **Terminal.**
   - Sessions owned by `relay-term-host` (Rust) over its socket.
   - Splits and blocks (Warp-style), per `design/terminal/`.
   - Shell integration injected at spawn, as today.
4. **Board and item drawer.**
   - Kanban columns with drag and drop, filters and views.
   - Locked projects and unlock.
   - The encrypted cache shown first, with writes refused until the first
     live sync.
   - Checklists through `SetTask`, as today.
5. **Editor and Dev.to.**
   - Relay's own markdown editor (§3), with a preview.
   - Front matter.
   - Placeholders block publishing.
   - Insights.
   - Ship.
   - Linked Plane items.
6. **Buffer, Timeline, Attention, setup guide, updates, What's new.**
   - Release as the first GPUI version.
   - The Wails frontend is deleted in the same release.
7. **Linux.**
   - GPUI's Linux backend uses Wayland and X11 through wgpu.
   - Windows builds if they build, with no extra work (third-class).

## 6. What changes elsewhere

- **Plugins (`design/plugins.md` §3).**
  - The backend half stands as is.
  - The iframe frontend half goes. Plugins declare UI in the manifest, drawn
    by the core (sidebar entries, commands, settings forms, slots), as §3
    already allows for small pieces.
  - Full plugin views need a new answer (§7).
- **Android (`design/server.md`).** It's unaffected. The server is the
  boundary; the Android client was never going to share the desktop UI.
- **Docs and rules to rewrite at step 6:**
  - CLAUDE.md "Stack";
  - `docs/threat-model.md`: the PTY WebSocket and per-launch token go, and the
    core socket replaces them;
  - Settings → Security & privacy (`DataFlows`);
  - the release Taskfiles and `build.yml`.
- **Removed with the webview:**
  - Wails's `/wails/runtime` child-frame exposure, the reason for
    `plugins.md` §4;
  - the 127.0.0.1 PTY WebSocket.

## 7. Open questions

1. **Full plugin views.** Options:
   - a plugin process draws through a declarative view tree the core renders;
   - no full plugin views in v1.
2. **macOS signing.** Builds are unsigned today. Gatekeeper's "Open Anyway"
   still exists on macOS, so nothing changes, unless signing should come
   with the new app.
