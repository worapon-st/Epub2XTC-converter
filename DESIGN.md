# EPUB2XTC: Design (v2)

A local desktop app that converts EPUB to XTC/XTCH for **Xteink X3, X4 and X4 Pro**. It puts
**Thai Character Cluster (TCC) line-breaking quality** first, and adds a **human-in-the-loop
(HIL) miswording review**. No LLM is used, so the app fits a machine with 8 GB of RAM.

Feature reference: https://x4converter.rho.sh/ (CREngine WASM).

---

## 1. Requirements → decisions

| Requirement | Decision |
|---|---|
| Clean UI, light theme, monotone | Grayscale-only design system (§9). Color is reserved for nothing; states use weight, fill and icons. |
| Performance | **Custom Rust typesetter** (no browser engine). Python runs once per book. Settings changes re-typeset in Rust only. |
| Local app: TS + Tauri + Python + Rust | Tauri v2 shell (Rust), Svelte 5 + TypeScript UI, Python sidecar for EPUB, Thai and review logic, Rust crates for layout, imaging and formats. |
| EPUB → XTC with TCC, quality first | Break opportunities are scored by class and broken per whole paragraph (Knuth–Plass). Breaking inside a TCC is impossible by construction (§4). |
| Recheck miswording, no LLM, HIL | Offline detectors (segmentation, spelling, encoding) feed a grouped review queue. The user confirms each group, and decisions persist (§5). |
| X3, X4, X4 Pro | Device profiles (§7). |

Memory budget: **≤ 600 MB total**: UI webview about 150 MB, Python with PyThaiNLP `newmm` about 250 MB,
Rust engine about 100 MB. No torch, no deepcut or attacut, no models.

---

## 2. Architecture

```
┌─────────────── Tauri app (one window) ───────────────────────────────────┐
│  UI  (Svelte 5 + TS, WebView2)                                           │
│   Library · Preview (canvas) · Settings · Review queue · Quality report  │
│        │ invoke() / events                 ▲ xtc://page/{book}/{n}       │
│  ┌─────▼──────────────── Rust core (src-tauri) ───────┴───────────────┐  │
│  │ commands · job scheduler (cancel tokens) · page cache             │  │
│  │ crates: xtc-engine (shape → break → paginate → raster)            │  │
│  │         xtc-image  (threshold, dither, 4-level, rotate, invert)    │  │
│  │         xtc-format (XTG/XTH/XTC/XTCH encode + decode)              │  │
│  └─────▲──────────────────────────────────────────────────────────────┘  │
│        │ JSON-RPC over stdio, IR as MessagePack                         │
│  ┌─────┴──── Python sidecar (PyInstaller onedir, long-lived) ─────────┐  │
│  │ epub: unzip, OPF, spine, nav/NCX, metadata, CSS subset → IR        │  │
│  │ thai: normalize, newmm segmentation, TCC, break classes            │  │
│  │ review: detectors, grouping, decision store (SQLite)               │  │
│  └────────────────────────────────────────────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────────────┘
```

**Data flow**
1. Opening a book: Python parses the EPUB, segments the text and runs the detectors. It produces an
   **IR** (document model with break opportunities) and **review issues**. The IR is cached on disk
   as `{epubHash}-{dictVersion}.ir.msgpack`.
2. Changing a setting (font, size, margins, device…): **Rust only**. It re-typesets from the cached
   IR, and Python is not involved.
3. Preview: Rust renders the visible page ±2 first, then paginates the rest in the background.
   Pages reach the UI as raw 1/2-bit buffers via a Tauri custom protocol and are drawn into
   `ImageData` on a canvas. No PNG encoding.
4. A review decision: Python patches the IR for the affected paragraphs only, and Rust re-typesets
   those chapters only.
5. Export: Rust streams XTC/XTCH to disk.

Bitmaps never cross the Python boundary. Only text plus metadata does.

---

## 3. Intermediate representation (IR)

