param(
    [string]$Output = (Join-Path $PSScriptRoot "..\assets\lumabar.ico")
)

Add-Type -AssemblyName System.Drawing

# 16x16 像素网格按整数倍放大，所有尺寸都保持硬边，不产生抗锯齿模糊。
$sizes = @(16, 32, 48, 64, 128, 256)
$frames = @()

function Draw-PixelRect {
    param(
        [System.Drawing.Graphics]$Graphics,
        [int]$Unit,
        [int]$X,
        [int]$Y,
        [int]$Width,
        [int]$Height,
        [System.Drawing.Color]$Color
    )

    $brush = New-Object System.Drawing.SolidBrush $Color
    $Graphics.FillRectangle($brush, $X * $Unit, $Y * $Unit, $Width * $Unit, $Height * $Unit)
    $brush.Dispose()
}

foreach ($size in $sizes) {
    $unit = [int]($size / 16)
    $bitmap = New-Object System.Drawing.Bitmap $size, $size
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.Clear([System.Drawing.Color]::Transparent)

    $ink = [System.Drawing.Color]::FromArgb(255, 17, 24, 39)
    $blue = [System.Drawing.Color]::FromArgb(255, 37, 99, 235)
    $blueLight = [System.Drawing.Color]::FromArgb(255, 96, 165, 250)
    $blueDark = [System.Drawing.Color]::FromArgb(255, 29, 78, 216)
    $white = [System.Drawing.Color]::White
    $ice = [System.Drawing.Color]::FromArgb(255, 250, 204, 21)

    Draw-PixelRect $graphics $unit 2 1 12 14 $ink
    Draw-PixelRect $graphics $unit 1 2 14 12 $ink
    Draw-PixelRect $graphics $unit 3 2 10 12 $blue
    Draw-PixelRect $graphics $unit 2 3 12 10 $blue
    Draw-PixelRect $graphics $unit 3 2 10 1 $blueLight
    Draw-PixelRect $graphics $unit 2 3 1 10 $blueLight
    Draw-PixelRect $graphics $unit 12 3 1 10 $blueDark
    Draw-PixelRect $graphics $unit 3 12 10 1 $blueDark

    Draw-PixelRect $graphics $unit 5 4 2 7 $white
    Draw-PixelRect $graphics $unit 5 9 5 2 $white
    Draw-PixelRect $graphics $unit 10 4 2 2 $ice

    $stream = New-Object System.IO.MemoryStream
    $bitmap.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
    $frames += [pscustomobject]@{
        Size = $size
        Data = $stream.ToArray()
    }

    $stream.Dispose()
    $graphics.Dispose()
    $bitmap.Dispose()
}

$directory = Split-Path -Parent $Output
if (-not (Test-Path -LiteralPath $directory)) {
    New-Item -ItemType Directory -Path $directory -Force | Out-Null
}

$file = [System.IO.File]::Create($Output)
$writer = New-Object System.IO.BinaryWriter $file
$writer.Write([uint16]0)
$writer.Write([uint16]1)
$writer.Write([uint16]$frames.Count)

$offset = 6 + (16 * $frames.Count)
foreach ($frame in $frames) {
    $dimension = if ($frame.Size -ge 256) { 0 } else { $frame.Size }
    $writer.Write([byte]$dimension)
    $writer.Write([byte]$dimension)
    $writer.Write([byte]0)
    $writer.Write([byte]0)
    $writer.Write([uint16]1)
    $writer.Write([uint16]32)
    $writer.Write([uint32]$frame.Data.Length)
    $writer.Write([uint32]$offset)
    $offset += $frame.Data.Length
}

foreach ($frame in $frames) {
    $writer.Write($frame.Data)
}

$writer.Dispose()
$file.Dispose()
