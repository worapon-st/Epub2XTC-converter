import zipfile

from pythainlp.tokenize.tcc import tcc_pos

from epub2xtc.breaks import SPACE, breaks
from epub2xtc.epub import read_epub

TEXT = "เด็ก ๆ ที่โรงพยาบาลกำลังเก็บน้ำ(ดื่ม) ราคา ๑๒๓ บาท Hello world"
MARKS = set("ัิีึืฺุู็่้๊๋์ํ๎")


def test_no_break_inside_tcc():
    thai_run_bounds = {0}
    for start in range(len(TEXT)):  # TCC boundaries of every Thai run
        if start == 0 or TEXT[start - 1] in " ()":
            end = start
            while end < len(TEXT) and "฀" <= TEXT[end] <= "๿":
                end += 1
            thai_run_bounds |= {start + p for p in tcc_pos(TEXT[start:end])} | {start}
    for pos, pen in breaks(TEXT):
        assert TEXT[pos] not in MARKS and TEXT[pos] not in "ๆ)"
        if pen != SPACE and "฀" <= TEXT[pos - 1] <= "๿" and "฀" <= TEXT[pos] <= "๿":
            assert pos in thai_run_bounds, (pos, TEXT[pos - 3 : pos + 3])


def test_mai_yamok_and_digits_stay_attached():
    b = dict(breaks(TEXT))
    assert TEXT.index("ๆ") not in b
    i = TEXT.index("๑")
    assert i + 1 not in b and i + 2 not in b


def test_read_epub(tmp_path):
    p = tmp_path / "b.epub"
    with zipfile.ZipFile(p, "w") as z:
        z.writestr("mimetype", "application/epub+zip")
        z.writestr("META-INF/container.xml", '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/c.opf"/></rootfiles></container>')
        z.writestr("OEBPS/c.opf", '<package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>ทดสอบ</dc:title><dc:creator>ผู้เขียน</dc:creator></metadata><manifest><item id="a" href="a.xhtml"/></manifest><spine><itemref idref="a"/></spine></package>')
        z.writestr("OEBPS/a.xhtml", "<html><body><h1>บทที่ ๑</h1><p>สวัสดี&nbsp;ครับ<br/>บรรทัดสอง <b>หนา</b></p><div>ข้อความ<p>ใน</p>ท้าย</div></body></html>")
    ir = read_epub(str(p))
    assert ir["title"] == "ทดสอบ" and ir["author"] == "ผู้เขียน"
    ch = ir["chapters"][0]
    assert ch["title"] == "บทที่ ๑"
    assert [b["t"] for b in ch["blocks"]] == ["บทที่ ๑", "สวัสดี\xa0ครับ", "บรรทัดสอง หนา", "ข้อความ", "ใน", "ท้าย"]


def test_review_detects_groups_and_applies(tmp_path):
    from epub2xtc.review import Reviewer, apply_decisions, load_store, save_store
    from pythainlp.tokenize import word_tokenize

    store_path = tmp_path / "review.json"
    texts = ["ผมไปโรงพยบาลเมื่อวาน", "เธอก็ไปโรงพยบาลด้วย", "เด็็กเล่นกับนายฟลุ๊คกี้"]

    def run(store):
        rv = Reviewer(store, "book")
        out = []
        for t in texts:
            t = rv.fix(t)
            rv.scan(t, word_tokenize(t, engine="newmm", custom_dict=rv.trie, keep_whitespace=True), (0, len(out)))
            out.append(t)
        return rv.result(), out

    issues, _ = run(load_store(store_path))
    by_type = {i["type"]: i for i in issues}
    assert by_type["encoding"]["suggestions"] == ["เด็ก"]
    assert by_type["spelling"]["original"] == "โรงพยบาล" and by_type["spelling"]["count"] == 2
    assert by_type["spelling"]["suggestions"][0] == "โรงพยาบาล"
    assert issues[0]["type"] == "encoding"  # safe fixes first

    store = load_store(store_path)
    apply_decisions(store, "book", [
        {"action": "replace", "original": "โรงพยบาล", "replacement": "โรงพยาบาล"},
        {"action": "replace", "original": "เด็็ก", "replacement": "เด็ก"},
        *({"action": "dictionary", "original": i["original"]} for i in issues if i["type"] == "unknown"),
    ])
    save_store(store, store_path)
    issues, out = run(load_store(store_path))
    assert issues == [] and out[0] == "ผมไปโรงพยาบาลเมื่อวาน" and out[2].startswith("เด็กเล่น")

    assert by_type["spelling"]["contexts"][1][3:] == [0, 1]  # chapter, block for jump-to-page

    apply_decisions(store, "book", [{"action": "forget", "kind": "replace", "original": "โรงพยบาล"}])
    assert "โรงพยบาล" not in store["books"]["book"]["replace"]