```ts
Document { meta{title, author, lang, publisher, coverImage}, toc[], chapters[] }
Chapter  { id, title, blocks[] }
Block    = Heading{level} | Para | ListItem{marker} | Quote | Image{ref, w, h}
         | Rule | PageBreak | TableRow{cells: Para[]}       // tables → stacked rows
Para     { style{align, indent, marginTop, marginBottom, sizeScale}, runs[], breaks[] }
Run      { text, style{bold, italic, sizeScale, sup, sub, mono} }
Break    { offset /*UTF-8 byte idx in para text*/, class: BreakClass }
```

CSS subset (Python: `tinycss2` + `cssselect` over `lxml`): `font-weight`, `font-style`,
`font-size` (relative), `text-align`, `text-indent`, `margin-top/bottom`, `display:none`,
`page-break-before/after`, `break-before/after`, `white-space: pre`. Anything else is ignored,
which is about the same coverage as CREngine for reflowable books.

---

## 4. TCC line breaking: the quality core

### 4.1 Break classes (Python `thai/breaks.py`)

Every position in a paragraph is assigned one class. Rust turns the class into a penalty.

| Class | Where | Default penalty |
|---|---|---|
| `SPACE` | real whitespace | 0 (glue) |
| `WORD` | boundary between `newmm` words | 20 |
| `COMPOUND` | boundary inside a long dictionary word that re-segments into dictionary sub-words (โรง\|พยาบาล) | 150 |
| `TCC` | TCC boundary inside a word (`pythainlp.tokenize.tcc.tcc_pos`) | 600, and the line is flagged |
| `FORBIDDEN` | inside a TCC; before `ๆ`, `ฯ`, closing punctuation; after opening quotes or brackets; inside numbers (Thai or Arabic digits, `1,000.50`); inside Latin words except at hyphenation points; around `ฯลฯ` | ∞ |
| `SOFT_KEEP` | after title prefixes (นาย, นาง, นางสาว, ดร., พล.อ. …, a user-editable list) | 300 |

Because `FORBIDDEN` is the default and only listed classes open a break, **no line can ever start
with a dependent vowel or tone mark** (U+0E31, U+0E34–U+0E3A, U+0E47–U+0E4E). This is guaranteed
by construction, not by post-checks.

Latin text uses `hyphenation` (Rust, Liang patterns) for `HYPHEN`-class breaks (penalty 50 + hyphen glyph).

### 4.2 Paragraph breaking (Rust `xtc-engine/linebreak`)
- **Knuth–Plass total-fit** over the class penalties, with:
  - glue at `SPACE` (stretch 50%, shrink 20%);
  - **Thai justify glue** at `WORD` boundaries: zero width, stretch up to `thaiMaxGap` (default
    0.35em). This lets justified Thai spread space between words instead of failing as browsers do;
  - extra demerits for two consecutive `TCC`-broken lines and for a `TCC` break in the last two
    lines of a paragraph;
  - fitness classes to avoid a loose line next to a tight one.
- Fallback: when no feasible break exists (a giant word in a narrow column), allow `TCC` at
  penalty 600, then emergency `TCC` with overflow flagged. It never breaks below the TCC level.
- Ragged (left) alignment uses the same algorithm with a ragged-right badness function, so
  line ends are even and not greedy.

### 4.3 Shaping
- `rustybuzz` shapes **each paragraph run as a whole** (not word by word), so GPOS
  mark-to-base / mark-to-mark positioning (ที่, ปั้น, น้ำ) is correct. Shaped clusters are
  mapped back to IR byte offsets. Thai has no cross-boundary contextual forms, so a line is just
  a slice of the shaped run. Only line edges are re-shaped, and only when a hyphen is inserted.
- Fonts must have Thai OpenType `mark`/`mkmk`. Legacy PUA-only fonts are rejected with a message.
- Font stack per run: Latin face, then Thai face, chosen by script itemization (`unicode-script`).

### 4.4 Thai typography defaults (auto when IR `lang=th` or Thai text exceeds 20%)
- Line height at least 150%; Rust measures the font's real ascender and descender, including stacked marks, and never clips.
- Bundled OFL fonts: **Noto Sans Thai Looped (default), Noto Serif Thai, Sarabun, IBM Plex
  Sans Thai Looped, Anuphan, Niramit** plus the Latin faces from x4converter (Literata, Noto
  Serif/Sans, Source Serif 4, Lora, Merriweather, Open Sans).

