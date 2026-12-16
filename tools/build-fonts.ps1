$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$fontRoot = Join-Path $root "assets\fonts"

Add-Type -AssemblyName System.Drawing

function Set-Bytes {
    param([byte[]]$Target, [int]$Offset, [byte[]]$Value)
    [System.Buffer]::BlockCopy($Value, 0, $Target, $Offset, $Value.Length)
}

function Build-Font {
    param([string]$InputName, [string]$OutputName, [int]$Em = 64, [int]$First = 32, [int]$Last = 126,
        [single]$Left = 2, [single]$ColonRaise = 0)

    $inputPath = Join-Path $fontRoot $InputName
    $outputPath = Join-Path $fontRoot $OutputName
    $privateFonts = [System.Drawing.Text.PrivateFontCollection]::new()
    $privateFonts.AddFontFile($inputPath)
    $family = $privateFonts.Families[0]
    $font = [System.Drawing.Font]::new($family, [single]$Em, [System.Drawing.FontStyle]::Regular, [System.Drawing.GraphicsUnit]::Pixel)
    $format = [System.Drawing.StringFormat]::GenericTypographic
    $format.FormatFlags = $format.FormatFlags -bor [System.Drawing.StringFormatFlags]::MeasureTrailingSpaces
    $width = $Em
    $height = $Em * 5 / 4
    $first = $First
    $last = $Last
    $count = $last - $first + 1
    $glyphPixels = $width * $height
    $bitmapOffset = 32
    $advanceOffset = $bitmapOffset + $count * $glyphPixels
    $totalSize = $advanceOffset + $count * 2
    $payload = [byte[]]::new($totalSize)
    Set-Bytes $payload 0 ([System.Text.Encoding]::ASCII.GetBytes("AERFNT01"))
    Set-Bytes $payload 8 ([System.BitConverter]::GetBytes([uint16]$first))
    Set-Bytes $payload 10 ([System.BitConverter]::GetBytes([uint16]$last))
    Set-Bytes $payload 12 ([System.BitConverter]::GetBytes([uint16]$width))
    Set-Bytes $payload 14 ([System.BitConverter]::GetBytes([uint16]$height))
    Set-Bytes $payload 16 ([System.BitConverter]::GetBytes([uint32]$bitmapOffset))
    Set-Bytes $payload 20 ([System.BitConverter]::GetBytes([uint32]$advanceOffset))
    Set-Bytes $payload 24 ([System.BitConverter]::GetBytes([uint32]$totalSize))

    for ($codepoint = $first; $codepoint -le $last; $codepoint++) {
        $index = $codepoint - $first
        $glyph = [string][char]$codepoint
        $bitmap = [System.Drawing.Bitmap]::new($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.Clear([System.Drawing.Color]::Transparent)
        $graphics.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
        $top = 1.0 * $Em / 64
        if ($glyph -eq ":") { $top -= $ColonRaise * $Em }
        $graphics.DrawString($glyph, $font, [System.Drawing.Brushes]::White, [System.Drawing.PointF]::new($Left * $Em / 64, $top), $format)
        $graphics.Flush()
        for ($y = 0; $y -lt $height; $y++) {
            for ($x = 0; $x -lt $width; $x++) {
                $payload[$bitmapOffset + $index * $glyphPixels + $y * $width + $x] = $bitmap.GetPixel($x, $y).A
            }
        }
        $measured = $graphics.MeasureString($glyph, $font, 4096, $format).Width
        $advance = [uint16][Math]::Max(1, [Math]::Min(65535, [Math]::Ceiling($measured)))
        Set-Bytes $payload ($advanceOffset + $index * 2) ([System.BitConverter]::GetBytes($advance))
        $graphics.Dispose()
        $bitmap.Dispose()
    }

    $font.Dispose()
    $privateFonts.Dispose()
    [System.IO.File]::WriteAllBytes($outputPath, $payload)
    Write-Output $outputPath
}

Build-Font "CHDomRound-Regular.ttf" "CHDomRound-Regular.aerfont"
Build-Font "RobotoMono-Variable.ttf" "RobotoMono-Regular.aerfont"
# The lock-screen clock: CH Dom Round Medium digits and colon, large enough
# to be drawn at full size without upscaling.
# No left padding, so the clock centres exactly; the colon is lifted to the
# middle of the digits (digit height 0.706 em, colon 0.51 em).
Build-Font "CHDomRound-Medium.ttf" "CHDomRound-Medium-Clock.aerfont" -Em 224 -First 48 -Last 58 -Left 0 -ColonRaise 0.098

