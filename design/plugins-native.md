# Relay plugins on the native (GPUI) app

`design/plugins.md` was written for the Wails app. This revises it for the
GPUI app (`design/gpui-migration.md` §6). Its rules on capabilities, privacy
and distribution (§5, §6) still hold, and so do its security tests where a
test still applies.

**Status:** drafted by Claude on 2026-12-12; transport (§1) and views (§3)
decided by Ashwin on 2026-12-13.

## 1. What a plugin is

Decided by Ashwin on 2026-12-13: **gRPC over Unix socket files**, as
`plugins.md` §2 locked. (The first draft used a socketpair with JSON lines;
that was dropped.)

- **An executable plus a manifest** (`manifest.json`).
- **The proto** is `native/crates/plugin/proto/relay_plugin.proto`, package
  `relay.plugin.v1`:
  - `Plugin`, served by the plugin: `Hello` and `Invoke(method, args_json)`.
    The UI calls plugin services by name with JSON arguments, so `Invoke`
    stays generic.
  - `Host`, served by Relay to that plugin only: typed calls for `Vault`,
    `Secrets`, `Ai`, `Log`, `Notify`, and `Emit` for events. Each passes
    the gate (§4) as the method name it stands for (`Vault.Get`, …).
- **Sockets live in a per-launch folder** under the app dir,
  `run/<pid>/` (`0700`). Each plugin gets two sockets there (`0600`):
  `<n>.plugin.sock`, which the plugin serves, and `<n>.host.sock`, which
  Relay serves for that plugin alone, so Relay always knows who is calling.
  Folders of launches that are no longer running are removed at start
  (PS-6). Paths stay short: macOS allows 104 bytes.
- **A per-launch, per-plugin secret** goes in the `relay-secret` metadata of
  every call, both ways. A call without it is refused (PS-3).
- **Starting a plugin:**
  1. Relay starts it with `RELAY_PLUGIN_ID`, `RELAY_PLUGIN_SOCKET` and
     `RELAY_HOST_SOCKET`, and only `PATH`, `HOME`, `LANG` and `TMPDIR`
     from its own environment. The secret is the first line of the
     plugin's stdin, not an environment variable: on macOS, other
     processes of the same user can read a process's environment.
  2. The plugin serves its socket, then writes `ready` on stdout.
  3. Relay calls `Hello {protocol, relay_version, plugin_id}`; the plugin
     answers `{protocol, plugin_id, version}`. A different protocol, a
     different ID or no `ready` within 5 s means the plugin is refused
     (PS-4).
- **When Relay goes away, the plugin exits:** its stdin stays a pipe from
  Relay after the secret, and the SDK exits at EOF (PS-6).
- **Only declared events get through:** `Host.Emit` refuses an event the
  manifest doesn't list in `emits`, so the flow graph (§5a) holds. Relay kills the child when it
  drops it, and restarts a crashed plugin with backoff: 0.5 s, doubling,
  capped at 30 s, reset after 60 s up (PS-5).
- **Unix only for now.** Windows (third-class) needs AF_UNIX through a
  custom listener later.

## 2. Manifest

- `id`: lowercase reverse-DNS (`relay.plane`).
- `name`, `publisher`, `version` (x.y.z), `min_relay` (x.y.z).
- `exec`: the executable, relative to the manifest's folder. Leave it out
  when the plugin is UI-only or `legacy_core`.
- `legacy_core`: **built-in plugins only.** Their services are served by
  relay-core until each is ported to Rust (`rust-for-new-code`). No handshake.
- `services`: the method prefixes the plugin serves (`PlaneService` serves
  `PlaneService.*`). No two plugins may serve the same one, and those of
  Relay's optional plugins are reserved for their ids (`RESERVED_SERVICES`).
- `permissions`: any of `vault`, `secrets`, `ai`, `network`, `locked_data`,
  `logs`, `notify`.
- `provides`: capabilities, for example `articles`.
- `emits` and `listens`: event names (`area:name`, lowercase), for example
  `plane:snapshot`. The `buffer:`, `devto:` and `plane:` areas are Relay's own:
  only built-in plugins may emit them.
- `requires`: `{capability, optional}`. If a required capability has no
  provider, the plugin is disabled, with the reason shown.
