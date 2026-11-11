import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";

// ---------- types (mirror src-tauri) ----------
type Settings = {
  device: string; fontPath: string; fontSize: number; lineHeight: number; margin: number; align: string;
  wordSpacing: number; darkness: number; twoBit: boolean; dither: boolean; orientation: number; darkMode: boolean;
  fullBleedCover: boolean; progress: string; progressText: string; wordPenalty: number; tccPenalty: number;
};
type Report = { lines: number; space: number; word: number; tcc: number; forced: number; para_end: number; samples: [number, number, string][] };
type Info = { title: string; author: string; width: number; height: number; pages: number; chapters: [string, number][]; chapterIds: number[]; report: Report };
type Issue = { key: string; type: "encoding" | "spelling" | "unknown"; original: string; suggestions: string[]; count: number; contexts: [string, string, string, number, number][] };
type Decision = { action: "replace" | "dictionary" | "ignore"; original: string; replacement?: string };
type Library = { books: { title: string; author: string; path: string }[]; current: number; issues: Issue[] | null; errors?: string[] };

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
function el<K extends keyof HTMLElementTagNameMap>(tag: K, props: Record<string, unknown> = {}, ...kids: (Node | string)[]): HTMLElementTagNameMap[K] {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...kids);
  return e;
}
const status = (s: string) => ($("status").textContent = s);
const ms = (t: number) => `${Math.round(t)} ms`;

// ---------- settings ----------
const DEFAULTS: Settings = {
  device: "x4", fontPath: "C:/Windows/Fonts/LeelawUI.ttf", fontSize: 22, lineHeight: 160, margin: 16, align: "justify",
  wordSpacing: 100, darkness: 1, twoBit: true, dither: true, orientation: 0, darkMode: false, fullBleedCover: true,
  progress: "bottom", progressText: "page", wordPenalty: 20, tccPenalty: 600,
};
let S: Settings = loadSettings();
function loadSettings(): Settings {
  try {
    return { ...DEFAULTS, ...JSON.parse(localStorage.getItem("settings") ?? "{}") };
  } catch {
    return { ...DEFAULTS };
  }
}

type Ctl = { key: keyof Settings; label?: string; hint?: string } & (
  | { kind: "range"; min: number; max: number; step: number; unit: string }
  | { kind: "seg"; options: [string | number | boolean, string][] }
  | { kind: "toggle" }
  | { kind: "font" }
);
const PANEL: [string, Ctl[]][] = [
  ["Device", [
    { key: "device", kind: "seg", options: [["x4", "X4"], ["x4pro", "X4 Pro"], ["x3", "X3"]] },
    { key: "orientation", label: "Rotation", kind: "seg", options: [[0, "0°"], [90, "90°"], [180, "180°"], [270, "270°"]] },
  ]],
  ["Font", [
    { key: "fontPath", kind: "font" },
    { key: "fontSize", label: "Size", kind: "range", min: 12, max: 48, step: 1, unit: " px" },
    { key: "darkness", label: "Weight", kind: "range", min: 0, max: 4, step: 0.25, unit: "" },
    { key: "wordSpacing", label: "Word spacing", kind: "range", min: 50, max: 200, step: 5, unit: "%" },
  ]],
  ["Layout", [
    { key: "lineHeight", label: "Line height", kind: "range", min: 100, max: 250, step: 5, unit: "%" },
    { key: "margin", label: "Margins", kind: "range", min: 0, max: 60, step: 1, unit: " px" },
    { key: "align", label: "Align", kind: "seg", options: [["left", "Left"], ["justify", "Justify"], ["center", "Center"], ["right", "Right"]] },
  ]],
  ["Thai line breaking", [
    { key: "wordPenalty", label: "Word break cost", kind: "range", min: 0, max: 200, step: 5, unit: "" },
    { key: "tccPenalty", label: "Cluster (TCC) break cost", kind: "range", min: 50, max: 3000, step: 50, unit: "",
      hint: "Higher cost = that break is used less. A cluster itself is never split." },
  ]],
  ["Output", [
    { key: "twoBit", kind: "seg", options: [[false, "1-bit · XTC"], [true, "2-bit · XTCH"]] },
    { key: "dither", label: "Dither images", kind: "toggle" },
    { key: "darkMode", label: "Dark mode", kind: "toggle" },
    { key: "fullBleedCover", label: "Full-bleed cover", kind: "toggle" },
  ]],
  ["Progress bar", [
    { key: "progress", kind: "seg", options: [["off", "Off"], ["bottom", "Bottom"], ["top", "Top"]] },
    { key: "progressText", label: "Label", kind: "seg", options: [["page", "Page"], ["percent", "%"], ["chapter", "Chapter"], ["none", "None"]] },
  ]],
];
const refreshers: (() => void)[] = [];
const set = (key: keyof Settings, v: unknown) => {
  (S as Record<string, unknown>)[key] = v;
  changed();
};

