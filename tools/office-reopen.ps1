param([Parameter(Mandatory)][string]$Artifacts)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $Artifacts).Path

$word = New-Object -ComObject Word.Application
try {
    $word.AutomationSecurity = 3
    $doc = $word.Documents.Open((Join-Path $root 'docx.docx'), $false, $true, $false)
    try {
        $text = $doc.Content.Text
        if (!$text.Contains('Office acceptance document') -or !$text.Contains('Revision confirmed') -or
            $doc.Tables.Count -ne 1 -or $doc.Tables.Item([ref]1).Cell(2, 1).Range.Text.TrimEnd([char[]]@(7, 13)) -ne 'Notebook') {
            throw 'Word: text or table mismatch'
        }
    } finally { $doc.Close([ref]0) }
} finally { $word.Quit([ref]0) }

$excel = New-Object -ComObject Excel.Application
try {
    $excel.AutomationSecurity = 3
    $book = $excel.Workbooks.Open((Join-Path $root 'xlsx.xlsx'), 0, $true)
    try {
        $sheet = $book.Worksheets.Item(1)
        $sheet.Calculate()
        $formula = [string]$sheet.Range('B1').Formula
        if (!$formula.StartsWith('=') -or !$formula.Contains('A2:A3') -or
            $sheet.Range('B1').Value2 -ne 9 -or $sheet.Range('A3').Value2 -ne 7) {
            throw "Excel: formula or calculated value mismatch"
        }
    } finally { $book.Close($false) }
} finally { $excel.Quit() }

$existingPowerPoint = @(Get-Process POWERPNT -ErrorAction SilentlyContinue).Count
$powerPoint = New-Object -ComObject PowerPoint.Application
$previousSecurity = $powerPoint.AutomationSecurity
try {
    $powerPoint.AutomationSecurity = 3
    $presentation = $powerPoint.Presentations.Open((Join-Path $root 'pptx.pptx'), -1, 0, 0)
    try {
        if ($presentation.Slides.Count -ne 3 -or
            $presentation.Slides.Item(1).Shapes.Item(1).TextFrame.TextRange.Text -ne 'Office acceptance' -or
            $presentation.Slides.Item(3).Shapes.Item(2).TextFrame.TextRange.Text -ne 'Third slide') {
            throw 'PowerPoint: slide content mismatch'
        }
    } finally { $presentation.Close() }
} finally {
    $powerPoint.AutomationSecurity = $previousSecurity
    if (!$existingPowerPoint -and $powerPoint.Presentations.Count -eq 0) { $powerPoint.Quit() }
}

[ordered]@{
    application_reopen = 'passed'
    word = 'text and table'
    excel = 'formula recalculated to 9'
    powerpoint = '3 slides and edited content'
} | ConvertTo-Json
