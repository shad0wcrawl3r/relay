# Relay plugins on the native (GPUI) app

`design/plugins.md` was written for the Wails app. This revises it for the
GPUI app (`design/gpui-migration.md` §6). Its rules on capabilities, privacy
and distribution (§5, §6) still hold, and so do its security tests where a
test still applies.

**Status:** drafted by Claude on 2026-12-12 while Ashwin was away, to let
the swarm start. Every point marked *(review)* is a choice Ashwin hasn't
made yet.

## 1. What a plugin is

- **An executable plus a manifest** (`manifest.json`).
- **The host starts it** with one end of a socketpair as fd 3, as the app
  already starts relay-core (`native/src/core.rs`, `internal/rpc`).
- **Messages are JSON, one per line**, in both directions:
  - request: `{"id":1,"method":"Echo.Say","args":["hi"]}`
  - response: `{"id":1,"result":…}` or `{"id":1,"error":"…"}`
  - event: `{"event":"echo:said","data":…}`
- **Either side may send requests.**
  - The host calls the plugin's services.
  - The plugin calls core methods (`Vault.*`, `Secrets.*`, `Ai.*`, `Log.*`,
    `Notify.*`, `Locked.*`). The gate checks each one against the
    manifest's permissions (§4).
- **The first message is the handshake.** The host sends
  `Plugin.Hello {protocol, relay_version, plugin_id}`. The plugin replies
  `{protocol, plugin_id, version}`. A different protocol, a different ID or
  no reply within 5 s means the plugin is refused (PS-4).
- **When fd 3 closes, the plugin exits** (PS-6). The host kills the child
  when it drops it, and restarts a crashed plugin with backoff: 0.5 s,
  doubling, capped at 30 s, reset after 60 s up (PS-5).
- **A plugin's environment** holds only `PATH`, `HOME`, `LANG`, `TMPDIR`
  and `RELAY_PLUGIN_ID`.

*(review)* **This replaces gRPC over socket files** (`plugins.md` §2):
- a socketpair has no path, so no other user or process can connect, and
  PS-2 and PS-3 hold without a handshake secret;
- relay-core and plugins use one framing;
- there's no protobuf toolchain.

The cost is that a plugin can't be started by anything except the host,
which is the intent anyway.

## 2. Manifest

- `id`: lowercase reverse-DNS (`relay.plane`).
- `name`, `publisher`, `version` (x.y.z), `min_relay` (x.y.z).
- `exec`: the executable, relative to the manifest's folder. Leave it out
  when the plugin is UI-only or `legacy_core`.
- `legacy_core`: **built-in plugins only.** Their services are served by
  relay-core until each is ported to Rust (`rust-for-new-code`). No handshake.
- `services`: the method prefixes the plugin serves (`PlaneService` serves
  `PlaneService.*`). No two plugins may serve the same one.
- `permissions`: any of `vault`, `secrets`, `ai`, `network`, `locked_data`,
  `logs`, `notify`.
- `provides`: capabilities, for example `articles`.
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

## 3. Views *(review)*

This answers open question 1 in `gpui-migration.md` §7:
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

## 6. First-party plugins today

| Plugin | Services | Notes |
|---|---|---|
| `relay.plane` | `PlaneService` | provides `plane-items` |
| `relay.devto` | `PostService`, `ShipLogService` | provides `articles`; requires `plane-items` (optional) |
| `relay.buffer` | `BufferService` | requires `articles` |
| `relay.terminal` | none | Contributions only. Its shells live in `relay-term-host`, which outlives the UI on purpose, an exception to PS-6. |

## 7. Order

1. **Swarm run `plugins-1`** (the `relay-plugin` crate):
   - manifest, wire, registry, gate, process and the SDK;
   - an echo test plugin and host tests;
   - the built-in manifests;
   - in the app, the palette built from contributions and calls routed
     through the registry.
2. **After review:**
   - the sidebar from contributions;
   - settings forms;
   - the core side of the gate's `Vault.`, `Secrets.`, `Ai.`, `Log.` and
     `Notify.` methods (relay-core, until ported).
3. **Port the first-party plugins from relay-core to Rust, one at a time.**
   Each port drops `legacy_core` and adds an `exec`.
4. **Distribution** (`plugins.md` §6), unchanged.
