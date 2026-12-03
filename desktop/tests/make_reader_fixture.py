"""Create synthetic books for native reader acceptance; never uses a real library."""
from pathlib import Path
from zipfile import ZipFile, ZIP_DEFLATED
import json
import sys

sys.stdout.reconfigure(encoding="utf-8")

from reportlab.pdfgen import canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.cidfonts import UnicodeCIDFont

root = Path(sys.argv[1]).resolve()
library = root / "library"
library.mkdir(parents=True, exist_ok=True)
text = "第一章 青山初遇\n" + "山风吹过竹林，主角沿着石阶走向山门，远处传来清脆的钟声。\n" * 120
text += "长段定位：" + "主角沿着长廊继续向前，古老的石壁刻满了往事。" * 350 + "\n"
text += "第二章 银月秘境\n" + "主角找到了银月搜索锚点，决定带着同伴回到山中。\n" * 70
text += "第三章 山外归途\n故事在新的旅途中继续，众人踏上归途。\n"
(library / "01_长篇翻页与定位.txt").write_text(text, encoding="utf-8")
(library / "02_GBK小说.txt").write_bytes(("第一章 编码测试\n这是一本使用国标编码的小说，主角获得了玄星秘法。\n" * 40).encode("gb18030"))

with ZipFile(library / "03_章节链接与插图.epub", "w", ZIP_DEFLATED) as archive:
    archive.writestr("mimetype", "application/epub+zip")
    archive.writestr("META-INF/container.xml", '<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>')
    archive.writestr("OEBPS/content.opf", '<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="b.xhtml" media-type="application/xhtml+xml"/><item id="img" href="picture.svg" media-type="image/svg+xml"/></manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>')
    archive.writestr("OEBPS/a.xhtml", '<html><body><h1 id="start">第一章 山中来信</h1><p>主角读完了信，决定去银月山寻找故人。</p><p><a href="b.xhtml#note">跳转到下一章的注释</a></p><img src="picture.svg" alt="青山插图"/>' + '<p>这段文字用于检查 EPUB 正常翻页与排版。</p>' * 45 + '</body></html>')
    archive.writestr("OEBPS/b.xhtml", '<html><body><h1>第二章 故人重逢</h1><p id="note">这就是章节链接指向的注释，银月山就在远方。</p><p><a href="a.xhtml#start">返回第一章</a></p></body></html>')
    archive.writestr("OEBPS/picture.svg", '<svg xmlns="http://www.w3.org/2000/svg" width="500" height="180"><rect width="500" height="180" fill="#eaf0e8"/><path d="M20 160 L180 30 L290 150 L390 65 L480 160Z" fill="#688777"/></svg>')

pdfmetrics.registerFont(UnicodeCIDFont("STSong-Light"))
pdf = canvas.Canvas(str(library / "04_PDF目录与查找.pdf"))
for page in range(1, 4):
    pdf.bookmarkPage(f"chapter{page}")
    pdf.addOutlineEntry(f"Chapter {page}", f"chapter{page}")
    pdf.setFont("Helvetica", 20)
    pdf.drawString(60, 775, f"Chapter {page}: Cultivation Journey")
    pdf.setFont("STSong-Light", 15)
    pdf.drawString(60, 735, f"第{page}章 修仙秘境与阅读器测试")
    for line in range(16):
        pdf.drawString(60, 690-line*30, f"第{line+1}段：主角继续前行，远处青山与银月相映。")
    pdf.showPage()
pdf.save()

with ZipFile(library / "05_文档阅读.docx", "w", ZIP_DEFLATED) as archive:
    archive.writestr("word/document.xml", '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>第一章 文档来信</w:t></w:r></w:p>' + '<w:p><w:r><w:t>主角发现了文档中的银月山线索。</w:t></w:r></w:p>' * 60 + '</w:body></w:document>')
with ZipFile(library / "06_ZIP成员与进度.zip", "w", ZIP_DEFLATED) as archive:
    archive.writestr("合集/第一部.txt", "第一章 第一部\n" + "这是一部独立的小说，主角在青山修炼。\n" * 90)
    archive.writestr("合集/第二部.txt", "第一章 第二部\n" + "这是另一部小说，主角在银月山中寻找故人。\n" * 90)
(library / "07_损坏文件.docx").write_bytes(b"PK broken document data for reader error handling")
(root / "fixture.json").write_text(json.dumps({"library": str(library), "profile": str(root / "profile"), "books": 7}, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps({"root": str(root), "books": 7}, ensure_ascii=False))
