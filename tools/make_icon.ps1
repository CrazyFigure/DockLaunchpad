# 生成晴空系列主图标、启动台和设置入口，共用 100 × 100 设计坐标。
# 用法：pwsh -File tools/make_icon.ps1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-RoundedPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

# 按选稿的斜向渐变填充，三色底板在中点过渡到亮蓝。
function Fill-IconPath($g, $path, [string[]]$colors) {
    $bounds = $path.GetBounds()
    $start = [System.Drawing.PointF]::new($bounds.X, $bounds.Y)
    $end = [System.Drawing.PointF]::new($bounds.X + 0.32 * $bounds.Width, $bounds.Bottom)
    $stops = [System.Drawing.Drawing2D.ColorBlend]::new($colors.Count)
    $stops.Colors = @($colors | ForEach-Object { [System.Drawing.ColorTranslator]::FromHtml("#$_") })
    $stops.Positions = if ($colors.Count -eq 3) { @(0, 0.5, 1) } else { @(0, 1) }
    $brush = [System.Drawing.Drawing2D.LinearGradientBrush]::new($start, $end, $stops.Colors[0], $stops.Colors[-1])
    $brush.WrapMode = 'TileFlipXY'
    $brush.InterpolationColors = $stops
    $g.FillPath($brush, $path)
    $brush.Dispose()
    $path.Dispose()
}

# 以图标中心为原点，旋转拼接八个圆角齿，中心镂空露出蓝色底板。
function Draw-SettingsGear($g, $ice) {
    $gear = [Drawing.Drawing2D.GraphicsPath]::new()
    for ($i=0;$i -lt 8;$i++) {
        $part = [Drawing.Drawing2D.GraphicsPath]::new()
        $part.AddBezier(-9.95,-24.02,-7,-25,-7,-26,-6.4,-30.5)
        $part.AddBezier(-6.4,-30.5,-6,-33.6,-5,-34,-2.8,-34)
        $part.AddLine(-2.8,-34,2.8,-34)
        $part.AddBezier(2.8,-34,5,-34,6,-33.6,6.4,-30.5)
        $part.AddBezier(6.4,-30.5,7,-26,7,-25,9.95,-24.02)
        $m=[Drawing.Drawing2D.Matrix]::new()
        $m.Rotate(45*$i)
        $part.Transform($m)
        $gear.AddPath($part,$true)
        $part.Dispose()
        $m.Dispose()
    }
    $gear.CloseFigure()
    $gear.AddEllipse(-16,-16,32,32)
    Fill-IconPath $g $gear $ice
}