### 4.5 TCC quality report (per book, in the UI)
- Percentage of lines by break class (SPACE / WORD / COMPOUND / TCC), count of overflow lines,
  max and average Thai word gap, number of paragraphs with consecutive TCC breaks.
- Each row links to its pages. "Show break classes" overlay on the preview: thin tick marks at line
  ends, styled solid, dashed or dotted by class (monotone).
- Tuning sliders: WORD / COMPOUND / TCC penalties and `thaiMaxGap`, with live re-typeset.

---

## 5. Miswording recheck (HIL, no LLM)

### 5.1 Detectors (Python `review/`, offline, in one pass with segmentation)

| Type | Detector | Suggestion |
|---|---|---|
| **Segmentation** | OOV tokens (not in dictionary + user dict); fragment runs (≥2 adjacent single-TCC non-words); `newmm` vs `longest` disagree on a span; tokens > 20 chars | candidate segmentations as TCC chips |
| **Spelling** | OOV word with `pythainlp.spell` (Norvig, TNC frequencies) candidate at edit distance ≤ 2 and frequency ratio above a threshold | top 3 candidates |
| **Encoding / marks** | regexes plus `pythainlp.util.normalize` diff: doubled tone or vowel marks, tone before above-vowel (่ิ → ิ่), `ํา` → `ำ`, leading vowel at word end, mark after non-consonant, stray ZWSP/ZWNJ, Latin lookalikes inside Thai | normalized form |

Spelling only flags words that are **also** OOV, which keeps false positives low.

### 5.2 Grouping & queue
- Issues are grouped by `(type, original, suggestion)`. **One decision applies to every
  occurrence**, so a book with 400 hits on one name is 1 review item.
- Ordering: encoding first (usually safe, "Accept all safe" button), then by occurrence count
  descending.

### 5.3 Review UI (keyboard-first)
- Left: queue with filters (type, status) and a counter. Right: context snippets, each with the
  token highlighted, the original text, and the current segmentation as word chips split into TCC
  sub-chips.
- Actions: `Enter` accept suggestion · `K` keep as is · `D` add word to dictionary · `S` edit
  segmentation (click between TCC chips to toggle a boundary) · `E` edit text · `I` ignore
  everywhere · `Z` undo · `J/K` next or previous.
- "Jump to page" shows the issue in the preview.

### 5.4 Persistence (SQLite `%APPDATA%/epub2xtc/review.db`)
- `user_dictionary(word)`, global and reused by every book, and it bumps `dictVersion`.
- `ignores(token)`, global.
- `replacements(bookHash, groupKey, original, replacement)`, per book.
- `segment_overrides(bookHash, groupKey, boundaries)`, per book.
- The EPUB is never modified. Decisions are an overlay applied while building the IR. Optional:
  "Export corrected EPUB".

---

## 6. Imaging (Rust `xtc-image`)
- Glyphs are rasterized with `swash` (hinting on, gamma configurable, i.e. the "weight" boost)
  into an 8-bit coverage buffer at device resolution. Optional 2× supersampling for XTH.
- **Text and images are quantized separately**:
  - text is thresholded (1-bit) or 4-level quantized **without dither**, so strokes stay crisp;
  - images get Floyd–Steinberg / Atkinson / Bayer at Dithering %, to 1 or 2 bits.
  - The layers are composited as darker-wins.
- Post-processing: dark mode (invert), orientation rotation (0/90/180/270), progress bar (drawn in
  the engine, so the totals come from pagination), full-bleed cover.
- Glyph cache keyed on `(font, size, glyphId, subpixelX)`. `rayon` parallelism per chapter.

---

## 7. Devices & formats

| Device | Resolution | Notes |
|---|---|---|
| Xteink X4 | 480 × 800 | 4.3", ~219 ppi |
| Xteink X4 Pro | 480 × 800 | same panel as X4. Front-light and touch layers soften contrast, so the profile defaults to weight +1 and gamma 1.15 |
| Xteink X3 | 528 × 792 | from x4converter's device list |

