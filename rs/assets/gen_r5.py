"""Rust 版に埋め込む型紙を Python から書き出す(差分試験が同じ作り方で古さを見張る)。

    cd ツールのフォルダ && python rs/assets/gen_r5.py
"""
import struct, sys
sys.path.insert(0, ".")  # ツールのフォルダで python rs/assets/gen_r5.py と動かす
from pathlib import Path
out = bytearray()
for cp in range(0x80, 0x10000):
    if 0xD800 <= cp <= 0xDFFF:
        continue
    try:
        b = chr(cp).encode("cp932")
    except UnicodeEncodeError:
        continue
    out += struct.pack(">HH", cp, b[0] if len(b) == 1 else (b[0] << 8 | b[1]))
Path("rs/assets/cp932_encode.bin").write_bytes(bytes(out))
# 読む側: 1 バイトで読める字(0x80〜0xFF)と、2 バイトで読める字。Python の cp932 で読めたものだけ
dec = bytearray()
singles = set()
for b in range(0x80, 0x100):
    try:
        ch = bytes([b]).decode("cp932")
    except UnicodeDecodeError:
        continue
    singles.add(b)
    dec += struct.pack(">HH", b, ord(ch))
for lead in range(0x80, 0x100):
    if lead in singles:
        continue
    for trail in range(0x00, 0x100):
        try:
            ch = bytes([lead, trail]).decode("cp932")
        except UnicodeDecodeError:
            continue
        if len(ch) == 1:
            dec += struct.pack(">HH", lead << 8 | trail, ord(ch))
Path("rs/assets/cp932_decode.bin").write_bytes(bytes(dec))
from dbviewer import printing
from dbviewer.reports import render
class S:
    extra_css = "@@EXTRACSS@@"
    def to_css(self): return "@@PAGECSS@@"
    def screen_css(self): return "@@SCREENCSS@@"
rep = printing.Report(title="@@TITLE@@", setup=S())
rep.add_sheet("@@SHEET@@")
html = printing.render_html(rep).replace('<div class="sheet">@@SHEET@@</div>', "@@SHEETS@@")
Path("rs/assets/print_page.html").write_text(html, encoding="utf-8", newline="")
Path("rs/assets/print_report.css").write_text(render._CSS % {"size": "@@SIZE@@"}, encoding="utf-8", newline="")
Path("rs/assets/print_view.css").write_text(render._VIEW_CSS % {"pt": "@@PT@@"}, encoding="utf-8", newline="")
print(len(out) // 4, html.count("@@"))