function control(c: Ctl): HTMLElement {
  const row = el("div", { className: "ctl" });
  if (c.kind === "range") {
    const out = el("output");
    const input = el("input", { type: "range", min: String(c.min), max: String(c.max), step: String(c.step), ariaLabel: c.label });
    input.oninput = () => set(c.key, +input.value);
    refreshers.push(() => {
      input.value = String(S[c.key]);
      out.textContent = `${S[c.key]}${c.unit}`;
    });
    row.append(el("div", { className: "ctl-label" }, c.label ?? "", out), input);
  } else if (c.kind === "seg") {
    if (c.label) row.append(el("div", { className: "ctl-label" }, c.label));
    row.append(
      el("div", { className: "seg", role: "group" }, ...c.options.map(([v, label]) => {
        const b = el("button", { type: "button", onclick: () => set(c.key, v) }, label);
        refreshers.push(() => b.classList.toggle("on", S[c.key] === v));
        return b;
      })),
    );
  } else if (c.kind === "toggle") {
    const cb = el("input", { type: "checkbox", onchange: () => set(c.key, cb.checked) });
    refreshers.push(() => (cb.checked = S[c.key] as boolean));
    row.append(el("label", { className: "toggle" }, cb, c.label ?? ""));
  } else {
    const select = el("select", { ariaLabel: "Font", onchange: () => set("fontPath", select.value) });
    const path = el("div", { className: "font-path" });
    const browse = el("button", { type: "button", onclick: pickFont }, "Browse…");
    refreshers.push(() => {
      if (![...select.options].some((o) => o.value === S.fontPath)) select.append(new Option(S.fontPath.split("/").pop() ?? S.fontPath, S.fontPath));
      select.value = S.fontPath;
      path.textContent = S.fontPath;
    });
    invoke<[string, string][]>("thai_fonts").then((fonts) => {
      select.replaceChildren(...fonts.map(([name, p]) => new Option(name, p)));
      refresh();
    });
    row.append(el("div", { className: "ctl-label" }, "Typeface (Thai fonts installed)"), el("div", { className: "font-row" }, select, browse), path);
  }
  if (c.hint) row.append(el("p", { className: "hint" }, c.hint));
  return row;
}

async function pickFont() {
  const p = await open({ title: "Choose a font", filters: [{ name: "Fonts", extensions: ["ttf", "otf", "ttc"] }] });
  if (typeof p === "string") set("fontPath", p.split(String.fromCharCode(92)).join("/"));
}

function refresh() {
  refreshers.forEach((f) => f());
}
function changed() {
  try {
    localStorage.setItem("settings", JSON.stringify(S));
  } catch {}
  refresh();
  relayout();
}
$("settings").append(
  ...PANEL.map(([title, ctls]) => el("section", {}, el("h3", {}, title), ...ctls.map(control))),
  el("button", { className: "link", onclick: () => { S = { ...DEFAULTS }; changed(); } }, "Reset to defaults"),
);
refresh();

// ---------- library & preview ----------
let lib: Library | null = null;
let info: Info | null = null;
let cur = 0;
let busy = false;
let again = false;

