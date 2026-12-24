import { Browser } from "@wailsio/runtime";
import { ExternalLink, ShieldCheck } from "lucide-react";
import { REPO } from "@/lib/bugReport";

// Settings → Security & privacy: where each kind of data goes, in plain
// words. Keep it in step with docs/threat-model.md.

const FLOWS: { what: string; where: string }[] = [
  {
    what: "Tokens and API keys",
    where: "Your system keychain only. Never in the config file, never shown again after you save them.",
  },
  {
    what: "Posts, caches and backups",
    where: "On this machine, encrypted (AES-256-GCM) with a key kept in your keychain. A copied app folder can't be read elsewhere.",
  },
  {
    what: "Plane",
    where: "Relay reads your boards and writes back only the changes you make. Its offline copy is encrypted and read-only until the first live sync. Images in descriptions and comments aren't loaded.",
  },
  {
    what: "Dev.to",
    where: "Articles you send arrive as drafts. Publishing and unpublishing happen only when you confirm.",
  },
  {
    what: "Buffer",
    where: "Posts you write or schedule. A promotion needs a live article, and Relay adds its link itself.",
  },
  {
    what: "Insights",
    where: "Read-only. Dev.to's numbers come from the article list Relay already syncs. Buffer's post metrics use your sign-in, or an optional personal key kept in the keychain and used for nothing else.",
  },
  {
    what: "Calendar",
    where: "Native app on macOS only, once macOS asks you. Relay reads the events for the days the Timeline shows from your Mac's calendars, and changes only the events you add, edit or delete there. It keeps no copy, and event text is never logged.",
  },
  {
    what: "Webhooks",
    where: "Native app, when you set them up. Only the events you pick: an article's title, description, tags, views and public link (never its body), or a failed Buffer post's channel and error. Hook URLs stay in the keychain, and they must be https unless they're on your own network.",
  },
  {
    what: "Discord",
    where: "Native app, when you connect your own Discord app. It answers only the Discord users you list, privately: post titles, states and views, and Plane items from projects that can't be locked. It can start a draft but can't send or publish. Optionally it posts published articles' links to one channel.",
  },
  {
    what: "Leak check",
    where: "Native app, when it's on. It runs on this machine with no network access, checks what's about to go to Dev.to or Buffer, and keeps nothing.",
  },
  {
    what: "AI providers",
    where: "Only what you ask them to draft. Content from private projects only goes to a provider you marked private, or Ollama and LM Studio on their default ports.",
  },
  {
    what: "Logs",
    where: "In memory, gone when Relay quits. They never contain article text, prompts, terminal output or private projects.",
  },
  {
    what: "Plugins",
    where: "Native app only, and only what each plugin's permissions allow. Locked projects reach a plugin only with the locked-data permission, and only while you have them unlocked. In the native app the Plane plugin keeps its own encrypted copy of the board; Relay still decides what's locked. Plugins installed from Relay's index are checked against its signature and their file's hash before they're installed and before each launch; the index is fetched only when you open the Plugins settings, and nothing about you is sent.",
  },
  {
    what: "Terminal",
    where: "Runs on this machine. Its connection only listens on 127.0.0.1 and needs a key made fresh at each launch.",
  },
];

const LINKS = [
  { label: "How Relay is secured", url: `${REPO}/blob/main/docs/threat-model.md` },
  { label: "Security policy", url: `${REPO}/blob/main/SECURITY.md` },
  { label: "Report a vulnerability", url: `${REPO}/security/advisories/new` },
];

export function DataFlows() {
  return (
    <section className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        <ShieldCheck className="size-4 text-[#46a758]" />
        <h2 className="m-0 text-[15px] font-semibold text-strong">Where your data goes</h2>
      </div>
      <dl className="m-0 grid grid-cols-[160px_minmax(0,1fr)] gap-x-4 gap-y-2.5 rounded-[10px] border border-column-border bg-column p-4 text-[13px]">
        {FLOWS.map((f) => (
          <div key={f.what} className="contents">
            <dt className="text-muted-foreground">{f.what}</dt>
            <dd className="m-0 text-[#e4e4e7]">{f.where}</dd>
          </div>
        ))}
      </dl>
      <div className="flex flex-wrap gap-x-4 gap-y-1.5 text-xs">
        {LINKS.map((l) => (
          <button key={l.url} className="inline-flex items-center gap-1 text-[#93c5fd] hover:underline" onClick={() => Browser.OpenURL(l.url)}>
            <ExternalLink className="size-3" />
            {l.label}
          </button>
        ))}
      </div>
    </section>
  );
}
