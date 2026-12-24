// Renders the real Editor over a fake PostService, with its child components
// stubbed, to check that nothing typed is lost around an autosave.
import assert from "node:assert/strict";
import path from "node:path";
import { after, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { runnerImport } from "vite";

const dom = new JSDOM("<div id=root></div>", { url: "http://localhost/" });
for (const k of ["window", "document", "localStorage"]) globalThis[k] = dom.window[k];

// The fake backend. Calls named in `held` wait until released.
const disk = new Map();
const held = new Set();
const waiting = [];
let failSaves = false;
const reply = (name, value) => (held.has(name) ? new Promise((done) => waiting.push({ name, done: () => done(value()) })) : Promise.resolve().then(value));
const release = async (name) => {
  held.delete(name);
  for (const w of waiting.filter((w) => w.name === name)) w.done();
  await sleep(20);
};
const blank = (id) => ({ id, title: id, body: "", tags: [], promotions: [], planeItems: [], devtoId: 0, devtoUrl: "" });
const list = () => ({ posts: [...disk.values()].map((p) => ({ id: p.id, title: p.title, local: true })) });
globalThis.fakePosts = {
  List: () => Promise.resolve(list()),
  Sync: () => Promise.resolve(list()),
  Get: (id) => {
    const p = { ...disk.get(id) }; // read when asked, as Go would
    return reply("Get", () => p);
  },
  Create: () => reply("Create", () => (disk.set("new", blank("new")), { ...disk.get("new") })),
  Save: (p) => {
    const copy = { ...p };
    return reply("Save", () => {
      if (failSaves) throw new Error("disk full");
      disk.set(copy.id, copy);
      return { ...copy };
    });
  },
};

const nothing = (...names) => names.map((n) => `export const ${n} = () => null;`).join("");
const stubs = {
  "@wailsio/runtime": "export const Browser = {};",
  "@/lib/api": "export const PostService = globalThis.fakePosts;",
  "@/components/Toaster": "const toast = () => {}; export const useToast = () => toast;",
  "@/components/DevtoKeyField": "export const isBadDevtoKey = () => false;",
  "@/components/ui/button": `import { createElement as h } from "react"; export const Button = ({ children, onClick }) => h("button", { onClick }, children);`,
  "@/components/ui/popover": nothing("Popover", "PopoverContent", "PopoverTrigger"),
  "@/components/ui/input": nothing("Input"),
  "@/components/ComposeDialog": nothing("ComposeDialog"),
  "@/views/editor/PostSteps": nothing("PostSteps") + "export const postStep = () => 0;",
  "@/views/editor/ManagePost": nothing("GoneBanner", "ManagePost"),
  "./PostsSidebar": `import { createElement as h } from "react";
    export const PostsSidebar = ({ list, onOpen, onNew }) => h("nav", null,
      h("button", { id: "new", onClick: onNew }),
      (list?.posts ?? []).map((p) => h("button", { key: p.id, id: "open-" + p.id, onClick: () => onOpen(p.id) })));`,
  "./MarkdownEditor": nothing("MarkdownEditor", "MoreButton"),
  "./highlight": "export const countPlaceholders = () => 0;",
  ...Object.fromEntries(
    ["Preview", "ImageDialog", "PromoteDialog", "DriftDialog", "PublishDialog", "SeriesSelect", "AIUseSelect", "PlaneItemsSelect", "Promotions", "ShipLogDialog"].map((n) => [`./${n}`, nothing(n)]),
  ),
  "./Insights": nothing("InsightsButton"),
};

const root = path.resolve(import.meta.dirname, "..");
const { module } = await runnerImport("./test/editor-entry", {
  configFile: false,
  root,
  // So the stub below also replaces it.
  environments: { inline: { resolve: { noExternal: ["@wailsio/runtime"] } } },
  resolve: { alias: [{ find: /^@\/(lib\/(time|utils|prefs))$/, replacement: `${root}/src/$1.ts` }] },
  plugins: [
    {
      name: "stubs",
      enforce: "pre",
      resolveId(id) {
        if (id === "./test/editor-entry" || id.endsWith("/test/editor-entry")) return "\0entry";
        if (Object.hasOwn(stubs, id)) return `\0stub:${id}`;
      },
      load(id) {
        if (id === "\0entry")
          return `export { Editor } from "${root}/src/views/editor/Editor.tsx";
            export { createElement } from "react"; export { createRoot } from "react-dom/client";`;
        if (id.startsWith("\0stub:")) return stubs[id.slice(6)];
      },
    },
  ],
});

let mounted;
after(() => mounted?.unmount());

const click = async (id) => {
  document.getElementById(id).click();
  await sleep(20);
};
const titleBox = () => document.querySelector('textarea[aria-label="Title"]');
const type = async (text) => {
  Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, "value").set.call(titleBox(), text);
  titleBox().dispatchEvent(new dom.window.Event("input", { bubbles: true }));
  await sleep(20);
};
const saveNow = async () => {
  window.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "s", ctrlKey: true }));
  await sleep(20);
};
const footer = () => document.querySelector("footer").textContent;

/** A fresh editor with post "a" open. */
async function start() {
  mounted?.unmount();
  await sleep(20); // it saves on the way out; let that land before the reset
  held.clear();
  waiting.length = 0;
  failSaves = false;
  disk.clear();
  for (const id of ["a", "b"]) disk.set(id, blank(id));
  localStorage.clear();
  mounted = module.createRoot(document.getElementById("root"));
  mounted.render(module.createElement(module.Editor, { goSettings() {}, goBuffer() {}, openId: "a" }));
  await sleep(50);
  assert.equal(titleBox().value, "a");
}

async function typeDuringSave() {
  await start();
  await type("first");
  held.add("Save");
  await saveNow();
  await type("first and more");
  await release("Save");
}

test("a save that returns after newer typing doesn't say Saved", async () => {
  await typeDuringSave();
  assert.match(footer(), /Unsaved changes/);
});

test("switching posts keeps text typed during a save", async () => {
  await typeDuringSave();
  await click("open-b");
  assert.equal(titleBox().value, "b");
  assert.equal(disk.get("a").title, "first and more");
});

test("a new post keeps text typed during a save", async () => {
  await typeDuringSave();
  await click("new");
  assert.equal(titleBox().value, "new");
  assert.equal(disk.get("a").title, "first and more");
});

for (const [what, call, button, shown] of [
  ["the other post loads", "Get", "open-b", "b"],
  ["a new post is created", "Create", "new", "new"],
  ["the same post reloads", "Get", "open-a", "typed late"],
]) {
  test(`text typed while ${what} is saved`, async () => {
    await start();
    held.add(call);
    await click(button);
    await type("typed late");
    await release(call);
    assert.equal(disk.get("a").title, "typed late");
    assert.equal(titleBox().value, shown);
  });
}

test("a post whose save fails stays open", async () => {
  await start();
  failSaves = true;
  await type("precious");
  await click("open-b");
  assert.equal(titleBox().value, "precious");
  await click("new");
  assert.equal(titleBox().value, "precious");
  assert.match(footer(), /disk full/);
});
