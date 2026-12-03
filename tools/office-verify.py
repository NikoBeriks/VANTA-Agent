import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import ZipFile

from pypdf import PdfReader


def part(archive, name):
    return ET.fromstring(archive.read(name))


def texts(element):
    return [node.text for node in element.findall(".//{*}t") if node.text]


def verify(root):
    with ZipFile(root / "docx.docx") as archive:
        assert archive.testzip() is None
        document = part(archive, "word/document.xml")
        assert "Office acceptance document" in texts(document)
        assert "Revision confirmed" in texts(document)
        rows = [texts(row) for row in document.findall(".//{*}tbl/{*}tr")]
        assert rows == [["Item", "Quantity"], ["Notebook", "12"]], rows

    with ZipFile(root / "xlsx.xlsx") as archive:
        assert archive.testzip() is None
        sheet = part(archive, "xl/worksheets/sheet1.xml")
        cells = {cell.attrib["r"]: cell for cell in sheet.findall(".//{*}c")}
        assert cells["A2"].findtext("{*}v") == "2"
        assert cells["A3"].findtext("{*}v") == "7"
        assert cells["B1"].findtext("{*}f") == "SUM(A2:A3)"
        assert cells["B1"].findtext("{*}v") == "9"

    with ZipFile(root / "pptx.pptx") as archive:
        assert archive.testzip() is None
        presentation = part(archive, "ppt/presentation.xml")
        assert len(presentation.findall(".//{*}sldId")) == 3
        first = texts(part(archive, "ppt/slides/slide1.xml"))
        second = texts(part(archive, "ppt/slides/slide2.xml"))
        third = texts(part(archive, "ppt/slides/slide3.xml"))
        assert first == ["Office acceptance", "First slide"], first
        assert second == ["Findings", "Second slide"], second
        assert third == ["Revision confirmed", "Third slide"], third

    pages = {}
    for format, expected in {
        "docx": [["Office acceptance document", "Notebook", "12", "Revision confirmed"]],
        "xlsx": [["Budget total", "2", "7", "9"]],
        "pptx": [["Office acceptance", "First slide"], ["Findings", "Second slide"], ["Revision confirmed", "Third slide"]],
    }.items():
        pdf = PdfReader(root / f"{format}.pdf", strict=True)
        assert len(pdf.pages) == len(expected), (format, len(pdf.pages))
        for page, phrases in zip(pdf.pages, expected, strict=True):
            actual = " ".join(page.extract_text().split())
            for phrase in phrases:
                assert re.search(rf"\b{re.escape(phrase)}\b", actual), (format, phrase, actual)
        pages[format] = len(pdf.pages)
    return {"package_validation": "passed", "formula": "=SUM(A2:A3)", "cached_value": 9, "pdf_pages": pages}


if __name__ == "__main__":
    print(json.dumps(verify(Path(sys.argv[1]))))
