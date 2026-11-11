# EPUB2XTC

A desktop app that converts EPUB books into **XTC / XTCH** files for **Xteink X3, X4 and X4 Pro**
e-readers. Its main job is good Thai line breaking.

Thai has no spaces between words, so most converters break lines in the middle of a word or, worse,
in the middle of a character cluster. That separates a vowel or tone mark from its consonant and the
text looks broken on the device. EPUB2XTC typesets every page itself and only breaks lines where Thai
allows it.

Feature set follows [x4converter.rho.sh](https://x4converter.rho.sh/), plus Thai-specific tools.
Design notes: [DESIGN.md](DESIGN.md).

## What it does

- **Thai-aware line breaking.** Every possible break gets a cost:
  - Breaking at a space or a word boundary (PyThaiNLP `newmm`) is cheap.
  - Breaking inside a word but between Thai Character Clusters (TCC) is a last resort.
  - Breaking inside a cluster never happens.
  - The app also keeps `ๆ`, `ฯ` and closing punctuation off the start of a line, never splits a
    number, and treats non-breaking spaces as non-breaking.

  Each paragraph is laid out as a whole, Knuth–Plass style, rather than one line at a time. The cost
  of word breaks and TCC breaks can be tuned.
- **Thai justification.** Extra space is spread across cluster gaps, so a justified line doesn't
  show gaps that look like real spaces.
- **TCC report.** Shows how many lines ended at a space, a word boundary, a TCC boundary or a forced
  break, with examples. Click an example to jump to its page.
- **Typo and miswording review (human-in-the-loop, no LLM).** The app scans the book for three kinds
  of problems:
  - Encoding and mark errors, such as doubled marks (`เด็็ก`) or `นํ้า` written with nikhahit.
  - Spelling typos, checked against the PyThaiNLP dictionary.
  - Unknown words the segmenter could not match.

  You decide each case: accept a fix, add the word to your dictionary or ignore it. Review supports
  search, grouping, sorting, undo/redo, keyboard shortcuts and jump-to-page. Decisions are saved and
  reused next time.
- **Rendering.**
  - Shaping with rustybuzz on any TTF/OTF font. Thai fonts installed on the system are listed, or
    you can browse to a font file.
  - Output is 1-bit (XTG/XTC) or 2-bit grayscale (XTH/XTCH).
  - Images are dithered with Floyd–Steinberg and get a darkness control. Text is never dithered.
  - Options include a full-bleed cover, portrait or landscape, dark mode, and a progress bar or
    page number.
- **Live preview.** Pages render as you move the settings, and you can turn on an overlay that
  shows the TCC breaks.
- **Export.** Export the whole book, the current page (XTG/XTH), or every open book into one folder.
  The output carries a chapter index and metadata.

| Device  | Screen  |
| ------- | ------- |
| X4      | 480×800 |
| X4 Pro  | 480×800 |
| X3      | 528×792 |

Output has been tested on a real **X4 Classic**. X3 and X4 Pro output follows the community format
spec but has not been tested on hardware.

## How it is built

| Part   | Stack                                  | Role                                                   |
| ------ | -------------------------------------- | ------------------------------------------------------ |
| UI     | TypeScript, Vite, Tauri 2              | Settings, preview, review, report                      |
| Engine | Rust (rustybuzz, ab_glyph, rayon, image) | Shaping, line breaking, page rendering, XTC writing  |
| Logic  | Python 3.12 (PyThaiNLP, lxml)          | EPUB parsing, Thai segmentation and TCC, typo review   |

Python runs as a long-lived sidecar process that speaks JSON lines over stdin/stdout.

```
python/epub2xtc/   epub.py (EPUB → blocks), breaks.py (break classes), review.py (typo review)
src-tauri/src/     engine.rs (typesetter), xtc.rs (format writer), main.rs (Tauri commands)
src/               main.ts, style.css (UI)
samples/           sample_th.epub (Thai test book with deliberate typos)
```

## Run it

You need Node 20+, Rust, and [uv](https://docs.astral.sh/uv/). uv downloads Python 3.12 itself.

```bash
npm install
```

```bash
cd python && uv sync
```

```bash
npm run tauri dev
```

To get a quick look, open `samples/sample_th.epub`.

Tests:

```bash
cd python && uv run pytest
```

```bash
cd src-tauri && cargo test
```

## Known limits

- The app starts Python with `uv` from this source tree. A built exe only works on a machine that has
  this repo and uv; a bundled sidecar (PyInstaller) is not done yet.
- Bold, italic and CSS styles are ignored, there is no Latin hyphenation, and inline `data:` images
  are skipped.
- Per-book typo fixes are linked to the EPUB file's hash. If the file changes, they are lost. Your
  dictionary and ignore list are kept.