function setLibrary(l: Library) {
  lib = l;
  const has = l.books.length > 0;
  $<HTMLSelectElement>("books").replaceChildren(...(has ? l.books.map((b, i) => new Option(b.title || b.path.split("/").pop() || `Book ${i + 1}`, String(i))) : [new Option("No book open")]));
  $<HTMLSelectElement>("books").value = String(l.current);
  for (const id of ["books", "closeBook", "export", "exportPage", "exportAll"]) $<HTMLButtonElement>(id).disabled = !has;
  $<HTMLButtonElement>("exportAll").disabled = l.books.length < 2;
  setIssues(l.issues ?? []);
  if (!has) {
    info = null;
    $<HTMLCanvasElement>("page").getContext("2d")!.clearRect(0, 0, 9999, 9999);
    $("pos").textContent = "0 / 0";
  }
  if (l.errors?.length) status(l.errors.join(" · "));
}

/** Coalesces rapid slider input: at most one layout in flight, then one more with the latest settings. */
async function relayout() {
  if (!lib?.books.length) return;
  if (busy) {
    again = true;
    return;
  }
  busy = true;
  try {
    const t = performance.now();
    info = await invoke<Info>("layout", { settings: S });
    const t1 = performance.now();
    $<HTMLSelectElement>("chapters").replaceChildren(...info.chapters.map(([title, p]) => new Option(title, String(p))));
    renderReport();
    await show(cur);
    status(`${info.title || "Untitled"} · ${info.pages} pages · layout ${ms(t1 - t)} · page ${ms(performance.now() - t1)}`);
  } catch (e) {
    status(String(e));
  }
  busy = false;
  if (again) {
    again = false;
    relayout();
  }
}

async function show(n: number) {
  if (!info) return;
  cur = Math.max(0, Math.min(n, info.pages - 1));
  const gray = new Uint8Array(await invoke<ArrayBuffer>("page", { n: cur, overlay: $<HTMLInputElement>("overlay").checked }));
  const c = $<HTMLCanvasElement>("page");
  c.width = info.width;
  c.height = info.height;
  const img = new ImageData(info.width, info.height);
  const px = new Uint32Array(img.data.buffer);
  for (let i = 0; i < gray.length; i++) px[i] = 0xff000000 | (gray[i] * 0x010101);
  c.getContext("2d")!.putImageData(img, 0, 0);
  $("pos").textContent = `${cur + 1} / ${info.pages}`;
  const chapter = info.chapters.filter(([, p]) => p <= cur).pop();
  if (chapter) $<HTMLSelectElement>("chapters").value = String(chapter[1]);
}

$("open").onclick = async () => {
  const picked = await open({ multiple: true, filters: [{ name: "EPUB", extensions: ["epub"] }] });
  const paths = picked === null ? [] : Array.isArray(picked) ? picked : [picked];
  if (!paths.length) return;
  status(`Reading, segmenting and checking ${paths.length} book${paths.length > 1 ? "s" : ""}…`);
  try {
    setLibrary(await invoke<Library>("open_books", { paths }));
    cur = 0;
    await relayout();
  } catch (e) {
    status(String(e));
  }
};
$("books").onchange = async () => {
  setLibrary(await invoke<Library>("select_book", { index: +$<HTMLSelectElement>("books").value }));
  cur = 0;
  relayout();
};
$("closeBook").onclick = async () => {
  if (!lib) return;
  setLibrary(await invoke<Library>("remove_book", { index: lib.current }));
  cur = 0;
  relayout();
};

