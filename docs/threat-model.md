# Relay threat model

Relay is a desktop app that holds the keys to a person's public voice. It
signs in to Plane, Dev.to and Buffer, can publish articles and schedule social
posts, runs a shell, and can send text to AI providers. This document says
what Relay protects, where the trust boundaries are, what could go wrong, and
what the code does about each threat. It names files so each claim can be
checked.

It was written for Relay 0.1.0 (November 2026). Report anything that doesn't
hold as described in [SECURITY.md](../SECURITY.md).

## What Relay protects

| Asset | Why it matters |
|---|---|
| Tokens and keys: Plane app secret and bot token, Buffer OAuth tokens, the optional Buffer insights key, Dev.to API key | Anyone holding them can read private work, publish as the user or post to their social accounts. |
| Private project content (projects or modules the user locked) | Client or employer work that must not leak to the screen, the logs, or an AI provider. |
| Drafts and article text | Unpublished writing. |
| The user's public accounts | A wrong publish or promotion is public within seconds and can't always be taken back (Dev.to's API can't delete an article). |
| The machine | Relay runs a shell; whoever can drive it can run commands. |

## Trust boundaries

1. **Relay's Go process.** Owns every secret, every network call and every
   file. The source of truth for what may happen.
2. **The webview (React UI).** Shows data and asks Go to act. Go treats what
   it sends as requests, not facts.
3. **Other local processes and web pages in the user's browser.** They can
   reach anything listening on 127.0.0.1.
4. **The services:** Plane, Dev.to (Forem), Buffer, and Relay's own site
   relay.shadowcrawler.dev, which hosts the OAuth callback page.
5. **AI providers:** local (Ollama, LM Studio) or remote.
6. **The release pipeline:** GitHub Actions, which builds and publishes every
   installer.

## Threats and how Relay handles them

### Secrets at rest

**Threat:** tokens copied from a config file, a backup or a synced folder.

- Secrets live only in the OS keychain, through one package
  (`internal/keychain`). `config.toml` never holds them, and Settings never
  shows them again after they are saved.
- Everything Relay writes to disk (posts, caches, backups) goes through
  `internal/vault`: AES-256-GCM with a random nonce per write, under a key
  that exists only in the keychain. A copied app folder is unreadable on
  another machine.
- On Linux without a Secret Service (WSL), Relay falls back to a 0600 file,
  and only when the keychain can't be reached, never when it refuses. Settings
  shows the path while that fallback is in use. A new vault key is made
  without a keychain only when nothing sealed exists yet; otherwise the vault
  is unavailable and nothing is written (`internal/vault`).
- A test copy (`RELAY_APP_DIR`) keeps its files in its own folder but shares
  the user's keychain entries. Clear all data there deletes only that folder,
  never the vault key or sign-ins of the user's own Relay. Copies sharing
  the Plane sign-in reread the keychain before minting a new bot token, so
  one copy doesn't revoke the token another just saved.

### Signing in: the OAuth callback

**Threat:** a stolen authorization code, a forged redirect, or a local
process racing the real redirect.

Buffer allows one fixed https redirect URI, but Relay listens on a random
loopback port. The flow (`internal/buffer/oauth.go`,
`site/public/oauth/forward.js`):

- Authorization Code with **PKCE (S256)**. The verifier never leaves the Go
  process, so a code caught anywhere on the way is useless on its own.
- Buffer redirects to `relay.shadowcrawler.dev/oauth/callback`. That static
  page reads the port from the state (`<port>.<nonce>`), checks it against a
  strict pattern and a 1024–65535 range, and forwards **only to
  `http://127.0.0.1:<port>`**, with only `code`, `state`, `error` and
  `error_description`. It refuses to run inside a frame and removes the code
  from the address bar and history before leaving.
- The listener binds 127.0.0.1 only, compares the state in constant time, and
  ignores any request with the wrong state while it keeps waiting for the real
  one. It times out and allows one sign-in at a time.
- Users can sign in with their own Buffer app instead of Relay's (Settings →
  Buffer → OAuth app). It registers the same redirect URI, so the same page
  and PKCE protect it. Its client ID is in `config.toml`; its optional client
  secret is in the keychain (`buffer-client-secret`) and is sent only to
  Buffer's token endpoint. Each token records the app it was issued to and
  refreshes only with that app; switching apps signs out.
