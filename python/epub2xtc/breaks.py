"""Line-break opportunities for a paragraph. Thai never breaks inside a TCC."""
import re

from pythainlp.tokenize import word_tokenize
from pythainlp.tokenize.tcc import tcc_pos

# Break classes; Rust turns them into penalties the user can tune. Positions not listed are forbidden.
SPACE, WORD, TCC = 0, 1, 2

THAI = re.compile(r"[\u0e00-\u0e7f]")
NO_LINE_START = set("\u0e46\u0e2f)]}\u201d\u2019.,!?:;%\u2026")  # ๆ ฯ closing marks
NO_LINE_END = set("([{\u201c\u2018")


def breaks(text: str, tokens: list[str] | None = None) -> list[tuple[int, int]]:
    """Return sorted (char_offset, class); offset is where the new line would start.
    `tokens` must concatenate to `text` (word_tokenize with keep_whitespace=True)."""
    out: dict[int, int] = {}
    pos = 0
    for tok in tokens if tokens is not None else word_tokenize(text, engine="newmm", keep_whitespace=True):
        if 0 < pos < len(text):
            prev, cur = text[pos - 1], text[pos]
            if prev == " " and cur != " ":  # text is pre-collapsed; NBSP is not a break
                out[pos] = SPACE
            elif not prev.isspace() and not cur.isspace() and (THAI.match(prev) or THAI.match(cur)):
                out[pos] = WORD
        if len(tok) > 1 and THAI.match(tok[0]):
            for p in tcc_pos(tok):
                if 0 < p < len(tok):
                    out.setdefault(pos + p, TCC)
        pos += len(tok)

    def allowed(p: int, cls: int) -> bool:
        if text[p] in NO_LINE_START:  # also covers "เด็ก ๆ": the space before ๆ is not a break
            return False
        if cls == SPACE:
            return True
        return text[p - 1] not in NO_LINE_END and not (text[p - 1].isdigit() and text[p].isdigit())

    return sorted((p, cls) for p, cls in out.items() if allowed(p, cls))