function New-IconPng([int]$size, [switch]$Launchpad, [switch]$Settings) {
    # 超采样后统一缩小，保留小尺寸下的圆角和网格间隙。
    $base = 800
    $bmp = New-Object System.Drawing.Bitmap $base, $base
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.ScaleTransform(8, 8)
    Fill-IconPath $g (New-RoundedPath 2 2 96 96 24) @('59ccff','247dff','243bd4')
    $rim = New-RoundedPath 2.7 2.7 94.6 94.6 23.3
    $pen = [System.Drawing.Pen]::new([System.Drawing.Color]::FromArgb(66,255,255,255), 1.4)
    $g.DrawPath($pen, $rim)
    $rim.Dispose()
    $pen.Dispose()

    $ice = @('ffffff','c7eeff')
    $blue = @('ffffff','92cfff')
    $cyan = @('9dffff','42dfff')
    if ($Launchpad -or $Settings) {
        if ($Settings) {
            $g.TranslateTransform(50,50)
            Draw-SettingsGear $g $ice
            # E 稿把启动台星芒缩至七成，将原中心 (66,34) 对齐齿轮中心。
            $g.ScaleTransform(0.7,0.7)
            $g.TranslateTransform(-66,-34)
        } else {
            # 启动台沿用 A 的三块方格和右上四芒星。
            Fill-IconPath $g (New-RoundedPath 21 21 26 26 7) $ice
            Fill-IconPath $g (New-RoundedPath 21 53 26 26 7) $blue
            Fill-IconPath $g (New-RoundedPath 53 53 26 26 7) $ice
        }
        $star = [System.Drawing.Drawing2D.GraphicsPath]::new()
        $star.AddBezier(64,19,65.3,15,66.7,15,68,19)
        $star.AddBezier(68,19,71,29,72,29,81,32)
        $star.AddBezier(81,32,84.4,33.3,84.4,34.7,81,36)
        $star.AddBezier(81,36,72,39,71,40,68,49)
        $star.AddBezier(68,49,66.7,52.4,65.3,52.4,64,49)
        $star.AddBezier(64,49,61,40,60,39,51,36)
        $star.AddBezier(51,36,47.6,34.7,47.6,33.3,51,32)
        $star.AddBezier(51,32,60,29,61,28,64,19)
        $star.CloseFigure()
        Fill-IconPath $g $star $cyan
    } else {
        # A2 的浅蓝托盘及白色前沿位于最后一排图标下方。
        $dock = [System.Drawing.Drawing2D.GraphicsPath]::new()
        $dock.AddBezier(14,68,15,65,16,65,19,65)
        $dock.AddLine(19,65,81,65)
        $dock.AddBezier(81,65,84,65,85,65,86,68)
        $dock.AddLine(86,68,90,77)
        $dock.AddBezier(90,77,92,82,89,84,84,84)
        $dock.AddLine(84,84,16,84)
        $dock.AddBezier(16,84,11,84,8,82,10,77)
        $dock.CloseFigure()
        $tray = [System.Drawing.SolidBrush]::new([System.Drawing.ColorTranslator]::FromHtml('#bdeaff'))
        $g.FillPath($tray, $dock)
        $edge = New-RoundedPath 11 77 78 6 3
        $g.FillPath([System.Drawing.Brushes]::White, $edge)
        $edge.Dispose()
        $tray.Dispose()
        $dock.Dispose()

        # 原稿格宽 16，缩小一成，中心间距仍为 21。
        $cell = 14.4
        for ($row = 0; $row -lt 3; $row++) {
            for ($col = 0; $col -lt 3; $col++) {
                $x = 29 + 21 * $col - $cell / 2
                $y = 24 + 21 * $row - $cell / 2
                $colors = $ice
                if (($row -eq 0 -and $col -eq 1) -or ($row -eq 1 -and $col -eq 0)) { $colors = $blue }
                if ($row -eq 2 -and $col -eq 2) { $colors = $cyan }
                Fill-IconPath $g (New-RoundedPath $x $y $cell $cell 4) $colors
            }
        }
    }
    $g.Dispose()
    if ($size -ne $base) {
        $small = New-Object System.Drawing.Bitmap $size, $size
        $g2 = [System.Drawing.Graphics]::FromImage($small)
        $g2.InterpolationMode = 'HighQualityBicubic'
        $g2.SmoothingMode = 'AntiAlias'
        $g2.PixelOffsetMode = 'HighQuality'
        $g2.DrawImage($bmp, 0, 0, $size, $size)
        $g2.Dispose()
        $bmp.Dispose()
        $bmp = $small
    }
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    ,$ms.ToArray()
}

# 两个入口在应用内按实际槽位缩放。
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot '..\assets\settings.png'), (New-IconPng 256 -Settings))
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot '..\assets\launchpad.png'), (New-IconPng 256 -Launchpad))
$sizes = @(16, 24, 32, 48, 64, 128, 256)
$images = @()
foreach ($s in $sizes) { $png = New-IconPng $s; $images += ,@($s, $png) }

$out = Join-Path $PSScriptRoot '..\assets\app.ico'
$fs = [System.IO.File]::Create($out)
$bw = New-Object System.IO.BinaryWriter $fs
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
foreach ($img in $images) {
    $s = $img[0]; $data = $img[1]
    $dim = $s; if ($s -ge 256) { $dim = 0 }
    $bw.Write([byte]$dim)
    $bw.Write([byte]$dim)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$data.Length)
    $bw.Write([uint32]$offset)
    $offset += $data.Length
}
foreach ($img in $images) { $bw.Write($img[1]) }
$bw.Flush()
$fs.Dispose()
Write-Host "wrote $out"
