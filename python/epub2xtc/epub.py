"""EPUB -> IR: chapters of headings/paragraphs with break opportunities."""
import posixpath
import re
import zipfile
from urllib.parse import unquote

import lxml.html
from lxml import etree

from pythainlp.tokenize import word_tokenize

from .breaks import breaks
from .review import Reviewer

NS = {
    "c": "urn:oasis:names:tc:opendocument:xmlns:container",
    "o": "http://www.idpf.org/2007/opf",
    "dc": "http://purl.org/dc/elements/1.1/",
}
HEADINGS = {"h1", "h2", "h3", "h4", "h5", "h6"}
BLOCKS = HEADINGS | {
    "p", "div", "li", "blockquote", "pre", "dt", "dd", "figcaption", "td", "th",
    "section", "article", "aside", "header", "footer", "body", "ul", "ol", "table", "tr",
}
SKIP = {"script", "style", "head", "title"}
IMAGES = {"img", "image"}
XML_DECL = re.compile(r"^\s*<\?xml[^>]*\?>")
INVISIBLE = re.compile("[\u200b\u200c\u00ad\ufeff]")


def _tag(el) -> str:
    return el.tag.rsplit("}", 1)[-1].lower() if isinstance(el.tag, str) else ""


def _image(el, base: str, out: list) -> None:
    src = el.get("src") or el.get("xlink:href") or el.get("href")
    if src and not src.startswith("data:"):  # shortcut: inline data: URIs are skipped
        out.append({"k": "img", "src": posixpath.normpath(posixpath.join(base, unquote(src.split("#")[0])))})


def _blocks(el, kind: str, out: list, rv: Reviewer | None, base: str) -> None:
    buf = [el.text or ""]

    def flush():
        text = "".join(buf)
        if rv and text.strip() and (edit := rv.edits.get(f"{rv.chapter}:{len(out)}")):
            text = edit  # the user's own wording for this paragraph
        text = re.sub(r"[ \t\r\n\f]+", " ", INVISIBLE.sub("", text)).strip()
        if text and rv:
            text = rv.fix(text)
            tokens = word_tokenize(text, engine="newmm", custom_dict=rv.trie, keep_whitespace=True)
            rv.scan(text, tokens, (rv.chapter, len(out)))
            out.append({"k": kind, "t": text, "b": breaks(text, tokens)})
        elif text:
            out.append({"k": kind, "t": text, "b": breaks(text)})
        buf.clear()

    for ch in el:
        t = _tag(ch)
        if t in SKIP or not t:
            pass
        elif t == "br":
            flush()
        elif t in IMAGES:
            flush()
            _image(ch, base, out)
        elif t in BLOCKS:
            flush()
            _blocks(ch, "h" if t in HEADINGS else kind if kind == "h" else "p", out, rv, base)
        elif t == "svg" or any(_tag(d) in IMAGES for d in ch.iterdescendants()):
            flush()  # inline wrapper around an image: treat as a container
            _blocks(ch, kind, out, rv, base)
        else:  # shortcut: <br> nested inside inline elements doesn't split the paragraph
            buf.append("".join(ch.itertext()))
        buf.append(ch.tail or "")
    flush()


def read_epub(path: str, rv: Reviewer | None = None) -> dict:
    z = zipfile.ZipFile(path)
    opf_path = etree.fromstring(z.read("META-INF/container.xml")).find(".//c:rootfile", NS).get("full-path")
    opf = etree.fromstring(z.read(opf_path))
    base = posixpath.dirname(opf_path)
    items = {i.get("id"): i.get("href") for i in opf.iterfind(".//o:manifest/o:item", NS)}

    chapters = []
    for ref in opf.iterfind(".//o:spine/o:itemref", NS):
        href = items.get(ref.get("idref"))
        if not href:
            continue
        name = posixpath.normpath(posixpath.join(base, unquote(href)))
        raw = z.read(name)
        # shortcut: assumes UTF-8 XHTML (EPUB default); lxml.html would otherwise guess latin-1
        doc = lxml.html.document_fromstring(XML_DECL.sub("", raw.decode("utf-8-sig", "replace")))
        blocks: list = []
        if rv:
            rv.chapter = len(chapters)
        _blocks(doc.body, "p", blocks, rv, posixpath.dirname(name))
        if blocks:
            title = (rv and rv.titles.get(str(len(chapters)))) or next((b["t"] for b in blocks if b["k"] == "h"), f"Chapter {len(chapters) + 1}")
            chapters.append({"title": title, "blocks": blocks})

    meta = lambda name: (opf.findtext(f".//dc:{name}", "", NS) or "").strip()
    ir = {"title": meta("title"), "author": meta("creator"), "lang": meta("language"), "chapters": chapters}
    if rv:
        ir["issues"] = rv.result()
    return ir
