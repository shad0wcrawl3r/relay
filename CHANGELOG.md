# Changelog

What's new in each Relay release. Relay shows the new entries once, the first
time it opens after an update, and keeps all of them in Settings → About.

Each release is a `## X.Y.Z — YYYY-MM-DD` heading followed by `- ` lines.
Work that hasn't shipped yet goes under `## Unreleased`; the release PR renames
that heading to the new version.

## Unreleased

- The editor no longer loses the last words typed when you switch posts or start a new one while it's saving, or shows "Saved" before they are.
- Security: an installed plugin that may see unlocked projects can no longer change which projects and modules are locked.
- Native app: Webhook and Discord no longer announce views milestones your older articles had already passed the first time Relay syncs with Dev.to.
- A work item new to a locked module is no longer shown for up to ten minutes before Relay notices it belongs there.
- Security: text pasted into the native terminal can no longer break out of the paste and run commands by itself.
- Double-clicking an article that's only on Dev.to no longer makes two local copies of it.
- Buffer ideas no longer show the key of a work item whose project or module you have since made private.
- Leak check now also looks at a post's series, tags, canonical URL and saved description, and says which field and line each finding is in.
- Native app: quitting or closing the window right after typing no longer loses the last words of a post.
- Native app: previewing a post that contains {%} no longer closes Relay, and the preview shows liquid tags and image placeholders inside code as written.
- The editor no longer loses the last words typed when you switch posts or start a new one while it's saving, or shows "Saved" before they are.
- Native app: if a post can't be saved, opening or creating another one now keeps it open and says why, instead of discarding the unsaved text.
- Double-clicking an article that's only on Dev.to no longer makes two local copies of it.
- Security: an installed plugin can no longer stop Leak check, Calendar, Webhook or Discord from loading by claiming its name.
- A short Buffer outage or rate limit no longer signs you out of Buffer.
- Ticking a checklist item in the native app no longer changes a different one when the description has a checklist inside a table; those checklists now show with their boxes.
- A promotion made after you looked at an article's Insights is no longer shown as deleted from Buffer.
- Calendar: changing an event that ends at midnight no longer moves its end a day earlier or stops it from being saved.
- Publishing to Dev.to is refused when Relay can't fetch Dev.to's copy to check it for image placeholders, instead of checking an older or local copy.
- Two copies of Relay signed in to Plane no longer knock each other's sign-in out.
- Ollama and LM Studio on another machine work when given just their address (or Ollama's /api path); Relay used to get "404" for every request.
- Releases come with a signed checksum list (SHA256SUMS.minisig, a post-quantum signature), so you can check a download is the one Relay's CI built. SECURITY.md says how.
- Security: an installed plugin can no longer take over Relay's own services, which would have handed it every plugin's keys and prompts.
- A locked module stays locked when Plane fails to list modules; the sync fails instead of showing its items.
- Text typed while a post is being sent, published or unpublished is no longer overwritten.
- Installed plugins get your Plane board only with the locked projects permission, and installing one now says what it hears and which plugins it reads from.
- Security: Ship no longer runs programs named in the chosen repository's git settings.
- A damaged config.toml no longer unlocks your private projects or gets overwritten: everything from Plane stays locked and Relay tells you.
- Linux: one launch without the system keychain no longer creates a second encryption key that leaves saved data unreadable.
- Saved idea links and plugin settings that can't be read are no longer replaced with empty ones.
- Terminal: sessions with a lot of coloured output can be reattached again (the oldest scrollback is left out when it doesn't fit).
- Security: updates are installed only when the release's checksum list carries Relay's signature.
- Failed Buffer posts alert again, and webhooks name the channel and the error for each one.
- Webhooks no longer send the same failed Buffer post again every time Relay starts.
- A failed Plane sync now shows only the status, and never names a private project.
- A Buffer post already linked to an article is no longer offered or linked a second time.
- Leak check no longer crashes on some Unicode text.
- A plugin from the index no longer runs if what it asks to use was changed on disk after you installed it.
- A web page or another program can no longer interrupt a Plane sign-in by opening its local address.
- Security: Plane descriptions and comments can no longer restyle Relay, show a form or load images from the internet (images show as their description).
- Security: an installed plugin can no longer fake Relay's Dev.to, Buffer or Plane events to make Discord or webhooks post.
- Insights: an article promoted more than 50 times shows every promotion's numbers; the newest ones used to show as deleted from Buffer.
- Native app: when some channels refuse a Buffer post, only those stay picked, so trying again no longer posts twice to the others.

## 0.1.4 — 2026-11-13

- Buffer: Relay signs in with its new Buffer app; the old one was removed. If Buffer was connected, connect it again.
- Setup guide: long text such as emails, links and IDs wraps instead of spilling out of its box.
- Settings: the version and update check now sit in their own card, with when Relay last checked and one button for the next step.

## 0.1.3 — 2026-11-13

- Setup guide: the Buffer step offers your own Buffer app, as in Settings → Publishing → Buffer.
- Buffer: changing the Buffer app ends a sign-in still waiting in the browser, so the next one uses the new app instead of the old one.

## 0.1.2 — 2026-11-13

- Linux: Backspace works in text fields again. It used to delete only selected text.
- Linux: the setup guide floats above Relay in tiling window managers such as Niri, instead of opening beside it.
- Settings → AI → Prompts: rewrite the instructions Relay gives the model for each AI action, and reset to Relay's own at any time.
- Setup guide: once Plane is connected, it shows what the first sync is doing, what it fetched and any error, with a retry.
- Setup guide: the terminal step offers Use Default when you haven't picked a shell.
- Buffer: sign in with your own Buffer app instead of Relay's, from Settings → Publishing → Buffer → OAuth app, for example if Relay's is rate limited.
- Insights: link a Buffer post you made outside Promote (in Buffer, the composer or Ship) to an article, so its numbers show with the article's.
- Insights: a promotion deleted in Buffer no longer stops the other promotions' numbers from loading.
- Editor: the post status moved above the article, with a green tick for each step reached and a grey dot for each one ahead.
- Ship log is now called Ship.
- Writing a Ship post from Buffer-board items is marked not implemented for now; Ship uses your Plane projects and commits.

## 0.1.1 — 2026-11-11

- Buffer no longer signs you out after an update, or when two copies of Relay are open.
- Ship log: the title, tags and sections now come from the work and commits you picked, and posts no longer call themselves build-in-public updates.

## 0.1.0 — 2026-11-11

- Relay 0.1.0 is the first stable release. It has everything from 0.0.9; from now on, releases are marked stable and offered as the latest version.

## 0.0.9 — 2026-11-11

- Plane checklists in an item's description show as checkboxes you can tick in Relay; the change saves to Plane.
- Posts can be linked to the Plane items they're about. A Plane item shows its posts and where each one is (draft, published, promoted), and a ship log links the items it used.
- Attention: Ready to write about lists what you finished this week that no post covers yet, with a button to write a ship log from it.
- Built with Go 1.26.11, which fixes a vulnerability in Go's HTTP library (GO-2026-6859) that Relay's code could reach.
- Posts: Insights shows a published article's Dev.to views, reactions and comments, and how each promotion did on Buffer (impressions, reactions, clicks and more, LinkedIn included). Buffer's metrics need an optional personal API key, set in Settings → Publishing.
- Settings → Security & privacy shows where each kind of data goes, with links to how Relay is secured and how to report a vulnerability.
- Posts: AI use is now set with Dev.to's own AI marker instead of a line at the end of the article. Articles sent before keep their level, and the line comes off the next time you send them.
- Settings: sections are listed down the left, with dots showing whether Plane, Dev.to and Buffer are connected. The sidebar shrinks to icons while Settings is open.

## 0.0.8 — 2026-11-11

- Settings → About → Report a bug opens a GitHub issue with your version and platform filled in, and nothing else.
- What's new: after an update, Relay shows what changed the first time it opens.
- Settings → About lists every release's changes.
- Undo: moving an item on a board or from Attention, rescheduling and deleting a draft can be undone from the toast.
- Notifications: errors, failed Buffer posts, updates and publish results stay in a pane at the foot of the sidebar.
- Relay reopens the view and post you had open, and each board remembers its filters, view and collapsed columns.
- ⌘\ shows or hides the sidebar; ⌘? lists every keyboard shortcut.
- Attention: J and K move through items; Enter opens, D, S and A run Done, Send back and Approve.
- Posts: a status strip shows where a post is (local, draft on Dev.to, published, promoted); after promoting, See on Timeline opens the day.
- AI: Ollama and LM Studio models can load into memory when you open the ship log or point at an AI button (Settings → AI → Preload).
- Toasts pause while the pointer is over them, and errors stay until you close them.
- The Dev.to editor is now called Posts in the sidebar.
- Buffer posts read as a schedule, grouped by day with a time column. Edit a post's text in place, reschedule it from a menu (next slot, in an hour, tomorrow, an exact time) or by dragging it onto another day, all with Undo.
- Buffer posts: copy the text, show all of a long post, search what's loaded, and see which article a promotion is for. Failed posts have Retry (or Post again), and the Failed tab shows a count.
- The Buffer tab and channel filter are remembered.
- Posts: unpublish an article on Dev.to, or delete it (Relay unpublishes it, then opens Dev.to's delete page, since Dev.to's API can't delete). Either can also remove the article's promotions that haven't gone out yet.
- Posts: an article deleted on Dev.to is noticed, and can be kept as a local draft.
- The sidebar keeps its spacing when it's collapsed to icons; the Relay mark expands it.

## 0.0.7 — 2026-11-10

- Timeline: a daily and weekly view of Buffer posts, Dev.to articles, Plane items due and cycle dates.
- Promotions can schedule follow-up posts three days and a week later, each with the article link.
- Ship log: draft a Buffer post from finished work, beside Draft article.
- Buffer ideas: Write an article turns an idea into a new post.
- Relay tells you when Buffer couldn't publish a post, at launch and every 15 minutes.
- Buffer rate limits: Relay waits out the limit instead of asking again, and the Timeline reuses what it loaded.

## 0.0.6 — 2026-11-10

- Ship log: draft a build-in-public post from the work you finished in Plane and the commits you made.
- Posts: mark an article AI-assisted or AI-generated; Relay adds the disclosure when it sends it to Dev.to.
- Promotions always carry the article's link, with a preview of each post before it goes out.
- The Buffer tab opens on its last data while it refreshes.
- Settings → About and the tray show the version and how this copy was built.

## 0.0.5 — 2026-11-09

- Plan in Buffer (experimental): a board of Buffer content items, with or without Plane.
- Buffer: write a post without an article.
- Zoom every view with ⌘/Ctrl + and −.
- Dev builds are marked with a Dev mode tag.
- Linux without a keychain keeps secrets in a private file instead.
- Fixes to the Buffer board and ideas.

## 0.0.4 — 2026-11-09

- Relay checks for a new release at launch and can download, verify and install it.
- Only one Relay runs at a time; opening it again brings the first one forward.
- Quick capture can save what you type as a Buffer idea.
- Clear all data from Settings (and from the Windows uninstaller).
- AI settings: test a model before saving it.
- Project order, colours and quick capture targets come from Settings.

## 0.0.3 — 2026-11-06

- Private projects only reach AI providers you mark as private.
- Choose your terminal shell from the ones installed; export and import settings.
- Dev.to key: check and save it beside the field.
- Releases come with checksums and steps for opening unsigned builds.

## 0.0.2 — 2026-11-05

- First public build: a Plane kanban, a Dev.to editor and a built-in terminal.
- Buffer: sign in, promote published articles on LinkedIn and keep ideas in sync with your boards.
- Secrets live in the OS keychain and stored data is encrypted; lock projects behind Touch ID.
- A setup guide walks through connecting each service.
- Relay runs in the background with a tray icon.
