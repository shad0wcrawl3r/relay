// Run with `npm test`. Vite loads the TypeScript, whatever Node this is.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { runnerImport } from "vite";

// DOMPurify binds to the window that exists when it's first imported.
globalThis.window = new JSDOM("").window;
const { cleanPlaneHTML, cleanPreviewHTML } = (await runnerImport("./src/lib/sanitize.ts", { configFile: false })).module;

const HOSTILE =
  '<p>hi</p><style>body{display:none}</style><img src="https://tracker.example/p.gif">' +
  '<form action="https://evil.example/login"><input name="pw" type="password"><button>Sign in again</button></form>' +
  '<div style="position:fixed;inset:0;z-index:999;background:url(https://tracker.example/b)">x</div>' +
  '<div class="fixed inset-0 z-50">cover</div><table background="https://tracker.example/t"><tr><td>c</td></tr></table>' +
  '<video poster="https://tracker.example/v"></video><picture><source srcset="https://tracker.example/s"></picture>' +
  '<map name="m"><area href="https://evil.example/a"></map>';

const RESTYLES = /<(style|form|button|area|map)\b|type="password"|\sstyle=|z-50|background=/;

test("Plane HTML can't restyle the app, show a form or load anything", () => {
  const out = cleanPlaneHTML(HOSTILE);
  assert.doesNotMatch(out, RESTYLES);
  assert.doesNotMatch(out, /tracker\.example|<(img|input|video|source)\b/);
  assert.match(out, /<p>hi<\/p>/);
});

test("Plane formatting, checklists and inline images survive", () => {
  const list = '<ul data-type="taskList"><li data-type="taskItem" data-checked="true"><div><p>done</p></div></li></ul>';
  assert.equal(cleanPlaneHTML(list), list);
  const text = '<h2>T</h2><p><strong>a</strong> <a href="https://example.com">l</a></p><pre><code>x</code></pre>';
  assert.equal(cleanPlaneHTML(text), text);
  assert.equal(cleanPlaneHTML('<img src="data:image/png;base64,AA==">'), '<img src="data:image/png;base64,AA==">');
  assert.equal(cleanPlaneHTML('<img src="//tracker.example/x" alt="chart">'), "[image: chart]");
});

test("the article preview can't restyle the app or show a form", () => {
  assert.doesNotMatch(cleanPreviewHTML(HOSTILE), RESTYLES);
});

test("the article preview keeps images, its own classes and task lists", () => {
  const html = '<figure class="img-placeholder"><figcaption>c</figcaption></figure><img src="https://example.com/a.png">';
  assert.equal(cleanPreviewHTML(html), html);
  assert.match(cleanPreviewHTML('<input checked="" type="checkbox"> done'), /type="checkbox"/);
});

test("index.html blocks form submission", () => {
  const page = new JSDOM(readFileSync(new URL("../index.html", import.meta.url), "utf8")).window.document;
  const csp = page.querySelector('meta[http-equiv="Content-Security-Policy"]')?.getAttribute("content") ?? "";
  assert.match(csp, /form-action 'none'/);
});
