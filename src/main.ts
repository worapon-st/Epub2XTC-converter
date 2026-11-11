import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";

type Info = { title: string; author: string; width: number; height: number; pages: number; chapters: [string, number][] };

const $ = <T extends HTMLElement = HTMLInputElement>(id: string) => document.getElementById(id) as T;
const status = (s: string) => ($("status").textContent = s);
let info: Info | null = null;
let cur = 0;
let timer = 0;

const settings = () => ({
  device: $<HTMLSelectElement>("device").value,
  fontPath: $("fontPath").value,
  fontSize: +$("fontSize").value,
  lineHeight: +$("lineHeight").value,
  margin: +$("margin").value,
  justify: $("justify").checked,
  twoBit: $("twoBit").checked,
});

async function show(n: number) {
  if (!info) return;
  cur = Math.max(0, Math.min(n, info.pages - 1));
  const gray = new Uint8Array(await invoke<ArrayBuffer>("page", { n: cur }));
  const c = $<HTMLCanvasElement>("page");
  c.width = info.width;
  c.height = info.height;
  const img = new ImageData(info.width, info.height);
  for (let i = 0; i < gray.length; i++) {
    img.data[i * 4] = img.data[i * 4 + 1] = img.data[i * 4 + 2] = gray[i];
    img.data[i * 4 + 3] = 255;
  }
  c.getContext("2d")!.putImageData(img, 0, 0);
  $("pos").textContent = `${cur + 1} / ${info.pages}`;
}

async function relayout() {
  try {
    const t = performance.now();
    info = await invoke<Info>("layout", { settings: settings() });
    $("book").textContent = `${info.title} — ${info.author}`;
    $<HTMLSelectElement>("chapters").replaceChildren(...info.chapters.map(([t, p]) => new Option(t, String(p))));
    $<HTMLButtonElement>("export").disabled = false;
    await show(cur);
    status(`${info.pages} pages · ${Math.round(performance.now() - t)} ms`);
  } catch (e) {
    status(String(e));
  }
}

$("open").onclick = async () => {
  const path = await open({ filters: [{ name: "EPUB", extensions: ["epub"] }] });
  if (typeof path !== "string") return;
  status("Reading, segmenting and checking Thai text…");
  try {
    renderIssues(await invoke<Issue[]>("open_book", { path }));
    cur = 0;
    await relayout();
  } catch (e) {
    status(String(e));
  }
};

// ---- Miswording review: the app suggests, the human decides ----
type Issue = { key: string; type: "encoding" | "spelling" | "unknown"; original: string; suggestions: string[]; count: number; contexts: [string, string, string][] };
type Decision = { action: "replace" | "dictionary" | "ignore"; original: string; replacement?: string };
const decisions = new Map<string, Decision>();

function el<K extends keyof HTMLElementTagNameMap>(tag: K, props: Record<string, unknown> = {}, ...kids: (Node | string)[]): HTMLElementTagNameMap[K] {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...kids);
  return e;
}

const spellOut = (s: string) => [...s].map((c) => (/[ัิ-ฺ็-๎]/.test(c) ? "◌" + c : c)).join(" ");

function refreshReviewBar(total: number) {
  $("reviewTab").textContent = total ? `Review (${total})` : "Review";
  $("reviewCount").textContent = `${total} groups · ${decisions.size} decided`;
  $<HTMLButtonElement>("applyReview").disabled = decisions.size === 0;
}