const ext = () => (S.twoBit ? "xtch" : "xtc");
$("export").onclick = async () => {
  if (!info) return;
  const path = await save({ defaultPath: `${info.title || "book"}.${ext()}`, filters: [{ name: ext().toUpperCase(), extensions: [ext()] }] });
  if (!path) return;
  status("Exporting…");
  const t = performance.now();
  try {
    await invoke("export", { path });
    status(`Saved ${path} · ${info.pages} pages · ${ms(performance.now() - t)}`);
  } catch (e) {
    status(String(e));
  }
};
$("exportPage").onclick = async () => {
  if (!info) return;
  const e = S.twoBit ? "xth" : "xtg";
  const path = await save({ defaultPath: `${info.title || "page"}-p${cur + 1}.${e}`, filters: [{ name: e.toUpperCase(), extensions: [e] }] });
  if (!path) return;
  try {
    await invoke("export_page", { n: cur, path });
    status(`Saved page ${cur + 1} to ${path}`);
  } catch (err) {
    status(String(err));
  }
};
$("exportAll").onclick = async () => {
  const dir = await open({ directory: true, title: "Export every open book into…" });
  if (typeof dir !== "string") return;
  status("Exporting all books…");
  const t = performance.now();
  try {
    const files = await invoke<string[]>("export_all", { dir, settings: S });
    status(`Saved ${files.length} books to ${dir} · ${ms(performance.now() - t)}`);
    relayout();
  } catch (e) {
    status(String(e));
  }
};

$("prev").onclick = () => show(cur - 1);
$("next").onclick = () => show(cur + 1);
$<HTMLSelectElement>("chapters").onchange = (e) => show(+(e.target as HTMLSelectElement).value);
$("overlay").onchange = () => show(cur);

// ---------- in-app text fixes: chapter titles and paragraph text ----------
/** Small modal editor; resolves to the new text, "" to restore the original, or null when cancelled. */
function editText(title: string, value: string, hint: string, multiline: boolean): Promise<string | null> {
  const dialog = $<HTMLDialogElement>("saved");
  const input = multiline ? el("textarea", { value, rows: 8, lang: "th" }) : el("input", { value, lang: "th" });
  return new Promise((resolve) => {
    let result: string | null = null;
    const done = (v: string | null) => { result = v; dialog.close(); };
    dialog.onclose = () => resolve(result);
    input.onkeydown = (e) => {
      if (e.key === "Enter" && (!multiline || e.ctrlKey)) { e.preventDefault(); done(input.value.trim()); }
    };
    dialog.replaceChildren(
      el("h2", {}, title),
      el("p", { className: "hint" }, hint),
      input,
      el("div", { className: "dialog-actions" },
        el("button", { className: "ghost", onclick: () => done("") }, "Restore original"),
        el("span", { className: "spacer" }),
        el("button", { onclick: () => done(null) }, "Cancel"),
        el("button", { className: "primary", onclick: () => done(input.value.trim()) }, "Save")),
    );
    dialog.showModal();
    input.focus();
  });
}

/** Saves a title or paragraph override (plus any review decisions not applied yet, which a re-read would drop). */
function saveOverride(kind: "title" | "edit", key: string, text: string, label: string) {
  const own = text ? { action: kind, original: key, replacement: text } : { action: "forget", kind, original: key };
  return applyReview([...decisions.values(), own], label);
}

$("renameChapter").onclick = async () => {
  const sel = $<HTMLSelectElement>("chapters");
  if (!info || sel.selectedIndex < 0) return;
  const id = info.chapterIds[sel.selectedIndex];
  const text = await editText("Rename chapter", sel.options[sel.selectedIndex].text, "Shown in the chapter list and the device's table of contents. Restore original goes back to the book's own title.", false);
  if (text !== null) await saveOverride("title", String(id), text, "Renaming chapter…");
};

$("page").ondblclick = async (e) => {
  if (!info) return;
  const c = e.currentTarget as HTMLCanvasElement;
  const r = c.getBoundingClientRect();
  const y = ((e.clientY - r.top - c.clientTop) * c.height) / c.clientHeight;
  const hit = await invoke<{ chapter: number; block: number; text: string } | null>("hit", { n: cur, y });
  if (!hit) return status("No text there. Double-click a line of text to edit its paragraph.");
  const text = await editText("Edit paragraph", hit.text, "Fix what the review missed. Ctrl+Enter saves. Restore original undoes your edit of this paragraph.", true);
  if (text !== null && text !== hit.text) await saveOverride("edit", `${hit.chapter}:${hit.block}`, text, "Saving paragraph…");
};

