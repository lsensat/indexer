# Run with Windows PowerShell to regenerate a button icon's alpha mask.
param([ValidateSet('filter', 'sync')][string]$Icon = 'filter')
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore
[xml]$source = Get-Content -LiteralPath (Join-Path $PSScriptRoot "$Icon.svg") -Raw
$svg = $source.DocumentElement
$size = 64
$scale = $size / 24
$geometry = [Windows.Media.Geometry]::Parse($svg.path.d)
$width = [double]::Parse($svg.GetAttribute('stroke-width'), [Globalization.CultureInfo]::InvariantCulture)
$pen = [Windows.Media.Pen]::new([Windows.Media.Brushes]::White, $width)
$pen.StartLineCap = $pen.EndLineCap = [Windows.Media.PenLineCap]::Round
$pen.LineJoin = [Windows.Media.PenLineJoin]::Round
$visual = [Windows.Media.DrawingVisual]::new()
$drawing = $visual.RenderOpen()
$drawing.PushTransform([Windows.Media.ScaleTransform]::new($scale, $scale))
$drawing.DrawGeometry($null, $pen, $geometry)
$drawing.Close()
$bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new(
    $size, $size, 96, 96, [Windows.Media.PixelFormats]::Pbgra32
)
$bitmap.Render($visual)
$pixels = [byte[]]::new($size * $size * 4)
$bitmap.CopyPixels($pixels, $size * 4, 0)
$alpha = [byte[]]::new($size * $size)
for ($i = 0; $i -lt $alpha.Length; $i++) {
    $alpha[$i] = $pixels[$i * 4 + 3]
}
[IO.File]::WriteAllBytes((Join-Path $PSScriptRoot "$Icon-alpha.bin"), $alpha)