- `contributes`:
  - `sidebar`: entries, each with `id`, `title`, `icon`, `section`
    (top/plane/write/run), `view` and `order`;
  - `commands`: each with `id`, `title` and optional `keys`, plus exactly
    one of `view`, `call` or `action`;
  - `keybindings`;
  - `settings`;
  - `views`.

## 3. Views

Decided by Ashwin on 2026-12-13. This answers open question 1 in `gpui-migration.md` §7:
- **First-party full views** (board, editor, Buffer, terminal) stay compiled
  into the app. Built-in manifests name them in `views`, and sidebar entries
  and commands open them by that name.
- **Third-party plugins can't declare `views` in v1.** They get sidebar
  entries, commands, keybindings and settings, which the core draws.
- A declarative view tree can come later, without breaking manifests.

## 4. The gate

- A plugin's call into the core needs the permission for its prefix:
  - `Vault.` → `vault`
  - `Secrets.` → `secrets`
  - `Ai.` → `ai`
  - `Log.` → `logs`
  - `Notify.` → `notify`
  - `Locked.` → `locked_data`
  - `Net.` (opening a link) → `network`
  - calls through a capability → the plugin `requires` it (§5b)
- **Any other method is refused.**
- **Vault and secret keys are namespaced** as `plugin/<id>/<key>`, so no
  plugin can name another's (PS-7, PS-8).
- **AI calls still go through `ai.Client.Complete`** with the plugin as
  origin, so the private-provider rule holds (PS-9).

## 5. Routing

- The UI calls methods by name, as today.
- The registry finds the plugin that serves the method's prefix:
  - If that plugin is disabled or missing, the call fails with a clear
    error.
  - A `legacy_core` plugin's calls go to relay-core.
  - Any other plugin's calls go to its own process.
- **Methods the core keeps are never routed through a plugin:**
  `SettingsService`, `PrefsService`, `LogService`, `AIService`,
  `GuideService`, `UpdateService`, `Core`.

## 5b. Calling another plugin

Decided 2026-12-13, for the Buffer port: a plugin calls another only
through a capability it `requires` (`Ctx::call(capability, method, args)`,
the Host `Call` RPC). Relay sends it as `<capability>.<method>` to the
plugin linked to that input in the flow editor, so a call follows a drawn
edge. The method must be a plain name. A provider still served by
relay-core (`legacy_core`) can't answer yet.

Each capability's methods are fixed by its provider:
- `articles` (relay.devto): `List`, `Get`, `PublishedURL`, `PromotionURL`,
  `RecordPromotion`, `Article`, `ArticleBody`, `CreateDraft` (a new local
  post only, for Ship), with PostService's JSON. Sending, publishing and
  deleting aren't in it: they stay the user's.
- `buffer-planning` (relay.buffer): the planning board's content items,
  tags and card edits (`native/crates/buffer/src/plan.rs`).
- `plane-items` (relay.plane): `Items`, the items a post may link to.

Plugins with `network` may also open an https link in the browser
(`Ctx::open_url`, for a sign-in page).

## 5a. The flow graph

Decided by Ashwin on 2026-12-13: what each plugin uses and exposes is
declared, so the connections can be drawn as a produces/consumes flow.
`Registry::graph()` (`relay-plugin/src/graph.rs`) returns it:

- **Nodes:** the core, each plugin (marked when off, with the reason),
  and what flows between them: capabilities, events, services and core
  APIs (one per permission).
- **Edges point from producer to consumer:**
  - plugin → capability it `provides` → plugin that `requires` it
    (optional requirements are marked);
  - plugin → event it `emits` → plugin that `listens`;
  - plugin → service it serves (the UI calls it);
  - core → API → plugin with that permission.
- **A capability or event nobody enabled produces is marked missing.**
- It serializes to JSON for a view.

**Settings → Plugins** (2026-12-13, as Ashwin asked) has each plugin's
on/off switch and an n8n-style flow editor:
- each plugin is a node: inputs on the left (`requires`, `listens`),
  outputs on the right (`provides`, `emits`), services in its footer;
- drag a node by its title, drag the background to pan;
- drag from a capability output to a matching input to pick which plugin
  feeds it; click a fed input to unhook it (a required one then turns its
  plugin off, with the reason);
- turning a plugin off turns off whatever needs it.

The choices (`Registry::set_choices`: plugins off, links) and node
positions are saved through `PrefsService.GetPlugins` / `SetPlugins` as
an opaque JSON object, vault-encrypted by relay-core in
`plugin-prefs.json`. Core APIs aren't drawn; the list names each
plugin's.

