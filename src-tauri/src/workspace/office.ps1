$ErrorActionPreference = 'Stop'
$root = $PWD.Path

function Test-Formula([string] $formula) {
    $reference = '\$?[A-Z]{1,3}\$?[1-9][0-9]{0,6}'
    $function = '(?:SUM|AVERAGE|MIN|MAX|COUNT|COUNTA|ROUND|ABS|IF)(?=\s*\()'
    $token = "$reference|$function|[0-9]+(?:\.[0-9]+)?|[+*/^%(),.:=<>\-]|[ \t]"
    return $formula.Length -le 512 -and $formula -match "^(?:$token)+$"
}

function Assert-PlainPackage([string] $file, [string] $main, [string] $mime) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($file)
    try {
        $size = 0L
        $seen = @{}
        $verifiedType = $false
        if ($archive.Entries.Count -gt 1024) { throw 'too many parts' }
        foreach ($entry in $archive.Entries) {
            $name = $entry.FullName
            $size += $entry.Length
            if ($size -gt 16MB -or $entry.Length -gt 4MB -or $seen.ContainsKey($name) -or
                $name -match '[\\:%]|(?:^|/)\.\.?(/|$)|^/' -or
                $name -match 'vba|macrosheet|activex|customui|embeddings|externallinks|connections|querytable|webextension') {
                throw 'unsupported or active package part'
            }
            $seen[$name] = $true
            if ($name -notmatch '(\.xml|\.rels)$') { continue }
            $options = New-Object System.Xml.XmlReaderSettings
            $options.DtdProcessing = [System.Xml.DtdProcessing]::Prohibit
            $options.XmlResolver = $null
            $options.MaxCharactersInDocument = 4MB
            $stream = $entry.Open()
            try {
                $reader = [Xml.XmlReader]::Create($stream, $options)
                try {
                    $xml = New-Object System.Xml.XmlDocument
                    $xml.XmlResolver = $null
                    $xml.Load($reader)
                } finally { $reader.Dispose() }
            } finally { $stream.Dispose() }
            if ($name -eq '[Content_Types].xml') {
                $verifiedType = @($xml.DocumentElement.ChildNodes | Where-Object {
                    $_.PartName -ceq "/$main" -and $_.ContentType -ceq $mime
                }).Count -eq 1
                if ($xml.InnerXml -match 'macroEnabled|macroSheet|activeX|oleObject') { throw 'active content type' }
            }
            if ($name -like '*.rels') {
                foreach ($relationship in $xml.DocumentElement.ChildNodes) {
                    if ($relationship.LocalName -ne 'Relationship') { continue }
                    if ($relationship.TargetMode -match 'external' -or
                        $relationship.Target -match '[:\\%]|^//' -or $relationship.Type -match '/(?:oleObject|package|attachedTemplate)$') {
                        throw 'external or embedded content'
                    }
                }
            }
            if ($xml.SelectSingleNode("//*[local-name()='instrText' or local-name()='fldSimple' or local-name()='definedName' or local-name()='oleObject'] | //@action")) {
                throw 'unsupported field, action or defined name'
            }
            if ($main -eq 'xl/workbook.xml') {
                foreach ($formula in $xml.SelectNodes("//*[local-name()='f' or local-name()='formula' or local-name()='formula1' or local-name()='formula2']")) {
                    if ($formula.InnerText -and !(Test-Formula $formula.InnerText)) { throw 'unsupported formula' }
                }
            }
        }
        if (!$verifiedType -or !$seen.ContainsKey($main)) { throw 'unexpected document format' }
    } finally { $archive.Dispose() }
}

