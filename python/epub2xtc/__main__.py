import json
import sys

from .epub import read_epub
from .review import Reviewer, apply_decisions, book_id, load_store, save_store

if __name__ == "__main__":
    if len(sys.argv) not in (2, 3) or sys.argv[2:] not in ([], ["-"]):
        sys.exit("usage: python -m epub2xtc book.epub [-]  (prints IR JSON; '-' reads review decisions JSON from stdin)")
    path = sys.argv[1]
    store, book = load_store(), book_id(path)
    if sys.argv[2:] == ["-"]:
        apply_decisions(store, book, json.load(sys.stdin.buffer))
        save_store(store)
    sys.stdout.buffer.write(json.dumps(read_epub(path, Reviewer(store, book)), ensure_ascii=False).encode("utf-8"))