## 6. First-party plugins today

| Plugin | Services | Notes |
|---|---|---|
| `relay.plane` | `PlaneService`, `ShipLogService` | provides `plane-items` |
| `relay.devto` | `PostService` | provides `articles`; requires `plane-items` (optional) |
| `relay.buffer` | `BufferService` | requires `articles` |
| `relay.terminal` | none | Contributions only. Its shells live in `relay-term-host`, which outlives the UI on purpose, an exception to PS-6. |

## 7. Order

1. **Done (2026-12-13)**, the `relay-plugin` crate:
   - manifest, wire, registry, gate, process and the SDK;
   - an echo test plugin and host tests;
   - the built-in manifests;
   - in the app, the palette built from contributions and calls routed
     through the registry.
2. **After review:**
   - ~~the sidebar from contributions~~ done;
   - ~~Settings → Plugins: the list, on/off, and the flow editor (§5a)~~ done;
   - ~~settings forms~~ done: drawn from `settings`; values saved with the
     plugin state and sent to the plugin as `Relay.Settings`, secrets in the
     keychain under `plugin/<id>/<key>`;
   - ~~the core side of the gate's `Vault.`, `Secrets.`, `Ai.`, `Log.` and
     `Notify.` methods~~ done: relay-core's `PluginHostService`
     (`pluginhost.go`, native only); notifications are toasts;
   - installed plugins (the app dir's `plugins` folder) load off, start when
     turned on, stop when turned off. Events they emit reach running
     listeners as `Relay.Event`.
   - A plugin that exits on its own isn't restarted by itself (decided by
     Ashwin, 2026-12-13): Relay asks, with a Restart button on a toast and
     in Settings → Plugins.
   - Installed plugins' commands that `call` a method are in ⌘K; a text
     reply shows as a toast.
   - ~~`Locked.`~~ done (2026-12-17): `Locked.State` (the `[privacy] LOCKED`
     list and what's unlocked until when), `Locked.Unlock` (the OS prompt,
     worded by relay-core), `Locked.Lock`, `Locked.SetLockable` and
     `Locked.Data` (a locked project's or module's Plane data, only while
     it's unlocked). `Locked.SetLockable` also needs the `lock_list` grant,
     so only a built-in can call it. Served by relay-core's `pluginlocked.go`, which holds
     the locks, so the UI and plugins share one unlock; never logged.
3. **Port the first-party plugins from relay-core to Rust, one at a time.**
   Dev.to goes first (decided by Ashwin, 2026-12-13), with the native
   Posts editor:
   - **A plugin process**, `relay-devto` (`native/crates/devto`), serving
     PostService with the same method names and JSON as Go, so the UI's
     calls don't change. Switched from `legacy_core` to `exec` on
     2026-12-13, once the grants, the Go callbacks and the editor were in.
     A UI call made while it's still starting waits for it (up to 15 s).
   - **Shared data while the Wails app exists:** built-in plugins may
     declare `grants`, refused for any other plugin: `posts_dir` (the app
     sets `RELAY_POSTS_DIR` to the posts folder) and `secret:<name>` (read
     one of Relay's own keychain entries, here `devto-api-key`), and `lock_list`
     (change what's lockable, `Locked.SetLockable`; the Plane plugin only), and, added
     for the Plane port (2026-12-17), `config:<section>` /
     `config-rw:<section>` (`Host.ConfigGet` / `ConfigSet`: a section of
     `config.toml` the Wails app shares, as JSON; `gate::CONFIG_SECTIONS`,
     never a secret; `prompts`, read-only, is each editable AI prompt's
     system prompt, the user's or Relay's, for Ship). The `articles`
     capability gained `CreateDraft` for Ship: it only makes a new local
     post from a title, tags, AI disclosure, Plane links and body. Both apps
     read and write the same post files, and unknown front-matter keys are
     kept.
   - **Go calls the plugin:** Buffer, AI and Settings in relay-core still
     need posts (article links, recording promotions, a post's text). In
     the native app relay-core asks the app, which calls the plugin, and
     the reply comes back; the Wails build keeps Go's PostService.
   - **The native Posts editor** (`native/src/posts_view.rs`,
     `native/src/ui/editor.rs`): list with search and filters, title,
     tags, a multi-line markdown editor (line numbers, highlighting,
     undo, list continuation), autosave, Send, Publish behind a
     confirmation, Dev.to drift review, image placeholders, delete. It
     calls PostService by name, so it works with relay-core or the plugin.
     `native/src/post_meta.rs` adds the rest: series, AI disclosure, Plane
     links (never from private, locked or Buffer-planning projects),
     description and canonical URL, a Preview (pulldown-cmark into the
     blocks `html.rs` draws; images are boxes, nothing is fetched),
     Unpublish and Delete from Dev.to behind confirmations (with removing
     pending promotions), and Keep as a local draft once it's gone.
   - **Ship moved to `relay.plane`** (2026-12-13). It reads finished Plane
     items and leaves out lockable projects and modules, using module data
     and the `[privacy] LOCKED` list that only relay-core has. It ported
     with Plane (2026-12-17, `native/crates/plane/src/ship.rs`, same
     ShipLogService methods and JSON): lock state from `Locked.State`, the
     prompts from `config:prompts`, the model through `Ai.` with the kept
     items' privacy keys, and the draft saved through `articles`
     `CreateDraft`, so it's an ordinary post the Dev.to plugin lists.
     `ChooseRepo` is the app's folder dialog; the plugin only remembers
     the folder (`config-rw:shiplog`). The native Ship dialog
     (`native/src/ship_view.rs`, from the Posts list and Attention's Ship
     it) has the ranges and Since date, the projects (the Buffer board
     shown as not implemented), the repository, what goes in (each item
     and commit ticked or not), notes, Draft article (opens the new post)
     and Buffer post (into the composer, sized for the strictest picked
     network; nothing is sent until the user sends it).
   - **Buffer is second:** `relay-buffer` (`native/crates/buffer`), switched
     to `exec` on 2026-12-13. BufferService keeps Go's method names and
     JSON. Articles come through the `articles` capability, so a promotion's
     link is read from the Dev.to plugin and never from the UI. The sign-in
     is Relay's keychain entry (`buffer-oauth`, `-dev` in debug builds),
     shared with relay-core and the Wails app through a `secret-rw:<name>`
     grant (read and write; relay-core allows writing only those entries
     and `buffer-client-secret`). Refreshing rereads the entry first, so a
     token another app rotated is used rather than spent again. The cache
     is in the plugin's own store, the custom app's client ID too (the
     Wails app keeps its own in `config.toml`; its secret is shared).
     relay-core's failed-post watch pauses while the plugin serves Buffer.
     Planning in Buffer stays in Go with Plane. The native Buffer view
     (`native/src/buffer_view.rs`) has the sign-in, the account and its
     organizations, a composer (queue or draft, to picked channels), and
     Queue, Drafts, Sent, Failed and Ideas lists with delete. The editor's
     Promote on LinkedIn (`native/src/promote_view.rs`) is there for
     published articles: one channel, queue, a typed local time or draft,
     and Review shows PreviewPromotion's exact text before it goes. Still to
     come: nothing from the Wails dialog; Promote has the follow-ups (3 and
     7 days later, each reviewed) and Write with AI (AIService.SummarizePost,
     only on click). Queued, awaiting and
     draft posts edit in place (text, and the time if it's changed).
     The composer schedules at a typed local time too, and the Buffer
     plugin's `buffer:failed` (IDs, channel, Buffer's error) becomes a kept
     toast that opens the Failed tab; `buffer:changed` refreshes the page.
     The app takes these only from `relay.buffer`. The Timeline
     (`native/src/timeline_view.rs`) shows Buffer posts (Calendar),
     published Dev.to articles and Plane due dates by day, Daily or Weekly;
     steps that follow each other quickly load once, and locked projects
     never show. Plane cycles mark the days they start and end, and the weeks
     either side peek in, faded, to step to.
   - **Calendar** (2026-12-23): `relay-calendar` (`native/crates/calendar`,
     `relay.calendar`, macOS only for now; installed from the
     relay-extensions index, not built in) puts the Mac's calendars
     (EventKit: every account the Calendar app has) on the Timeline, both
     ways: events for the window shown, reread every minute while it's open,
     and Add event / edit / delete saved straight to the calendar
     (`native/src/calendar_view.rs`). New `calendar` permission; macOS asks
     on Connect Calendar. Installed plugins can't add sidebar entries yet,
     so the Timeline's comes from Dev.to and Buffer both (entries with the
     same id show once): it stays when either is off.
     Other platforms and services come later as their own plugins.
   - **Plane is third:** `relay-plane` (`native/crates/plane`), switched
     to `exec` on 2026-12-17. PlaneService and ShipLogService keep Go's
     method names and JSON, so the native views' calls didn't change. The
     sign-in is the shared `plane-oauth` entry (`secret-rw`; refresh rereads
     it before minting), the client secret `secret:plane-client-secret`,
     settings through `config:`/`config-rw:` grants. The display cache is
     the plugin's own vault store, chunked (`cache/meta`, `cache/<n>`);
     writes are refused until the first live sync. relay-core keeps the
     lock table and the OS prompt (`Locked.State/Unlock/Lock/SetLockable`);
     the plugin redacts with it and polls it every 10 s to notice expiry.
     The app starts relay-core with `RELAY_PLANE_BY_PLUGIN=1` when a plugin
     with its own process claims PlaneService (`plugins::exec_serves`), and
     Go's PlaneService then stays quiet (no cache, sync or `plane:snapshot`);
     PrefsService asks the plugin's board which projects are private. The
     plugin's `plane:snapshot` reaches the board from `relay.plane` only.
     Planning in Buffer moved with it, over the Buffer plugin's
     `buffer-planning` (optional; `buffer:changed`, sent once Buffer is signed in or out, reloads it). Its own
     capability, `plane-items`, has one method, `Items`: IDs, keys and
     titles of items a post may link to, never private, lockable or
     Buffer-board ones. `Locked.Data` reads the Plane plugin's board when the
     plugin serves Plane (relay-core syncs nothing then) and applies
     relay-core's locks to it again, so a locked project or module is
     refused before the plugin is asked.
     Settings → Privacy (`native/src/settings_privacy.rs`) has the data
     flows (kept word for word with `DataFlows.tsx` by a test), how
     unlocking confirms it's you (`PlaneService.UnlockMethod`), and the
     projects and modules to lock, from the snapshot, through
     `PlaneService.SetLockable` (taking one off asks the OS), and the update
     check switch. Settings → About and What's new
     (`native/src/about_view.rs`) use relay-core's UpdateService: build
     info, Report a bug (build info only), Check for updates (a newer
     release opens its page; the native app has no package to install
     yet) and the changelog; What's new shows once after an update, and
     `update:available` from the check at launch is a notice.
   Each port drops `legacy_core` and adds an `exec`.
4. **Distribution** (`plugins.md` §6). The built-ins ship inside the app:
   `native/scripts/package-macos.sh` puts relay-devto, relay-buffer and
   relay-plane beside relay-native in `Relay.app/Contents/MacOS`, where the
   app starts them; the bundle's signature covers them, so they carry no
   separate hash. No paid Apple or Microsoft signing: releases are vouched
   for by the signed `SHA256SUMS`. For third-party plugins the app side is done:
   `relay-plugin/src/index.rs` verifies the minisign signature, refuses an
   older `seq` than the newest seen (kept in the vault with the plugin
   choices), checks min_relay, https, the sha256 and the manifest, and
   installs into `plugins/<id>` by swapping the folder in whole; the
   recorded hash is checked before each launch. Settings → Plugins →
   Available (`native/src/plugin_store.rs`) fetches the index only when the
   tab opens, shows the permissions before installing, and offers updates
   and Remove; new plugins load after a restart, off. Index entries are
   `{manifest, downloads: {"darwin/arm64": {url, sha256}}, closed_source,
   source}` under `{seq, generated, plugins}`, signed as
   `index.json.minisig` beside it. The index is the `relay-extensions` repo
   (submodule `extensions/`): `relay-index` (in `relay-plugin`) checks each
   pull request's entries, that published versions never change (DI-4),
   the download hashes and the handshake on macOS and Linux (DI-5); after a
   merge CI builds the next index and signs it with minisign 2 (SLH-DSA,
   post-quantum) using its `INDEX_SECRET_KEY`. The public key is `INDEX_KEY`;
   CI pushes it to relay-extensions' `index` branch, and Relay's site
   (`pages.yml`) serves it at `https://relay.shadowcrawler.dev/extensions/`
   after checking the signature again. DI-6 (a plugin calling only what it declared) rests on
   the gate refusing undeclared calls at runtime; a fixture run in CI is a
   follow-up. Debug builds can use a throwaway index through
   `RELAY_PLUGIN_INDEX_URL` and `RELAY_PLUGIN_INDEX_KEY` (a local path
   works).
