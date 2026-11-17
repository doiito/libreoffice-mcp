#!/usr/bin/env python3
"""Create a clearly synthetic DOCX demo and values without external applications."""
import json
from pathlib import Path
import sys
from zipfile import ZipFile, ZIP_STORED

destination = Path(sys.argv[1])
destination.mkdir(parents=True, exist_ok=False)
w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
rel = "http://schemas.openxmlformats.org/package/2006/relationships"
parts = {
    "[Content_Types].xml": '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>',
    "_rels/.rels": f'<Relationships xmlns="{rel}"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>',
    "word/_rels/document.xml.rels": f'<Relationships xmlns="{rel}"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>',
    "word/styles.xml": f'<w:styles xmlns:w="{w}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:rPr><w:rFonts w:eastAsia="宋体"/></w:rPr></w:style></w:styles>',
    "word/document.xml": f'<w:document xmlns:w="{w}"><w:body><w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>客户：{{{{客户.</w:t></w:r><w:r><w:t>名称}}}}</w:t></w:r></w:p><w:p><w:r><w:t>说明：{{{{说明}}}}</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>',
}
with ZipFile(destination / "template.docx", "x", compression=ZIP_STORED) as package:
    for name, text in parts.items():
        package.writestr(name, text.encode())
(destination / "values.json").write_text(json.dumps({"客户.名称": "示例科技有限公司", "说明": "第一行\n第二行\t含特殊字符 <&>"}, ensure_ascii=False, indent=2) + "\n")
print(destination)