$app = $null
$document = $null
$security = $null
$ownsApp = $false
$stage = 'request'
$exitCode = 0
try {
    $request = [IO.File]::ReadAllText([IO.Path]::Combine($root, 'request.json')) | ConvertFrom-Json
    $format = [string]$request.format
    $input = [IO.Path]::Combine($root, "input.$format")
    $export = $request.action -eq 'export_pdf'
    $output = [IO.Path]::Combine($root, "output.$format")
    if ($export) { $output = [IO.Path]::Combine($root, 'output.pdf') }

    $stage = 'package'
    switch ($format) {
        'docx' {
            $program = 'WINWORD'; $progid = 'Word.Application'
            $main = 'word/document.xml'
            $type = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml'
        }
        'xlsx' {
            $program = 'EXCEL'; $progid = 'Excel.Application'
            $main = 'xl/workbook.xml'
            $type = 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml'
        }
        'pptx' {
            $program = 'POWERPNT'; $progid = 'PowerPoint.Application'
            $main = 'ppt/presentation.xml'
            $type = 'application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml'
        }
        default { throw 'unsupported format' }
    }
    $existing = Test-Path -LiteralPath $input -PathType Leaf
    if ($existing) { Assert-PlainPackage $input $main $type }
    if ($format -eq 'xlsx' -and !$export) {
        foreach ($item in $request.content.cells) {
            if ($item.formula -and !(Test-Formula $item.formula)) { throw 'unsupported formula' }
        }
    }

    $stage = 'activate'
    $ownsApp = $format -ne 'pptx' -or [Diagnostics.Process]::GetProcessesByName($program).Length -eq 0
    $app = New-Object -ComObject $progid
    $security = $app.AutomationSecurity
    $app.AutomationSecurity = 3

    $stage = 'open'
    switch ($format) {
        'docx' {
            if ($existing) { $document = $app.Documents.Open($input, $false, $export, $false) }
            else { $document = $app.Documents.Add([Type]::Missing, $false, 0, $false) }

            $stage = 'save'
            if ($export) {
                $document.ExportAsFixedFormat($output, 17)
            } else {
                foreach ($paragraph in $request.content.paragraphs) {
                    $pos = $document.Content.End - 1
                    $document.Range($pos, $pos).InsertAfter(([string]$paragraph).Replace("`n", "`r") + "`r")
                }
                $rows = $request.content.table
                if ($rows.Count -gt 0) {
                    $pos = $document.Content.End - 1
                    $table = $document.Tables.Add($document.Range($pos, $pos), $rows.Count, $rows[0].Count)
                    $table.Borders.Enable = 1
                    for ($r = 0; $r -lt $rows.Count; $r++) {
                        for ($c = 0; $c -lt $rows[$r].Count; $c++) {
                            $table.Cell($r + 1, $c + 1).Range.Text = [string]$rows[$r][$c]
                        }
                    }
                }
                $document.SaveAs2($output, 12, $false, '', $false)
            }
        }
        'xlsx' {
            if ($existing) { $document = $app.Workbooks.Open($input, 0, $export) }
            else { $document = $app.Workbooks.Add(-4167) }

            $stage = 'save'
            if ($export) {
                $document.ExportAsFixedFormat(0, $output)
            } else {
                $sheet = $document.Worksheets.Item(1)
                foreach ($item in $request.content.cells) {
                    $cell = $sheet.Range([string]$item.address)
                    if ($item.formula) {
                        $cell.NumberFormat = [string]$app.International(26) # xlGeneralFormatName
                        $cell.Formula = [string]$item.formula
                    } elseif ($item.value -is [string]) {
                        $cell.NumberFormat = '@'
                        $cell.Value2 = [string]$item.value
                    } elseif ($item.value -is [bool]) {
                        $cell.Value2 = [bool]$item.value
                    } else {
                        $cell.Value2 = [double]$item.value
                    }
                }
                $sheet.Calculate()
                $document.SaveAs($output, 51)
            }
        }
        'pptx' {
            if ($existing) { $document = $app.Presentations.Open($input, ([int]$export * -1), 0, 0) }
            else { $document = $app.Presentations.Add(0) }

            $stage = 'save'
            if ($export) {
                $document.SaveAs($output, 32)
            } else {
                $width = $document.PageSetup.SlideWidth - 96
                $height = $document.PageSetup.SlideHeight - 170
                foreach ($item in $request.content.slides) {
                    $slide = $document.Slides.Add($document.Slides.Count + 1, 12)
                    $title = $slide.Shapes.AddTextbox(1, 48, 36, $width, 85).TextFrame2
                    $title.WordWrap = -1
                    $title.AutoSize = 2
                    $title.TextRange.Text = [string]$item.title
                    $title.TextRange.Font.Size = 34
                    $title.TextRange.Font.Bold = -1
                    $body = $slide.Shapes.AddTextbox(1, 48, 143, $width, $height).TextFrame2
                    $body.WordWrap = -1
                    $body.AutoSize = 2
                    $body.TextRange.Text = [string]$item.body
                    $body.TextRange.Font.Size = 22
                }
                $document.SaveAs($output, 24)
            }
        }
    }
} catch {
    $exitCode = 1
    [IO.File]::WriteAllText([IO.Path]::Combine($root, 'error.txt'), "$stage / $($_.Exception.HResult) / $($_.InvocationInfo.ScriptLineNumber)")
} finally {
    if ($document) {
        try {
            switch ($format) {
                'docx' { $document.Close([ref]0) }
                'xlsx' { $document.Close($false) }
                'pptx' { $document.Saved = -1; $document.Close() }
            }
        } catch { }
    }
    if ($app) {
        if ($null -ne $security) { try { $app.AutomationSecurity = $security } catch { } }
        if ($ownsApp) {
            try {
                if ($format -eq 'docx') { $app.Quit([ref]0) }
                elseif ($format -ne 'pptx' -or $app.Presentations.Count -eq 0) { $app.Quit() }
            } catch { }
        }
    }
}
exit $exitCode