function renderIssues(issues: Issue[]) {
  decisions.clear();
  $<HTMLButtonElement>("reviewTab").disabled = false;
  $("issues").replaceChildren(
    ...issues.map((it) => {
      const input = el("input", { value: it.suggestions[0] ?? it.original, ariaLabel: "Replacement" });
      const label = el("span", { className: "decision" });
      const li = el(
        "li",
        { className: "issue", tabIndex: 0 },
        el("div", { className: "head" }, el("span", { className: "tag" }, it.type), el("b", {}, it.original), el("span", { className: "count" }, `×${it.count}`), label),
        // Broken mark sequences render identically to fixed ones, so spell out the code points.
        ...(it.type === "encoding" ? [el("div", { className: "codes" }, `${spellOut(it.original)}   →   ${spellOut(it.suggestions[0])}`)] : []),
        ...it.contexts.map(([pre, hit, post]) => el("div", { className: "ctx" }, "…" + pre, el("mark", {}, hit), post + "…")),
        el(
          "div",
          { className: "actions" },
          ...it.suggestions.map((s) => el("button", { className: "sugg", onclick: () => (input.value = s) }, s)),
          input,
          el("button", { onclick: () => decide("replace") }, "Accept"),
          el("button", { onclick: () => decide("dictionary") }, "Add to dictionary"),
          el("button", { onclick: () => decide("ignore") }, "Ignore"),
        ),
      );
      const decide = (action: Decision["action"] | null) => {
        const value = input.value.trim();
        if (action === "replace" && (!value || value === it.original)) action = "dictionary"; // nothing to replace: keep the word
        if (action) decisions.set(it.key, { action, original: it.original, replacement: value });
        else decisions.delete(it.key);
        li.classList.toggle("done", !!action);
        label.textContent = !action ? "" : action === "replace" ? `→ ${value}` : action === "dictionary" ? `added to dictionary (${value || it.original})` : "ignored";
        refreshReviewBar(issues.length);
        if (action) ((li.nextElementSibling as HTMLElement) ?? li).focus();
      };
      li.onkeydown = (e) => {
        const typing = e.target === input;
        if (e.key === "Enter") decide("replace");
        else if (e.key === "ArrowDown") (li.nextElementSibling as HTMLElement)?.focus();
        else if (e.key === "ArrowUp") (li.previousElementSibling as HTMLElement)?.focus();
        else if (typing) return;
        else if (e.key === "d" || e.key === "D") decide("dictionary");
        else if (e.key === "i" || e.key === "I") decide("ignore");
        else if (e.key === "z" || e.key === "Z") decide(null);
        else return;
        e.preventDefault();
      };
      return li;
    }),
  );
  refreshReviewBar(issues.length);
}

$("reviewTab").onclick = () => {
  const showReview = $("review").hidden;
  $("review").hidden = !showReview;
  $("preview").hidden = showReview;
  $("reviewTab").classList.toggle("primary", showReview);
  if (showReview) ($("issues").firstElementChild as HTMLElement | null)?.focus();
};

$("applyReview").onclick = async () => {
  status(`Applying ${decisions.size} decisions…`);
  try {
    renderIssues(await invoke<Issue[]>("apply_review", { decisions: [...decisions.values()] }));
    await relayout();
  } catch (e) {
    status(String(e));
  }
};

$("export").onclick = async () => {
  if (!info) return;
  const ext = settings().twoBit ? "xtch" : "xtc";
  const path = await save({ defaultPath: `${info.title || "book"}.${ext}`, filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
  if (!path) return;
  status("Exporting…");
  try {
    const t = performance.now();
    await invoke("export", { path });
    status(`Saved ${path} (${info.pages} pages, ${Math.round(performance.now() - t)} ms)`);
  } catch (e) {
    status(String(e));
  }
};

document.querySelectorAll("aside input, aside select").forEach((el) =>
  el.addEventListener("input", () => {
    clearTimeout(timer);
    if (info) timer = window.setTimeout(relayout, 150);
  }),
);
$("prev").onclick = () => show(cur - 1);
$("next").onclick = () => show(cur + 1);
$<HTMLSelectElement>("chapters").onchange = (e) => show(+(e.target as HTMLSelectElement).value);
document.addEventListener("keydown", (e) => {
  if ((e.target as HTMLElement).matches("input, select")) return;
  if (e.key === "ArrowRight") show(cur + 1);
  if (e.key === "ArrowLeft") show(cur - 1);
});