// ---------- tabs ----------
let tab = "preview";
function switchTab(name: string) {
  tab = name;
  document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((b) => b.classList.toggle("on", b.dataset.tab === name));
  for (const v of ["preview", "review", "report"]) $(v).hidden = v !== name;
  if (name === "review") (document.querySelector(".card:not(.done)") as HTMLElement | null)?.focus();
}
document.querySelectorAll<HTMLButtonElement>(".tabs button").forEach((b) => (b.onclick = () => switchTab(b.dataset.tab!)));

document.addEventListener("keydown", (e) => {
  const t = e.target;
  const typing = t instanceof Element && t.matches("input:not([type=checkbox]):not([type=range]), select, textarea");
  if (tab === "preview" && !typing) {
    if (e.key === "ArrowRight" || e.key === "PageDown") show(cur + 1);
    if (e.key === "ArrowLeft" || e.key === "PageUp") show(cur - 1);
  }
  if (tab === "review" && !typing && (e.ctrlKey || e.metaKey)) {
    const k = e.key.toLowerCase();
    if (k === "z" && !e.shiftKey) undo();
    else if (k === "y" || (k === "z" && e.shiftKey)) redo();
    else return;
    e.preventDefault();
  }
});

// ---------- TCC report ----------
function renderReport() {
  if (!info) return;
  const r = info.report;
  const breaks = Math.max(1, r.lines - r.para_end);
  const pct = (n: number) => `${((100 * n) / breaks).toFixed(1)}%`;
  const rows: [string, number, string][] = [
    ["At a space", r.space, "c0"],
    ["Between Thai words", r.word, "c1"],
    ["Inside a word, at a TCC", r.tcc, "c2"],
    ["Overflow, no legal break fits", r.forced, "c3"],
  ];
  const inside = r.tcc + r.forced;
  $("reportTab").textContent = inside ? `TCC report (${inside})` : "TCC report";
  $("reportBody").replaceChildren(
    el("div", { className: "stats" }, ...rows.map(([label, n, c]) => el("div", { className: "stat" }, el("div", { className: "v" }, pct(n)), el("div", { className: "k" }, el("i", { className: `sw ${c}` }), `${label} · ${n}`)))),
    el("div", { className: "bar", title: "Where lines end" }, ...rows.filter(([, n]) => n).map(([label, n, c]) => el("span", { className: c, style: `flex:${n}`, title: `${label}: ${n}` }))),
    el("p", { className: "hint" }, `${r.lines} lines in ${info.pages} pages. ${r.para_end} end a paragraph; percentages are of the other ${breaks} line ends.`),
    el("h3", {}, `Lines that break inside a word (${inside})`),
    r.samples.length
      ? el("ol", { className: "samples" }, ...r.samples.map(([p, cls, snip]) => {
          const at = snip.lastIndexOf("|");
          return el("li", {},
            el("button", { className: "ghost", onclick: () => { $<HTMLInputElement>("overlay").checked = true; switchTab("preview"); show(p); } }, `page ${p + 1}`),
            el("span", { className: "tag" }, cls === 2 ? "TCC" : "overflow"),
            el("span", { lang: "th" }, snip.slice(0, at), el("span", { className: "brk" }), snip.slice(at + 1)));
        }))
      : el("p", { className: "hint" }, "None. Every line breaks at a space or between words."),
    el("p", { className: "hint" }, "Fewer breaks inside words: raise the cluster break cost or lower the word break cost (Thai line breaking)."),
  );
}