- A refused refresh deletes the saved Buffer sign-in only when the token
  endpoint says the grant is over: a 400 or 401 with `invalid_grant`,
  `invalid_client` or `unauthorized_client`. Other failures keep it, and a
  429 there starts the same wait as one from the API.
- Plane redirects to a fixed loopback port (47821 by default). A request with
  a wrong state, or with neither a state nor an installation ID, is ignored
  and Relay keeps waiting. Plane may not echo the state on installs, so an
  installation ID without one is still accepted; it gets a token only if it
  is an installation of the user's own Plane app (client secret). Relay
  doesn't yet ask the user to confirm the workspace in that case.

### Private projects

**Threat:** locked work shown to someone looking at the screen, written to
logs, or sent to a cloud model.

- Locked projects and modules don't reach the UI until the user unlocks them
  with Touch ID or the login password (`internal/unlock`). Unlocks expire.
- A `config.toml` that exists but can't be read leaves the lock list unknown:
  everything from Plane counts as locked (screen and AI gate), no unlock opens
  it, nothing is written over the file, and a copy is kept beside it
  (`config.toml.unreadable`). Saves go to a temporary file that's renamed into
  place (`internal/config`).
- While a module is locked, a failed request for a project's modules or their
  items fails the sync and keeps the last good board, rather than reading as
  "no modules" (`internal/plane/plane.go`, `relay-plane`'s `client.rs`).
  Without a module lock, a module whose items couldn't be read isn't listed
  and nothing about it is cached.
- A project with a lockable module never reuses kept module membership: every
  sync, and every item opened, reads it again (items are listed first), and
  an opened item that turns out to be in a locked module is refused. What
  joins a locked module between two syncs stays on the board until the next.
- Logs (`internal/logs`) stay in memory and never carry locked project data,
  prompts, article text or terminal output.
- Links between Buffer ideas and work items are kept, but while a link's
  project or module is private (unlocked or not), or its item isn't in the
  last sync, the UI gets only the idea's ID: no key, project or item
  (`ideasync.go`).
- Remembered UI state stores IDs and choices only. Private boards are
  remembered for the session only.
- The notification pane leaves item names out of errors that could name a
  project that has since been locked again.

### AI providers

**Threat:** private content sent to a provider the user didn't choose for it,
or text from the UI used to smuggle content into a prompt.

- Every prompt goes through one function, `ai.Client.Complete`, tagged with
  where its content came from (`ai.Origin`).
- Content from a lockable project only goes to a **private** provider: one the
  user marked as private (tied to its exact endpoint), or Ollama or LM Studio
  at their default endpoints. **A loopback address alone isn't trusted**,
  because any local port can forward to the internet. Unlocking a project
  doesn't change where its content may go.
- Refused prompts aren't logged, and the refusal doesn't name the project.
- Ship re-reads the items it uses by ID in Go instead of trusting
  titles sent by the UI, and leaves lockable projects out entirely.
- Warming a local model ("preload") sends no user content.
- Custom prompts (Settings → AI → Prompts) replace only the system prompt.
  Articles and notes are still fenced off in the user message, the privacy
  gate is unchanged, and Go still adds promotion links. They're stored as
  plain text in `config.toml` (`[ai] PROMPTS`), like other settings, and are
  never logged.

### HTML written by other people

**Threat:** someone who can write to the Plane workspace uses a description or
comment to cover or restyle the app, ask for a password, or load a tracking
image that reveals the user's IP address and when they read it.

- The webview cleans Plane HTML against an allowlist of text markup
  (`frontend/src/lib/sanitize.ts`): no scripts, styles, classes, forms or
  inputs (Relay adds the checklist boxes afterwards). Images that aren't
  inline `data:` are replaced by their description and never requested. The
  native app draws its own view and never fetches them either
  (`native/src/html.rs`).
- The editor's preview of the user's own article drops styles, forms and
  other classes too, but **does load its images**, so an image host sees the
  user preview it.
- The page's Content-Security-Policy (`frontend/index.html`) refuses form
  submissions, frames, plug-ins and plain-http images. It allows https images
  (Buffer avatars and media, the preview), so it is not what stops Plane's.

### Publishing and promotion

**Threat:** a bug, a replayed click or a compromised UI publishes something
unintended, or promotes an article that isn't live.

- Articles are sent to Dev.to as unpublished drafts. Publishing and
  unpublishing are separate, confirmed actions, and publishing is refused while
  image placeholders remain. The check reads Dev.to's copy fetched at that
  moment; if it can't be fetched, nothing is published.
- Before an update, Relay checks whether the Dev.to copy changed since it last
  saw it, and stops rather than overwrite edits made there.
- A Buffer promotion needs a live Dev.to article, and **Go adds the article's
  link**. The UI can't produce a promotion without it, or with a different one.
- After a 429, the Buffer client refuses every call until Retry-After passes,
  so a bug can't hammer Buffer or get the user's account rate-limited further.
- Deleting an article (which the Dev.to API can't do) unpublishes it first, can
  remove its pending promotions, and then hands the final step to Dev.to's own
  confirmation page.

### Insights

**Threat:** the optional Buffer personal key (Buffer only gives post metrics to
personal keys) used for more than reading metrics, or a bad key breaking the
OAuth sign-in.

- The key lives in the keychain like every other secret and is only sent with
  the metrics query (`internal/buffer/metrics.go`). Everything else uses OAuth.
- A refused key reports `ErrBadKey`; it never triggers the sign-out that a 401
  on the OAuth token does (`TestBadInsightsKeyKeepsSignIn`).
- Metrics are cached for an hour and fetched only when the user opens a post's
  insights (again within the hour only if it has gained a promotion, or on
  refresh), so viewing them can't spend the Buffer rate limit.
- Linking a Buffer post to an article (`promotionlink.go`) reads up to two
  pages of recent sent and scheduled posts per organization, only when the
  user opens the picker. The post text goes to the UI only; the article file
  keeps just the Buffer post ID and channel, as for any promotion. Go re-reads
  the chosen post from Buffer and refuses one already linked to an article.
  A linked post isn't edited: Go adds the article link to later edits of it,
  as it does for any promotion.

### The terminal

**Threat:** a web page or another local user drives Relay's shell.

- The PTY server binds 127.0.0.1 only and requires a random per-launch token,
  compared in constant time (`internal/term/server.go`). A web page can reach
  the port but can't learn the token.
- Shell integration is injected when a session starts. Relay never edits the
  user's dotfiles.
- The native app (GPUI, `native/`) runs shells in `relay-term-host` instead: a
  Unix socket, 0600 in a 0700 folder, every connection's user ID checked, one
  host per user. It holds terminal output, each shell's working directory and
  the UI's tab layout in memory only (so a UI crash loses nothing), never on
  disk, and logs none of it. It ends with Relay's quit.
- Clipboard text is untrusted: a web page can put any bytes there. When the
  program asks for bracketed paste, the native terminal removes ESC and Ctrl-C
  from the pasted text, so it can't end the paste early and have the rest run
  as typed input. A program without bracketed paste gets the text as is, and
  each line end acts as Enter.
- **Known gap:** the WebSocket accept skips the Origin check
  (`InsecureSkipVerify`). The token is the only gate today; checking the
  webview's origin as well would add a second one. Tracked as a follow-up.

### Native plugins

**Threat:** a plugin, or another local process, reads Relay's data or the
user's secrets, or sends private projects to a model.

- Only the native app (`native/`) runs plugins. A plugin found in the app
  dir's `plugins` folder starts off and runs only after the user turns it on
  in Settings → Plugins, which lists the permissions it asked for. Installing
  one from the index shows those permissions first; confirming installs it,
  turns it on and starts it without a restart. Removing it stops it at once.
- A plugin talks gRPC over Unix sockets, 0600 in a 0700 per-launch folder
  (`<app dir>/run/<pid>`, or the user's temp dir when that path is too long
  for a socket). A per-launch secret, passed on stdin, is checked on every
  call in both directions. Its environment is cleared but for a few variables.
- Each call is gated on the plugin's declared permissions
  (`relay-plugin/src/gate.rs`). Stored values and secrets are prefixed
  `plugin/<id>/`, and relay-core's `PluginHostService` (`pluginhost.go`)
  refuses any other key, so no plugin reaches Relay's own entries or another
  plugin's.
- No plugin may claim the name of a relay-core service (`CORE_SERVICES` in
  `relay-plugin/src/registry.rs`; a test compares it with `services.go`), and
  the bridge and the secret fields call relay-core directly, never through
  plugin routing.
- The services of Relay's optional plugins (Calendar, Discord, Leak check,
  Webhook) are reserved for their own plugin IDs (`RESERVED_SERVICES` in
  `relay-plugin/src/manifest.rs`). Another plugin that claims one is refused,
  at install and at load, so it can't keep the real one from loading (which
  would turn the Leak check off).