def test_images_and_serve(tmp_path, monkeypatch):
    import io, json
    from epub2xtc import __main__ as cli, review

    p = tmp_path / "i.epub"
    with zipfile.ZipFile(p, "w") as z:
        z.writestr("META-INF/container.xml", '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/c.opf"/></rootfiles></container>')
        z.writestr("OPS/c.opf", '<package xmlns="http://www.idpf.org/2007/opf"><metadata/><manifest><item id="a" href="text/a.xhtml"/></manifest><spine><itemref idref="a"/></spine></package>')
        z.writestr("OPS/text/a.xhtml", '<html><body><p>ก่อน<img src="../img/a%20b.png"/>หลัง</p><svg><image xlink:href="../img/c.jpg"/></svg></body></html>')
    blocks = read_epub(str(p))["chapters"][0]["blocks"]
    assert [(b["k"], b.get("src") or b["t"]) for b in blocks] == [("p", "ก่อน"), ("img", "OPS/img/a b.png"), ("p", "หลัง"), ("img", "OPS/img/c.jpg")]

    monkeypatch.setattr(review, "STORE", tmp_path / "store.json")
    monkeypatch.setattr(cli, "load_store", lambda: review.load_store(tmp_path / "store.json"))
    monkeypatch.setattr(cli, "save_store", lambda s: review.save_store(s, tmp_path / "store.json"))
    lines = [json.dumps({"path": str(p)}), json.dumps({"path": "missing.epub"}), json.dumps({"path": str(p), "cmd": "store", "decisions": [{"action": "dictionary", "original": "หลัง"}]})]
    out = io.BytesIO()
    monkeypatch.setattr(cli.sys, "stdin", type("S", (), {"buffer": io.BytesIO(chr(10).join(lines).encode())})())
    monkeypatch.setattr(cli.sys, "stdout", type("S", (), {"buffer": out})())
    cli.serve()
    replies = [json.loads(l) for l in out.getvalue().decode().splitlines()]
    assert replies[0] == {"ok": "ready"} and replies[1]["ok"]["chapters"] and "error" in replies[2]
    assert replies[3]["ok"]["dictionary"] == ["หลัง"]


def test_doubled_vowels_titles_and_edits(tmp_path):
    from epub2xtc.review import Reviewer, apply_decisions, load_store

    p = tmp_path / "e.epub"
    with zipfile.ZipFile(p, "w") as z:
        z.writestr("META-INF/container.xml", '<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>')
        z.writestr("c.opf", '<package xmlns="http://www.idpf.org/2007/opf"><metadata/><manifest><item id="a" href="a.xhtml"/></manifest><spine><itemref idref="a"/></spine></package>')
        z.writestr("a.xhtml", "<html><body><h1>บทแรก</h1><p>ดีมากกว่าาเดิม ใส่แว่นตาาไป</p><p>ย่อหน้าสอง</p></body></html>")
    store = load_store(tmp_path / "s.json")
    issues = read_epub(str(p), Reviewer(store, "b"))["issues"]
    fixes = {i["original"]: i["suggestions"] for i in issues if i["type"] == "encoding"}
    assert fixes == {"มากกว่าา": ["มากกว่า"], "แว่นตาา": ["แว่นตา"]}

    apply_decisions(store, "b", [{"action": "title", "original": "0", "replacement": "ชื่อใหม่"}, {"action": "edit", "original": "0:2", "replacement": "แก้ แล้ว"}])
    ch = read_epub(str(p), Reviewer(store, "b"))["chapters"][0]
    assert ch["title"] == "ชื่อใหม่" and [b["t"] for b in ch["blocks"]][1:] == ["ดีมากกว่าาเดิม ใส่แว่นตาาไป", "แก้ แล้ว"]
    apply_decisions(store, "b", [{"action": "forget", "kind": "title", "original": "0"}, {"action": "forget", "kind": "edit", "original": "0:2"}])
    assert store["books"]["b"] == {"titles": {}, "edits": {}}