// ---------- miswording review (the app suggests, the human decides) ----------
type Change = { key: string; before?: Decision; after?: Decision };
let issues: Issue[] = [];
const decisions = new Map<string, Decision>();
let history: Change[][] = [];
let future: Change[][] = [];
const rv = { search: "", group: "type", sort: "count", filter: "all" };
const TYPES: Record<Issue["type"], [string, string]> = {
  encoding: ["Encoding errors", "Broken mark sequences. The fix only reorders or removes marks, so it is safe to accept."],
  spelling: ["Possible typos", "Not in the dictionary, but one edit away from a common word."],
  unknown: ["Unknown words", "Names, loanwords or typos. Add real words to the dictionary so they segment correctly."],
};
const isMark = (c: string) => {
  const n = c.codePointAt(0)!;
  return n === 0x0e31 || (n >= 0x0e34 && n <= 0x0e3a) || (n >= 0x0e47 && n <= 0x0e4e);
};
const spellOut = (s: string) => [...s].map((c) => (isMark(c) ? String.fromCodePoint(0x25cc) + c : c)).join(" ");
const describe = (d: Decision) => (d.action === "replace" ? `→ ${d.replacement}` : d.action === "dictionary" ? `in dictionary: ${d.replacement || d.original}` : "ignored");

function setIssues(list: Issue[]) {
  issues = list;
  decisions.clear();
  history = [];
  future = [];
  renderReview();
}

function applyChanges(changes: Change[], side: "before" | "after") {
  for (const c of changes) {
    const d = c[side];
    if (d) decisions.set(c.key, d);
    else decisions.delete(c.key);
  }
}
function commit(changes: Change[], focusKey?: string) {
  if (!changes.length) return;
  applyChanges(changes, "after");
  history.push(changes);
  future = [];
  renderReview(focusKey);
}
function undo() {
  const c = history.pop();
  if (!c) return;
  applyChanges(c, "before");
  future.push(c);
  renderReview(c[0].key);
}
function redo() {
  const c = future.pop();
  if (!c) return;
  applyChanges(c, "after");
  history.push(c);
  renderReview(c[0].key);
}

function visible(): Issue[] {
  const q = rv.search.trim().toLowerCase();
  const list = issues.filter((it) => {
    if (rv.filter !== "all" && (rv.filter === "decided") !== decisions.has(it.key)) return false;
    return !q || it.original.includes(q) || it.suggestions.some((s) => s.includes(q)) || it.contexts.some((c) => (c[0] + c[1] + c[2]).toLowerCase().includes(q));
  });
  const first = (it: Issue) => it.contexts[0] ?? ["", "", "", 0, 0];
  const cmp: Record<string, (a: Issue, b: Issue) => number> = {
    count: (a, b) => b.count - a.count,
    alpha: (a, b) => a.original.localeCompare(b.original, "th"),
    book: (a, b) => first(a)[3] - first(b)[3] || first(a)[4] - first(b)[4],
  };
  return list.sort(cmp[rv.sort]);
}

function groups(list: Issue[]): [string, string, Issue[]][] {
  if (rv.group === "type") return (Object.keys(TYPES) as Issue["type"][]).map((t): [string, string, Issue[]] => [TYPES[t][0], TYPES[t][1], list.filter((i) => i.type === t)]).filter((g) => g[2].length);
  if (rv.group === "status") return ([["Pending", "", list.filter((i) => !decisions.has(i.key))], ["Decided", "Not saved until you press Apply.", list.filter((i) => decisions.has(i.key))]] as [string, string, Issue[]][]).filter((g) => g[2].length);
  return [["", "", list]];
}

/** Cards in on-screen order (groups flattened). */
const ordered = () => groups(visible()).flatMap((g) => g[2]);

function decide(it: Issue, action: Decision["action"] | null, value?: string) {
  const v = (value ?? "").trim();
  if (action === "replace" && (!v || v === it.original)) action = "dictionary"; // nothing to replace: keep the word
  const after: Decision | undefined = action ? { action, original: it.original, replacement: v || undefined } : undefined;
  const list = ordered();
  const next = list.slice(list.indexOf(it) + 1).find((i) => !decisions.has(i.key));
  commit([{ key: it.key, before: decisions.get(it.key), after }], action ? next?.key ?? it.key : it.key);
}