- Values are vault-encrypted in `plugin-data.json`; secrets, including the
  ones typed into a plugin's settings form, go to the keychain, and their
  names are recorded so clearing Relay's data removes them. Other settings
  are saved encrypted with the plugin choices (`plugin-prefs.json`).
- Plugin state that can't be read is never replaced (it holds the index
  sequence number and installed plugins' hashes and manifests), and installed plugins stay
  off until it can.
- Events go only to plugins that list them in `listens`. Plane's events carry
  the board, so an installed plugin also needs `locked_data` to get them
  (`may_hear`, `native/src/plugins.rs`). Installing and Settings → Plugins say
  in words what a plugin hears and which other plugins it uses (`requires`),
  since neither is a permission.
- A plugin sends only the events in its `emits`, and listeners aren't told who
  sent one. The `devto:`, `buffer:` and `plane:` areas are Relay's own: an
  installed plugin that declares one isn't installed or loaded
  (`RESERVED_EVENT_AREAS`, `relay-plugin/src/manifest.rs`), so it can't make
  the Discord or Webhook plugin post as if Relay had published something.
- Prompts go through `ai.Client.Complete`. A plugin that may hold Plane data
  (it can read locked data, listens to Plane's events, or needs what the
  Plane plugin provides) has its prompts treated as Plane content: private
  projects, or prompts that name no project, only reach a private provider.
