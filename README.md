# EPUB2XTC

EPUB → XTC/XTCH for Xteink X3 / X4 / X4 Pro, with Thai line breaking that never splits a TCC.
Design: [DESIGN.md](DESIGN.md).

Needs: Node 20+, Rust, [uv](https://docs.astral.sh/uv/) (Python 3.12 is fetched by uv).

```bash
npm install
cd python && uv sync && cd ..
npm run tauri dev        # run the app
npm run tauri build      # -> src-tauri/target/release/epub2xtc.exe
```

Tests:

```bash
cd python && uv run pytest
cd src-tauri && cargo test
```

Try `samples/sample_th.epub`. The app calls Python through `uv` from this source tree, so the
built exe only works on a machine that has this repo and uv.
