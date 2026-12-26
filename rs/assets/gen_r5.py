"""R5 の型紙を Python から書き出す(差分試験が同じ作り方で古さを見張る)。"""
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