- A plugin reaches another only through a capability it `requires`, sent to
  the plugin linked to that input in the flow editor
  (`design/plugins-native.md` §5b). The provider exposes a fixed list of
  methods: the Dev.to plugin's `articles` lets Buffer read posts and record
  promotions, never send, publish or delete; the Buffer plugin's
  `buffer-planning` gives the Plane plugin the experimental planning board's
  content items and tag and card edits (`native/crates/buffer/src/plan.rs`),
  never posts or the sign-in. The Plane plugin's `plane-items` lists IDs,
  keys and titles of items a post may link to, never from a private or
  lockable project or module; the Dev.to plugin's `CreateDraft` (for Ship)
  only makes a new local post. Plugins with `network` may ask
  Relay to open an https link in the browser.
- Built-in plugins only may declare grants (`posts_dir`, `secret:<name>`,
  `secret-rw:<name>`) to share data with the Wails app: the posts folder,
  and named Relay keychain entries (relay-core allows exactly those names).
  `lock_list` lets one change what's lockable; only the Plane plugin has it.
  Only the Buffer and Plane plugins write one: the Buffer sign-in it
  refreshes and the secret of the user's own Buffer app; the Plane sign-in
  (`plane-oauth`) it mints. A `config:<section>` grant reads one of the
  settings sections the Wails app shares (`plane`, `agent`, `sync`,
  `projects`, `planning`, `shiplog`, and `prompts`, the system prompts
  for Settings → AI → Prompts, so Ship in the Plane plugin sends the
  user's own; none holds a secret, and `[privacy]` only goes through
  `Locked.`); `config-rw:` may change `projects`, `planning` and
  `shiplog` only (`pluginconfig.go`; `prompts` is read-only whatever the
  grant says). A debug build of a plugin can be
  pointed at a fake service for tests; release builds can't, so a token
  never goes anywhere but the service it's for.
- Locked Plane data reaches a plugin only through the `Locked.` methods,
  which need the `locked_data` permission (`relay-plugin/src/gate.rs`, which
  also accepts only `project:`/`module:` keys). relay-core
  (`pluginlocked.go`) serves a locked project's or module's data only while
  it's unlocked, and for a project leaves out items of modules still locked;
  unlocking goes through the same OS confirmation as the UI's, and an
  unlock expires with the auto-lock. The prompt always says it's a locked
  project or module, cut to one short line, so a plugin can't reword it.
  `locked_data` doesn't cover changing the lock list: `Locked.SetLockable`
  also needs the built-in-only `lock_list` grant (`relay-plugin/src/process.rs`),
  so an installed plugin can't use an unlock to remove a lock for good.
  Nothing on this path is logged. In the native app relay-core reads the
  data from the Plane plugin's board and applies its own locks to it again.
