// Finds what breaks for lack of space: walks through the app in a browser, on
// every width from a phone to a wide screen, in both languages, light and
// dark, and says what sticks out of its card, is cut off, overlaps, or makes
// the page scroll sideways. Run against a running app:
//
//   node scripts/space.mjs --url http://127.0.0.1:5179 --email you@example.com --password ... [/models /try ...]
//
// Options: --widths 1440,390  --langs en,id  --dark (dark too)  --pictures DIR  --open (opens every closed part)
// Without paths it takes every page it can reach from the menu, and one of
// each kind of thing: a model, a dataset, a run and so on.
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";

const args = process.argv.slice(2), opt = {}, paths = [];
for (let i = 0; i < args.length; i++) {
  if (!args[i].startsWith("--")) paths.push(args[i]);
  else if (["--dark", "--open"].includes(args[i])) opt[args[i].slice(2)] = true;
  else opt[args[i].slice(2)] = args[++i];
}
const url = opt.url ?? "http://127.0.0.1:5179";
const widths = (opt.widths ?? "1440,1280,1024,768,390,360").split(",").map(Number);
const langs = (opt.langs ?? "en,id").split(",");
const require = createRequire(import.meta.url);
const { chromium } = require("playwright");

// What is wrong on the page as it stands.
const wrong = () => {
  const out = new Set(), W = innerWidth, doc = document.documentElement;
  const name = (e) => (e.getAttribute("aria-label") || e.innerText || e.value || e.tagName).trim().slice(0, 60).replace(/\s+/g, " ");
  const seen = (e) => { const r = e.getBoundingClientRect(), s = getComputedStyle(e); return r.width > 2 && r.height > 2 && s.visibility !== "hidden" && s.opacity !== "0"; };
  const scrolls = (e) => e.closest('[role="region"][tabindex="0"], .k-wide, .mantine-ScrollArea-viewport, .mantine-Table-scrollContainer, pre, .cm-scroller, .cm-editor, svg, canvas, [data-may-scroll]');
  if (doc.scrollWidth > W + 1) {
    const far = [...document.querySelectorAll("body *")].filter((e) => seen(e) && !scrolls(e) && e.getBoundingClientRect().right > W + 1).pop();
    out.add(`page scrolls sideways by ${doc.scrollWidth - W}${far ? " because of: " + name(far) : ""}`);
  }
  const root = document.querySelector('[role="dialog"]') ?? document;
  for (const card of root.querySelectorAll(".m-card, .k-box, .k-line, .k-pick, .k-entry, .m-paper, [role=dialog]")) {
    if (!seen(card)) continue;
    const c = card.getBoundingClientRect();
    for (const e of card.querySelectorAll("*")) {
      if (!seen(e) || scrolls(e) || ["absolute", "fixed"].includes(getComputedStyle(e).position)) continue;
      const r = e.getBoundingClientRect();
      if (r.right > c.right + 1 || r.left < c.left - 1 || r.bottom > c.bottom + 2) { out.add(`sticks out of "${name(card)}": ${name(e)}`); break; }
    }
  }
  for (const e of root.querySelectorAll("button, a, b, h1, h2, h3, p, span, label, td, th, dd, dt, li, input, select")) {
    if (!seen(e) || e.closest("svg, .cm-editor, [data-may-cut]")) continue;
    const s = getComputedStyle(e);
    // Text cut off without three dots, or a button whose words don't fit.
    if (/hidden|clip/.test(s.overflowX) && e.scrollWidth > e.clientWidth + 2 && s.textOverflow !== "ellipsis" && e.clientWidth > 8 && e.innerText?.trim() && !/INPUT|SELECT/.test(e.tagName)) out.add(`cut off: ${name(e)}`);
    if (/hidden|clip/.test(s.overflowY) && e.scrollHeight > e.clientHeight + 3 && e.clientHeight > 8 && s.webkitLineClamp === "none" && /BUTTON|A|B|SPAN|P|H1|H2|H3/.test(e.tagName)) out.add(`cut off below: ${name(e)}`);
    if (e.tagName === "SELECT" && !e.multiple) continue;
    // Words broken into single letters: a column squeezed to nothing.
    if (e.childElementCount === 0 && e.innerText?.trim().length > 6 && e.clientWidth > 0 && e.getBoundingClientRect().width < 34 && e.getBoundingClientRect().height > 60) out.add(`squeezed: ${name(e)}`);
  }
  // Words that end outside the part around them that hides what sticks out,
  // with or without three dots. data-may-cut marks where that is meant.
  const words = document.createTreeWalker(root === document ? document.body : root, NodeFilter.SHOW_TEXT), range = document.createRange();
  while (words.nextNode()) {
    const n = words.currentNode, e = n.parentElement;
    if (!n.data.trim() || !e || !seen(e) || scrolls(e) || e.closest("[data-may-cut], .truncate, style, script, td, option, .mantine-VisuallyHidden-root")) continue;
    // A short word broken over two lines, because its column is too narrow
    // (not a part of an address or of a name like tool_wear_min).
    for (const m of n.data.matchAll(/(?<![\p{L}\p{N}_@/.:-])[\p{L}\p{N}]{3,14}(?![\p{L}\p{N}_@/-]|[.:][\p{L}\p{N}])/gu)) { range.setStart(n, m.index); range.setEnd(n, m.index + m[0].length); const q = range.getClientRects(); if (q.length > 1 && q[q.length - 1].top > q[0].top + 4) { out.add(`word broken: ${m[0]} in "${name(e)}"`); break; } }
    // Spaces at the end of a line may hang over; only what can be read counts.
    const r = { left: Infinity, right: -Infinity }; for (const m of [...n.data.matchAll(/\S+/g)].slice(0, 400)) { range.setStart(n, m.index); range.setEnd(n, m.index + m[0].length); for (const q of range.getClientRects()) { r.left = Math.min(r.left, q.left); r.right = Math.max(r.right, q.right); } }
    if (!(r.right - r.left > 3)) continue;
    for (let a = e, i = 0; a && i < 4; a = a.parentElement, i++) {
      if (getComputedStyle(a).position === "absolute") break;
      if (!/hidden|clip/.test(getComputedStyle(a).overflowX)) continue;
      const c = a.getBoundingClientRect(); if (c.width > 8 && (r.right > c.right + 2 || r.left < c.left - 2)) out.add(`words cut off: ${name(e)}`); break;
    }
  }
  // Fields whose hint or picked words are longer than the field.
  const pen = document.createElement("canvas").getContext("2d");
  for (const e of root.querySelectorAll("input, select")) {
    const text = e.tagName === "SELECT" ? e.selectedOptions[0]?.text : e.value ? (e.getAttribute("aria-haspopup") === "listbox" ? e.value : "") : e.placeholder;
    if (!text || !seen(e) || e.closest("[data-may-cut]")) continue;
    const s = getComputedStyle(e); pen.font = `${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
    if (pen.measureText(text).width > e.getBoundingClientRect().width - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) + 2) out.add(`field too short for its words: ${text}`);
  }
  // A short button that still needs two lines, where there is room for one.
  if (innerWidth >= 1024) for (const e of root.querySelectorAll(".mantine-Button-label")) {
    if (!seen(e) || e.innerText.length > 32) continue;
    range.selectNodeContents(e);
    if (new Set([...range.getClientRects()].filter((r) => r.width > 1).map((r) => Math.round(r.top / 8))).size > 1 && e.scrollHeight > 1.7 * parseFloat(getComputedStyle(e).lineHeight)) out.add(`button on two lines: ${name(e)}`);
  }
  // Buttons and fields lying on top of each other.
  const hits = [...root.querySelectorAll("button, a[href], input:not([type=hidden]), select, textarea")].filter((e) => seen(e) && !e.closest('.cm-editor, svg, .mantine-AppShell-footer, .mantine-AppShell-header, .mantine-AppShell-navbar, [role="slider"]') && !/Checkbox|Radio|Switch|Slider|Segmented|Chip/.test(e.className));
  for (let i = 0; i < hits.length && i < 400; i++) for (let j = i + 1; j < hits.length && j < i + 12; j++) {
    const a = hits[i], b = hits[j]; if (a.contains(b) || b.contains(a) || a.parentElement?.contains(b) && getComputedStyle(b).position === "absolute") continue;
    if (a.closest("[data-position]") || b.closest("[data-position]")) continue;
    const r = a.getBoundingClientRect(), q = b.getBoundingClientRect();
    const w = Math.min(r.right, q.right) - Math.max(r.left, q.left), h = Math.min(r.bottom, q.bottom) - Math.max(r.top, q.top);
    if (w > 4 && h > 4) out.add(`on top of each other: ${name(a)} / ${name(b)}`);
  }
  // Cards side by side that end at different heights.
  for (const row of root.querySelectorAll(".k-side, .k-grid")) {
    const k = [...row.children].filter(seen);
    for (let i = 1; i < k.length; i++) { const a = k[i - 1].getBoundingClientRect(), b = k[i].getBoundingClientRect(); if (Math.abs(a.top - b.top) < 3 && Math.abs(a.height - b.height) > 3) out.add(`not equally high: ${name(k[i - 1])} ${a.height | 0} / ${name(k[i])} ${b.height | 0}`); }
  }
  // A cell whose words run into the next column.
  for (const e of root.querySelectorAll("td, th")) {
    if (!seen(e) || /hidden|clip/.test(getComputedStyle(e).overflowX)) continue;
    const c = e.getBoundingClientRect(); range.selectNodeContents(e);
    if ([...range.getClientRects()].some((q) => q.width > 1 && (q.right > c.right + 1 || q.left < c.left - 1))) out.add(`runs into the next column: ${name(e)}`);
  }
  // A card with a large hole in the middle: its parts pulled apart.
  for (const card of root.querySelectorAll(".m-card, .k-box, .k-side > *")) {
    const k = [...card.children].filter(seen).map((e) => [e, e.getBoundingClientRect()]).sort((a, b) => a[1].top - b[1].top);
    let low = -Infinity; for (const [e, r] of k) { if (low > -Infinity && r.top - low > 220) out.add(`large hole in "${name(card)}" above: ${name(e)}`); low = Math.max(low, r.bottom); }
  }
  if (/Can't reach the server|Something went wrong|Terjadi kesalahan/.test(document.body.innerText)) out.add("the page did not open");
  const t = document.body.innerText.match(/.*(\bundefined\b|\bNaN\b|\[object |\{[a-z]\w*\}).*/); if (t) out.add("odd text: " + t[0].slice(0, 100));
  return [...out];
};

const b = await chromium.launch();
async function enter(w, lang, dark) {
  const c = await b.newContext({ viewport: { width: w, height: 900 }, colorScheme: dark ? "dark" : "light" });
  await c.addInitScript(([l, d]) => { localStorage.setItem("mimir.lang", l); localStorage.setItem("mantine-color-scheme-value", d ? "dark" : "light"); }, [lang, dark]);
  const p = await c.newPage();
  if (opt.email) {
    await p.goto(url + "/sign-in"); await p.locator("input[type=email]").first().fill(opt.email); await p.locator("input[type=password]").first().fill(opt.password);
    await p.keyboard.press("Enter"); await p.waitForURL((u) => !u.pathname.startsWith("/sign-in"), { timeout: 15000 });
  }
  return p;
}
// Everything the pages link to, one of each kind.
async function walk() {
  const p = await enter(1280, "en", false), todo = ["/"], got = new Set(), kinds = new Set();
  const kind = (u) => { const [path, search = ""] = u.split("?"); return path.replace(/[0-9a-f]{8}-[0-9a-f-]{27,}|\/[0-9a-f]{20,}/g, "/*") + "?" + [...new URLSearchParams(search).keys()].sort().join(","); };
  while (todo.length && got.size < 160) {
    const path = todo.shift(); if (kinds.has(kind(path))) continue; kinds.add(kind(path)); got.add(path);
    await p.goto(url + path).catch(() => {}); await p.waitForLoadState("networkidle", { timeout: 6000 }).catch(() => {});
    for (const h of await p.evaluate(() => [...document.querySelectorAll("a[href^='/']")].map((a) => a.getAttribute("href")))) if (!/^\/(docs|api|dav|downloads|v1)\b/.test(h)) todo.push(h.split("#")[0]);
  }
  await p.context().close(); return [...got];
}
const pages = paths.length ? paths : await walk();
if (opt.pictures) mkdirSync(opt.pictures, { recursive: true });
console.log(`${pages.length} pages, ${widths.join(", ")} wide, ${langs.join(" and ")}`);
const jobs = []; for (const lang of langs) for (const dark of opt.dark ? [false, true] : [false]) for (const w of dark ? widths.filter((w) => w === 1280 || w === 390) : widths) jobs.push([w, lang, dark]);
const found = new Map();
await Promise.all([1, 2, 3].map(async () => {
  for (;;) {
    const job = jobs.shift(); if (!job) break; const [w, lang, dark] = job, p = await enter(w, lang, dark), errs = [];
    p.on("pageerror", (e) => errs.push("error: " + String(e).slice(0, 160)));
    for (const path of pages) {
      errs.length = 0; await p.goto(url + path).catch((e) => errs.push("did not open: " + String(e).slice(0, 80))); await p.waitForLoadState("networkidle", { timeout: 6000 }).catch(() => {}); await p.waitForTimeout(250);
      await p.locator("h1, h2").first().waitFor({ timeout: 6000 }).catch(() => errs.push("the page stays empty"));
      if (opt.open) { await p.evaluate(() => document.querySelectorAll('.k-fold-head[aria-expanded="false"]').forEach((e) => e.click())); await p.waitForTimeout(350); }
      const bad = [...errs, ...await p.evaluate(wrong).catch((e) => [String(e).slice(0, 120)])];
      for (const x of bad) { const k = path + "\n   " + x; found.set(k, [...(found.get(k) ?? []), `${w}${lang === "en" ? "" : " " + lang}${dark ? " dark" : ""}`]); }
      if (opt.pictures) await p.screenshot({ path: `${opt.pictures}/${path.replace(/[^\w]+/g, "_").slice(0, 80) || "home"}-${w}-${lang}${dark ? "-dark" : ""}.png`, fullPage: true }).catch(() => {});
    }
    await p.context().close();
  }
}));
await b.close();
for (const [k, at] of [...found].sort()) console.log(`${k}   (${at.join(", ")})`);
console.log(`${found.size} things to fix`); process.exit(found.size ? 1 : 0);
