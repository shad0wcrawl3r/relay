# Relay on GPUI: migration plan

Status: **draft**, 2026-12-11. The move itself is decided (Wails3 → GPUI, fully
native, Windows third-class). This file is the plan, and §7 lists the questions
still open.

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

`native/kit-probe/` runs gpui-kit (§3): a markdown editor with tree-sitter
highlighting, line numbers and folding, plus a live preview. It covers the
Dev.to editor. The kit's HTML view drops Plane's checklists and styles
`javascript:` links as links, so Plane descriptions keep Relay's own renderer
(`native/src/html.rs`).

## 3. UI toolkit: gpui-kit

Plain GPUI has no text input, list, table, dialog or menu components; Zed's
editor isn't published. **gpui-kit** (`gpui-component`, Longbridge, Apache-2.0)
supplies them:

- the components are modelled on shadcn, which Relay uses today;
- a code editor with tree-sitter;
- Markdown rendering;
- virtual lists and tables;
- dock and resizable panels, dialogs, popovers, command palette, notifications;
- themes.

**Cost:** it pins its own GPUI snapshot (`gpui-pre =0.3.16`), not crates.io
`gpui 0.3.0`. The app moves to that snapshot, and GPUI upgrades follow the
kit's release pace.

**Recommendation:** adopt it. The alternative is writing an editor, a table, a
virtual list and every overlay ourselves.

## 4. Architecture: Go stays, as a core process

```
┌──────────────── Relay.app ────────────────┐
│ relay (Rust, GPUI)  ── gRPC, Unix socket ──│── relay-core (Go)
│  views, terminal renderer, theme           │   plane, devto, buffer, ai,
│                                            │   vault, keychain, unlock,
│                                            │   term sessions (PTYs), logs
└────────────────────────────────────────────┘
```

Recommended: **keep the Go backend and run it as a child process.** The UI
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
- **Terminal sessions stay Go-owned,** as they are today. Go streams PTY bytes
  to the UI, which only parses and draws them (`alacritty_terminal`'s `Term`
  plus its vte parser, without its PTY event loop). A UI crash doesn't kill
  shells.
- **Rewriting the backend in Rust can come later,** one package at a time,
  behind the same RPC surface, or never.

**Rejected:** porting the whole backend to Rust now. It doubles the migration
and re-implements tested security logic. It gains only one fewer process.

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
   - Go-owned sessions over the socket.
   - Splits and blocks (Warp-style), per `design/terminal/`.
   - Shell integration injected at spawn, as today.
4. **Board and item drawer.**
   - Kanban columns with drag and drop, filters and views.
   - Locked projects and unlock.
   - The encrypted cache shown first, with writes refused until the first
     live sync.
   - Checklists through `SetTask`, as today.
5. **Editor and Dev.to.**
   - The editor uses the kit's tree-sitter markdown, with a preview.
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

1. **Backend shape.** Go core process (recommended, §4), or port to Rust?
2. **gpui-kit.** Adopt it, and with it the pinned `gpui-pre` snapshot (§3)?
3. **Full plugin views.** Options:
   - a plugin process draws through a declarative view tree the core renders;
   - gpui-kit's `gpui-shell` (scripted panels, capability-granted);
   - no full plugin views in v1.
4. **macOS signing.** Builds are unsigned today. Gatekeeper's "Open Anyway"
   still exists on macOS, so nothing changes, unless signing should come
   with the new app.