- **Installing from the index** (`relay-plugin/src/index.rs`,
  `native/src/plugin_store.rs`, design/plugins.md §6): the index is fetched
  over https only when Settings → Plugins opens, and carries nothing about
  the user. Its minisign signature must match the public key built into the
  app, or it's refused and the index already shown stays (DI-1). An index
  with a lower sequence number than the newest seen (kept with the plugin
  choices, in the vault) is refused, so an old one can't be replayed to roll
  a plugin back (DI-7). Installing shows the permissions first, refuses a
  plugin that needs a newer Relay (DI-3), a download that isn't https, or a
  manifest with grants, and keeps nothing unless the download's sha256
  matches the index (DI-2). The hash is recorded in the vault and the binary
  is checked against it before each launch, so a file changed on disk
  doesn't run. The approved manifest is recorded too: one that differs on
  disk (more permissions, events or services) doesn't run until the plugin
  is removed and installed again. Plugins installed before the manifest was
  kept record the one found at the next launch, if its version matches. A
  folder put in `plugins` by hand has no record, so neither check applies to
  it; it stays off until turned on. The binary itself isn't encrypted: it has to run. Debug
  builds can be pointed at a throwaway index (`RELAY_PLUGIN_INDEX_URL`,
  `RELAY_PLUGIN_INDEX_KEY`); release builds use only the built-in key, and
  until that key exists nothing can be installed from an index.
- **The Calendar plugin** (`native/crates/calendar`, `relay.calendar`, macOS
  only; not built in: installed from the index like any other, so it starts
  off and is checked as above) reads and writes the Mac's calendars through EventKit. It needs the
  `calendar` permission, shown on its card, and macOS's own consent, asked
  only when the user clicks Connect Calendar on the Timeline (the usage text
  is in the plugin's embedded Info.plist and the app's). It reads the events
  of the window the Timeline shows, and saves or deletes only the event the
  user edits; a repeating event changes for that occurrence only, and
  calendars that can't be changed (birthdays, holidays, subscriptions) are
  refused. Relay keeps no copy of events: only the IDs of calendars the user
  hid, vault-encrypted. Event titles, locations and notes are never logged;
  the plugin logs that an event was saved or removed, nothing more.
- **The Webhook plugin** (`native/crates/webhook`, `relay.webhook`, installed
  from the index) sends up to three webhooks when Relay emits an event the
  user picked: an article published, a draft sent to Dev.to, an article
  passing a views milestone (100, 500, 1,000…), or a failed Buffer post.
  The Dev.to plugin remembers which milestones it announced (article IDs
  and numbers, vault-encrypted), and its first look announces nothing: that
  is the first list from a successful sync, never one made before Dev.to was
  fetched. Dev.to's events carry the article's ID, title, description,
  tags, series, canonical and public links, never the body; Buffer's carry
  IDs, the channel and the error, never post text. The Buffer plugin
  remembers which failures it announced (post IDs and due times,
  vault-encrypted, the last 1,000, dropped on sign-out), so a restart doesn't
  send an old one again. Each hook's body comes
  from the user's template (minijinja, a fuel limit and 64 KiB cap, no file
  or include access) in a Discord, Slack, JSON, plain text or form shape.
  URLs and extra headers are secrets in the keychain. A URL must be https,
  or http only to this machine or a private network address; redirects
  aren't followed, so a hook can't be bounced elsewhere. Discord bodies set
  `allowed_mentions` to none, so a title can't ping anyone. Logs and notices
  name the hook's slot and the HTTP status, never the URL or the body.
- **The Discord plugin** (`native/crates/discord`, `relay.discord`, installed
  from the index) connects to Discord's Gateway as the user's own Discord
  app (bot token in the keychain, no intents) and registers `/relay`. It
  answers only the Discord user IDs the user listed; anyone else is told so,
  with no data. Every answer is ephemeral (only the asker sees it). It can
  list posts (titles, state, view counts, public links), start a local draft
  from a title, and list Plane items through the `plane-items` capability,
  which never includes private or lockable projects or modules, unlocked or
  not. It can't send, publish or promote anything: those stay confirmed
  actions in Relay. Optionally it posts published articles (title,
  description, tags, public link), and if chosen their views milestones,
  to one channel the user picked. Logs name
  the subcommand only, never what was typed or answered, and never the token.
