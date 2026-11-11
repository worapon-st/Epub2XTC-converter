"""`python -m epub2xtc book.epub` prints IR JSON once.
`python -m epub2xtc --serve` stays alive: one JSON request per stdin line, one JSON reply per stdout line,
so PyThaiNLP and the dictionary trie load once instead of on every open / review apply."""
import json
import sys

from .epub import read_epub
from .review import Reviewer, apply_decisions, book_id, load_store, save_store

NL = chr(10)


def handle(req: dict) -> dict:
    path = req["path"]
    store, book = load_store(), book_id(path)
    if req.get("decisions"):
        apply_decisions(store, book, req["decisions"])
        save_store(store)
    if req.get("cmd") == "store":
        mine = store["books"].get(book, {})
        return {"dictionary": store["dictionary"], "ignore": store["ignore"], **{k: mine.get(k, {}) for k in ("replace", "titles", "edits")}}
    return read_epub(path, Reviewer(store, book))


def serve() -> None:
    out = sys.stdout.buffer
    out.write(b'{"ok":"ready"}' + NL.encode())
    out.flush()
    for line in sys.stdin.buffer:
        try:
            reply = {"ok": handle(json.loads(line))}
        except Exception as e:  # report to the app instead of dying; the process keeps serving
            reply = {"error": f"{type(e).__name__}: {e}"}
        out.write(json.dumps(reply, ensure_ascii=False).encode("utf-8") + NL.encode())
        out.flush()


if __name__ == "__main__":
    if sys.argv[1:] == ["--serve"]:
        serve()
    elif len(sys.argv) == 2:
        sys.stdout.buffer.write(json.dumps(handle({"path": sys.argv[1]}), ensure_ascii=False).encode("utf-8"))
    else:
        sys.exit("usage: python -m epub2xtc book.epub | --serve")