Profiles live in `devices/*.json` (`id, name, width, height, ppi, formats[XTC,XTCH], defaults`),
so new models are data, not code.

**Formats (`xtc-format`)**: little-endian, based on the community spec (gist CrazyCoder/b125f26d…,
self-described as AI-generated, so not trusted).
- **XTG** (1-bit): 22-byte header (`'XTG\0'`, w u16, h u16, colorMode u8, compression u8,
  dataSize u32, md5[8]). Row-major, MSB = leftmost pixel, stride `ceil(w/8)`, 1 = white.
- **XTH** (2-bit): same header (`'XTH\0'`). Two bit planes, column-major, columns right→left,
  MSB = top pixel. Value 0 = white, 1 = dark gray, 2 = light gray, 3 = black.
- **XTC / XTCH**: 56-byte header (magic, version 0x0100, pageCount, readDirection, has*
  flags, currentPage, offsets for metadata / index / data / thumbnails / chapters). Then
  metadata (256 B; UTF-8 strings truncated **on a character boundary** so Thai titles stay valid),
  chapters (96 B each), index (16 B per page), page data. Written as a stream.
- **Milestone 1 gate:** a decoder plus golden comparison with files exported from x4converter
  and checked on a real device, before anything else depends on the layout (the XTH plane order
  and gray mapping are unverified).

---

## 8. Performance targets & tactics

| Metric | Target (mid laptop, 8 GB) |
|---|---|
| Open 500-page Thai EPUB (parse + segment + detect) | < 4 s first time, < 300 ms cached |
| Setting change → first preview page | < 150 ms |
| Full re-pagination, 500 pages | < 2 s |
| Export XTCH, 500 pages | < 3 s |
| Peak RAM | < 600 MB |

Tactics:
- The IR is cached, so Python runs once per book and dictionary version.
- `newmm` uses a TCC-constrained trie. Segmentation is memoized per unique paragraph hash, and
  chapters are segmented in a process pool of 2 (the RAM cap).
- Rust: shaped runs are cached per (paragraph, font, size). Only Knuth–Plass and rasterization
  re-run when the width changes.
- Every job carries a cancel token, so dragging a slider never queues work.
- The preview uses raw buffers and `putImageData`. The UI shows the dithered result exactly as
  the device will.
- The sidecar is PyInstaller **onedir** for fast start, launched at app start and kept alive.
  PyThaiNLP loads lazily on the first Thai book.

---

## 9. UI (Svelte 5 + TS, light monotone)

**Tokens**: `--bg #FAFAFA`, `--surface #FFFFFF`, `--line #E6E6E6`, `--muted #8A8A8A`,
`--text #111111`, `--accent #111111` (filled black buttons). Font: IBM Plex Sans Thai (UI) /
IBM Plex Mono (numbers). 8 px grid, 1 px hairlines, no shadows except the device frame. No
color hues anywhere. Errors use a black icon with bold text.