- **The Leak check plugin** (`native/crates/leakcheck`, `relay.leakcheck`,
  installed from the index) has no permissions: no network, vault, secrets
  or logs. When it's on, Relay hands it the text about to go out (a Dev.to
  send or publish, a Buffer promotion) and it returns what looks like keys,
  tokens, passwords, private addresses, internal host names or email
  addresses, each with a masked excerpt. For a send or publish that is every
  field of the post that a send gives Dev.to (title, description, series,
  canonical URL, tags, body), one at a time, so findings name the field.
  Relay adds mentions of lockable Plane projects (their item keys and names)
  itself, so it never gives the plugin the list of project names. Findings
  show in a dialog; the user goes back or sends
  anyway. If the check can't run, the dialog says so rather than sending
  silently. Nothing is kept or logged.
- **Plugin settings pages** (`contributes.settings_page`, `relay_plugin::page`):
  a plugin may have its own Settings tab, but it sends data, not UI code.
  Relay calls `Relay.SettingsPage` with the plugin's own settings and draws
  the blocks it returns after checking them: fields must be the plugin's
  own settings (secrets stay write-only, as in the generic form), buttons
  may only call the plugin's own services, and a page is capped in size
  and depth. A page that fails the check isn't drawn.
- Plugins' log lines go to the in-memory logs under the `plugins` subsystem;
  their notifications become toasts.
- **Known gap:** a plugin runs as the user, so an enabled plugin can do what
  any program the user runs can. The gate limits what Relay hands it, not
  the operating system. Sandboxing is a follow-up.

### Data cached from services

**Threat:** stale or forged data used to make changes.

- Plane's cached copy (`plane-cache.json`, encrypted) is for display only.
  Writes are refused, in the UI and in Go, until the first live sync replaces
  it. In the native app the Plane plugin (`relay-plane`) holds Plane instead:
  its cache is in its own vault store (`plugin-data.json`, chunked under
  `plugin/relay.plane/cache/`), with the same rule, and relay-core's Go copy
  is started quiet (`RELAY_PLANE_BY_PLUGIN`): it loads no cache, never syncs
  and sends no board, so the two can't race for the sign-in. relay-core
  still keeps the lock table and the OS unlock prompt (`Locked.`). Locked
  data the plugin fetched is redacted in the plugin before it reaches the
  UI, the same way Go does it.
- Buffer's cache is encrypted and dropped on sign-out.
- The native app's remembered view and sidebar (`ui-prefs.json`, `uiprefs.go`)
  are encrypted too and hold only a view name and a project ID. A private
  project's board is never stored, so the file can't show which private
  project was open.

### Release and supply chain

**Threat:** a tampered installer, or a release pushed by hand.

- No one tags or publishes releases by hand. A release PR that changes the
  version merges, CI checks the version, tags the commit and builds it.
- Every pull request must pass macOS, Windows and Linux builds before it can
  merge. Releases ship with `SHA256SUMS`, signed (`SHA256SUMS.minisig`) with
  Relay's release key: minisign 2, SLH-DSA, a post-quantum signature. Its
  secret half is the repo's `RELEASE_SIGNING_KEY`; the public half is
  `build/relay-release.pub` and in every release's notes. The release job
  refuses to publish unsigned and checks the signature against that public
  key. CI uses a pinned minisign release, checked by its sha256.
- The plugin index is signed the same way with a separate key (the
  `relay-extensions` repo's `INDEX_SECRET_KEY`), so one leaked key can't
  sign for the other.
- CI runs govulncheck, gitleaks, CodeQL (Go and TypeScript) and dependency
  review on every pull request. Dependabot watches Go modules, npm packages and
  GitHub Actions.
- Builds are not code-signed by Apple or Microsoft (that costs money). The
  download page documents how to open them, and the signed `SHA256SUMS` is
  how to tell a download is CI's.
- The updater (`updater.go`, `releasesig.go`) has the release public key built
  in. It installs only when `SHA256SUMS.minisig` verifies, its trusted comment
  names the version being installed, and the download matches the list; a
  release missing any of these is refused.
  Signed build provenance and an SBOM are planned.

## Out of scope

- A machine that's already compromised. Malware running as the user can read
  the keychain items the user can read, and can drive the app like the user can.
- The services themselves (Plane, Dev.to, Buffer, AI providers) and what they
  do with data the user chose to send them.
- Someone with the user's unlocked session and login password.

## Follow-ups

- Check the webview's Origin on the terminal WebSocket, in addition to the token.
- Fuzz the parsers that read outside input: OAuth state, disclosure lines, the
  changelog, service responses.
- Signed build provenance and an SBOM for each release.
- Code signing on macOS and Windows (paid; not planned).
