"""Miswording recheck: offline detectors + human decisions (no LLM).

Detectors: encoding (PyThaiNLP normalize), spelling (Norvig, one edit), unknown words.
Identical issues are grouped, so one decision covers every occurrence.
"""
import hashlib
import importlib
import json
import os
import re
from pathlib import Path

from pythainlp.corpus import thai_words
from pythainlp.util import dict_trie, normalize

_pn = importlib.import_module("pythainlp.spell.pn")  # `import pythainlp.spell.pn` fails on PyThaiNLP's lazy module
THAI_WORD = re.compile(r"^[ก-๎]+$")  # Thai letters and marks, no digits
# doubled mark · tone before upper vowel · nikhahit+sara aa instead of sara am · two tone marks
BAD_MARKS = re.compile(r"([ัิ-ฺ็-๎])\1|[่-๋][ัิ-ื็]|ํ[่-๋]?า|[่-๋]{2}")
STORE =Path(os.environ.get("APPDATA", Path.home())) / "epub2xtc" / "review.json"
ORDER = {"encoding": 0, "spelling": 1, "unknown": 2}


def load_store(path: Path = STORE) -> dict:
    try:
        store = json.loads(path.read_text("utf-8"))
    except FileNotFoundError:
        store = {}
    store.setdefault("dictionary", [])
    store.setdefault("ignore", [])
    store.setdefault("books", {})
    return store


def save_store(store: dict, path: Path = STORE) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(store, ensure_ascii=False, indent=1), "utf-8")
    tmp.replace(path)  # atomic, so a crash never leaves a half-written store


def book_id(path: str) -> str:
    return hashlib.sha1(Path(path).read_bytes()).hexdigest()


def apply_decisions(store: dict, book: str, decisions: list[dict]) -> None:
    for d in decisions:
        action, original = d["action"], d["original"]
        if action == "replace":
            store["books"].setdefault(book, {}).setdefault("replace", {})[original] = d["replacement"]
        elif action == "dictionary":
            word = d.get("replacement") or original
            if word not in store["dictionary"]:
                store["dictionary"].append(word)
        elif action == "ignore":
            if original not in store["ignore"]:
                store["ignore"].append(original)
        else:
            raise ValueError(f"unknown review action {action!r}")


class Reviewer:
    def __init__(self, store: dict, book: str):
        self.words = set(thai_words()) | set(store["dictionary"])
        self.trie = dict_trie(self.words)
        self.ignore = set(store["ignore"])
        self.replace = store["books"].get(book, {}).get("replace", {})
        keys = sorted(self.replace, key=len, reverse=True)
        self._replace_re = re.compile("|".join(map(re.escape, keys))) if keys else None
        self._checker = None
        self._suggest_cache: dict[str, list[str]] = {}
        self.issues: dict[str, dict] = {}

    def fix(self, text: str) -> str:
        return self._replace_re.sub(lambda m: self.replace[m.group()], text) if self._replace_re else text

    def _oov(self, tok: str) -> bool:
        return len(tok) >= 2 and bool(THAI_WORD.match(tok)) and tok not in self.words

    def _corrections(self, s: str) -> list[str]:
        if s not in self._suggest_cache:
            if self._checker is None:
                self._checker = _pn.NorvigSpellChecker()
            known = [w for w in self._checker.known(_pn._edits1(s)) if w in self.words] if len(s) <= 20 else []
            self._suggest_cache[s] = sorted(known, key=self._checker.freq, reverse=True)[:3]
        return self._suggest_cache[s]

    def _add(self, kind: str, original: str, suggestions: list[str], text: str, pos: int) -> None:
        if original in self.ignore:
            return
        key = f"{kind}:{original}"
        it = self.issues.setdefault(key, {"key": key, "type": kind, "original": original, "suggestions": suggestions, "count": 0, "contexts": []})
        it["count"] += 1
        if len(it["contexts"]) < 3:
            end = pos + len(original)
            it["contexts"].append([text[max(0, pos - 25) : pos], original, text[end : end + 25]])

    def scan(self, text: str, tokens: list[str]) -> None:
        spans, pos = [], 0
        for t in tokens:
            spans.append((pos, t))
            pos += len(t)
        thai = lambda i: 0 <= i < len(spans) and bool(THAI_WORD.match(spans[i][1]))
        # Broken mark sequences also break tokenization, so match on the text and widen to whole tokens.
        bad_tokens: set[int] = set()
        for m in BAD_MARKS.finditer(text):
            # start - 1: include the base consonant the broken marks sit on
            idx = [i for i, (p, t) in enumerate(spans) if p < m.end() and p + len(t) > m.start() - 1]
            original = "".join(spans[i][1] for i in idx)
            if (fixed := normalize(original)) != original:
                self._add("encoding", original, [fixed], text, spans[idx[0]][0])
                bad_tokens.update(idx)
        for i, (p, t) in enumerate(spans):
            if not thai(i) or i in bad_tokens:
                continue
            if self._oov(t):
                # A typo usually splits a word into dictionary pieces plus a fragment: try merging neighbours.
                for a, b in ((i - 1, i + 1), (i - 1, i), (i, i + 1), (i, i)):  # longest first
                    if thai(a) and thai(b):
                        span = "".join(s for _, s in spans[a : b + 1])
                        if sug := self._corrections(span):
                            self._add("spelling", span, sug, text, spans[a][0])
                            break
                else:
                    self._add("unknown", t, [], text, p)

    def result(self) -> list[dict]:
        return sorted(self.issues.values(), key=lambda it: (ORDER[it["type"]], -it["count"]))