function card(it: Issue): HTMLElement {
  const d = decisions.get(it.key);
  const input = el("input", { value: d?.replacement ?? it.suggestions[0] ?? it.original, ariaLabel: "Replacement", lang: "th" });
  const c = el("article", { className: d ? "card done" : "card", tabIndex: 0 });
  c.dataset.key = it.key;
  c.append(
    el("div", { className: "card-head" },
      el("span", { className: "tag" }, it.type),
      el("b", { lang: "th" }, it.original),
      el("span", { className: "count" }, `×${it.count}`),
      el("span", { className: "chip" }, d ? describe(d) : "pending"),
      el("button", { className: "ghost", title: "Show this word in the preview", onclick: () => jump(it) }, "Go to page →")),
    // Broken mark sequences render the same as fixed ones, so spell out the code points.
    ...(it.type === "encoding" ? [el("div", { className: "codes" }, `${spellOut(it.original)}   →   ${spellOut(it.suggestions[0])}`)] : []),
    el("div", { className: "ctxs" }, ...it.contexts.map(([pre, hit, post, ch]) => el("div", { className: "ctx", lang: "th" }, el("span", { className: "loc" }, `ch ${ch + 1}`), "…" + pre, el("mark", {}, hit), post + "…"))),
    d
      ? el("div", { className: "actions" }, el("button", { onclick: () => decide(it, null) }, "Clear decision"))
      : el("div", { className: "actions" },
          ...it.suggestions.map((s) => el("button", { className: "sugg", lang: "th", onclick: () => (input.value = s) }, s)),
          input,
          el("button", { className: "primary", onclick: () => decide(it, "replace", input.value) }, "Accept"),
          el("button", { onclick: () => decide(it, "dictionary", input.value === it.original ? "" : input.value) }, "Add to dictionary"),
          el("button", { onclick: () => decide(it, "ignore") }, "Ignore")),
  );
  c.onkeydown = (e) => {
    const typing = e.target === input;
    const move = (dir: 1 | -1) => {
      const all = [...document.querySelectorAll<HTMLElement>(".card")];
      all[all.indexOf(c) + dir]?.focus();
    };
    if (e.key === "Enter" && !d) decide(it, "replace", input.value);
    else if (e.key === "ArrowDown") move(1);
    else if (e.key === "ArrowUp") move(-1);
    else if (typing || e.ctrlKey || e.metaKey) return;
    else if (e.key.toLowerCase() === "d" && !d) decide(it, "dictionary");
    else if (e.key.toLowerCase() === "i" && !d) decide(it, "ignore");
    else if (e.key.toLowerCase() === "x" && d) decide(it, null);
    else return;
    e.preventDefault();
  };
  return c;
}

function renderReview(focusKey?: string) {
  focusKey ??= (document.activeElement?.closest(".card") as HTMLElement | null)?.dataset.key; // keep focus across re-render
  const list = visible();
  const box = $("rvList");
  box.replaceChildren(
    ...groups(list).map(([title, hint, items]) =>
      el("section", { className: "group" },
        ...(title ? [el("header", {}, el("h3", {}, title), el("span", { className: "n" }, String(items.length)), el("p", { className: "hint" }, hint))] : []),
        el("div", { className: "cards" }, ...items.map(card)))),
  );
  if (!list.length) box.append(el("p", { className: "empty" }, issues.length ? "Nothing matches the search and filters." : "No issues. Every word is known and encoded correctly."));
  const pending = issues.filter((i) => !decisions.has(i.key)).length;
  $("rvCount").textContent = `${issues.length} groups · ${pending} pending · ${decisions.size} decided`;
  $("rvApply").textContent = decisions.size ? `Apply ${decisions.size} decision${decisions.size > 1 ? "s" : ""}` : "Apply";
  $<HTMLButtonElement>("rvApply").disabled = !decisions.size;
  $<HTMLButtonElement>("rvUndo").disabled = !history.length;
  $<HTMLButtonElement>("rvRedo").disabled = !future.length;
  $<HTMLButtonElement>("rvAcceptEncoding").disabled = !issues.some((i) => i.type === "encoding" && !decisions.has(i.key));
  $("reviewTab").textContent = pending ? `Review (${pending})` : "Review";
  if (focusKey) box.querySelector<HTMLElement>(`[data-key="${CSS.escape(focusKey)}"]`)?.focus();
}