**Layout**
```
┌ top bar: [Device ▾ X4 / X4 Pro / X3]  [Orientation]   book title      [Export ▾] ┐
├ Library ─┬──────────── Preview ─────────────┬──── Settings (accordion) ──────────┤
│ book.epub│        ┌──────────────┐           │ Text · Thai · Image · Progress bar  │
│ book2…   │        │  device page │  ◀ 12/340 ▶│                                     │
│          │        └──────────────┘           │                                     │
│ [+ Add]  │  Chapters ▸            overlay ☐   │                                     │
├──────────┴────────────────────────────────────┴─────────────────────────────────────┤
│ tabs:  Preview | Review (23) | Quality report                       status / progress │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

Settings (parity with x4converter + Thai):
- **Text:** font face, align, word spacing, hyphenation + language, size, weight, line height,
  margins, ignore document margins.
- **Thai:** break mode (Word + TCC fallback / Word only / TCC dense), penalties (advanced),
  Thai max gap, Thai font, title-prefix keep list, user dictionary manager.
- **Image:** Fast 1-bit (XTG) / High quality 2-bit (XTH), dither algorithm + %, dark mode, supersampling.
- **Progress bar:** enable, top or bottom, style (Book, Chapter marks, Chapter, Full width, Page X/Y,
  Book %, Chapter X/Y, Chapter %), font size, edge and side margins, full-bleed cover.
- **Export:** XTC/XTCH for the current book, all books, current page (XTG/XTH), corrected EPUB.

Settings persist per device profile in the Tauri store.

---

## 10. Repository layout

```
EPUB2XTC/
├─ app/                         # Svelte 5 + TS + Vite
│  └─ src/{lib/ipc.ts, lib/types.ts (generated), components/, routes/, styles/tokens.css}
├─ src-tauri/                   # Tauri v2 shell: commands, sidecar manager, xtc:// protocol
├─ crates/
│  ├─ xtc-engine/               # shaping, linebreak (Knuth–Plass + classes), paginate, raster
│  ├─ xtc-image/                # quantize, dither, compose, rotate
│  ├─ xtc-format/               # XTG/XTH/XTC/XTCH encode + decode
│  └─ xtc-cli/                  # headless: xtc-cli book.ir.msgpack --device x4 -o out.xtch
├─ python/                      # sidecar (uv project)
│  └─ epub2xtc/{rpc.py, epub/, css/, ir/, thai/{normalize,segment,tcc,breaks}.py,
│                review/{seg,spell,encoding,group,store}.py}
├─ schema/ir.schema.json        # IR + RPC schema → TS types (json-schema-to-typescript) + Rust (typify)
├─ devices/{x3,x4,x4pro}.json
├─ fonts/                       # OFL fonts + licenses
├─ samples/                     # public-domain EN + TH EPUBs
└─ DESIGN.md
```

The IR schema is the single contract between Python, Rust and TS, with code generated for all three.

---

## 11. Milestones

1. **Formats**: `xtc-format` encode and decode, round-trip tests, golden check against x4converter
   exports and a real device.
2. **Thai core**: Python normalize, segment, TCC, break classes, IR writer. Property tests.
3. **Engine MVP**: `xtc-engine` with shaping, Knuth–Plass and pagination, 1-bit, `xtc-cli` export.
4. **Tauri shell + UI**: library, preview, settings, sidecar RPC, export.
5. **Review (HIL)**: detectors, grouping, queue UI, SQLite store, incremental re-typeset.
6. **Quality**: XTH, dithering, layer split, progress bar, orientation, quality report, overlay.
7. **Packaging**: PyInstaller onedir sidecar, Tauri bundle (MSI), performance pass against §8.

---

## 12. Verification
- **Formats:** encode → decode equals input for odd sizes (e.g. 10×13). Byte-compare headers against
  x4converter exports. Open the files on X4, X4 Pro and X3.
- **TCC invariant (property test, `hypothesis`):** for random Thai strings and the full PyThaiNLP
  word list, no `BreakClass != FORBIDDEN` falls inside a TCC. The engine output never has a line
  starting with U+0E31, U+0E34–U+0E3A, U+0E47–U+0E4E, `ๆ` or `ฯ`.
- **Line quality regression:** on `samples/thai_*.epub`, the quality report must stay within
  thresholds (TCC breaks < 2% of lines, 0 overflow lines at default settings), and the CI diffs
  against a baseline.
- **Review:** fixture text with seeded typos and mark errors must give the expected groups.
  Applying decisions changes only the affected chapters.
- **Performance:** a `criterion` benchmark for Rust paths and a scripted end-to-end timing in
  `xtc-cli`, checked against §8.

---

## 13. Risks

| Risk | Mitigation |
|---|---|
| Unofficial format spec (XTH order and mapping) | Milestone 1 gate with golden files and device test |
| CSS subset renders some books plainly | per-book "use publisher styles" toggle for the supported subset; report ignored rules |
| `newmm` errors on names and slang | HIL review, user dictionary, and TCC fallback keep breaks legal even when words are wrong |
| X3 firmware XTC support or dimensions differ | device profiles are data; verify on hardware |
| Python sidecar size (~120 MB bundled) | onedir + exclude unused PyThaiNLP corpora; download extra corpora on demand |