async function jump(it: Issue) {
  const [, , , chapter, block] = it.contexts[0];
  const p = await invoke<number | null>("locate", { chapter, block });
  if (p === null) return status("That paragraph is not in the current layout.");
  switchTab("preview");
  show(p);
}

$<HTMLInputElement>("rvSearch").oninput = (e) => {
  rv.search = (e.target as HTMLInputElement).value;
  renderReview();
};
$<HTMLSelectElement>("rvGroup").onchange = (e) => {
  rv.group = (e.target as HTMLSelectElement).value;
  renderReview();
};
$<HTMLSelectElement>("rvSort").onchange = (e) => {
  rv.sort = (e.target as HTMLSelectElement).value;
  renderReview();
};
$("rvFilter").querySelectorAll<HTMLButtonElement>("button").forEach((b) => (b.onclick = () => {
  rv.filter = b.dataset.v!;
  $("rvFilter").querySelectorAll("button").forEach((x) => x.classList.toggle("on", x === b));
  renderReview();
}));
$("rvUndo").onclick = undo;
$("rvRedo").onclick = redo;
$("rvAcceptEncoding").onclick = () => {
  const changes: Change[] = issues
    .filter((i) => i.type === "encoding" && !decisions.has(i.key))
    .map((i) => ({ key: i.key, after: { action: "replace", original: i.original, replacement: i.suggestions[0] } }));
  commit(changes, ordered().find((i) => i.type !== "encoding" && !decisions.has(i.key))?.key ?? changes[0]?.key);
};

async function applyReview(payload: unknown[], label: string) {
  status(label);
  try {
    setLibrary(await invoke<Library>("apply_review", { decisions: payload }));
    await relayout();
  } catch (e) {
    status(String(e));
  }
}
$("rvApply").onclick = () => applyReview([...decisions.values()], `Applying ${decisions.size} decisions…`);

$("rvSaved").onclick = async () => {
  if (!lib?.books.length) return;
  const st = await invoke<{ dictionary: string[]; ignore: string[]; replace: Record<string, string>; titles: Record<string, string>; edits: Record<string, string> }>("review_store");
  const forget: { action: "forget"; kind: string; original: string }[] = [];
  const dialog = $<HTMLDialogElement>("saved");
  const removeBtn = el("button", { className: "primary", disabled: true, onclick: async () => { dialog.close(); await applyReview(forget, "Removing saved decisions…"); } }, "Remove");
  const section = (title: string, rows: [string, string, string][]) =>
    el("section", {}, el("h3", {}, `${title} (${rows.length})`),
      rows.length
        ? el("ul", {}, ...rows.map(([original, label, kind]) => {
            const li = el("li", {}, el("span", { lang: "th" }, label));
            li.append(el("button", { className: "ghost", onclick: () => {
              forget.push({ action: "forget", kind, original });
              li.remove();
              removeBtn.disabled = false;
              removeBtn.textContent = `Remove ${forget.length} and re-check`;
            } }, "Remove"));
            return li;
          }))
        : el("p", { className: "hint" }, "None"));
  dialog.replaceChildren(
    el("h2", {}, "Saved decisions"),
    el("p", { className: "hint" }, "Replacements, titles and edits apply to this book. The dictionary and ignore list apply to every book."),
    section("Replacements in this book", Object.entries(st.replace).map(([a, b]) => [a, `${a} → ${b}`, "replace"])),
    section("Chapter titles in this book", Object.entries(st.titles).map(([k, t]) => [k, `Chapter ${+k + 1}: ${t}`, "title"])),
    section("Edited paragraphs in this book", Object.entries(st.edits).map(([k, t]) => [k, t.length > 80 ? t.slice(0, 80) + "…" : t, "edit"])),
    section("Dictionary words", st.dictionary.map((w) => [w, w, "dictionary"])),
    section("Ignored", st.ignore.map((w) => [w, w, "ignore"])),
    el("div", { className: "dialog-actions" }, el("button", { onclick: () => dialog.close() }, "Close"), removeBtn),
  );
  dialog.showModal();
};

renderReview();
