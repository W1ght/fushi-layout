# 从仓库根目录运行。桌面和 Android 预览共用字体清单与许可校验。
param([Parameter(Mandatory)][string] $pack)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Path "$pack/fonts/files" -Force | Out-Null
Copy-Item -LiteralPath 'conformance/fonts/fonts.css' -Destination "$pack/fonts"
$manifest = Get-Content conformance/fonts/fonts.json -Raw -Encoding utf8 | ConvertFrom-Json
$required = @('NotoSansJP.ttf', 'NotoSansSC.ttf', 'NotoSerif.ttf', 'NotoSansHebrew.ttf')
# 与 fonts.json 同一 google/fonts 提交的 OFL 原文件。相同许可共用摘要缓存。
$licenseHashes = @{
    'ofl/notosansjp/OFL.txt' = '1c05c68c34f9708415aada51f17e1b0092d2cea709bf4a94cd38114f9e73d7d9'
    'ofl/notosanssc/OFL.txt' = '1c05c68c34f9708415aada51f17e1b0092d2cea709bf4a94cd38114f9e73d7d9'
    'ofl/notoserif/OFL.txt' = 'cee9892f9f0cc8fe882c9e9537ee6a89621d86ee7ceaf70b02e2b2b1c25c061a'
    'ofl/notosanshebrew/OFL.txt' = '9b9fe028b5ba74d231659a1bbaf0ed09b11e759d1ca6a070999e16d151616b47'
}
foreach ($name in $required) {
    $record = @($manifest.files | Where-Object { $_.file -eq $name })
    $file = "conformance/fonts/files/$name"
    if ($record.Count -ne 1 -or (Get-FileHash $file).Hash -ne $record[0].sha256) { throw "字体校验失败 $name" }
    Copy-Item -LiteralPath $file -Destination "$pack/fonts/files"
    $relative = $record[0].path -replace '/[^/]+$', '/OFL.txt'
    $url = $manifest.source + $relative
    $digest = $licenseHashes[$relative]
    if (!$digest) { throw "未锁定字体许可 $name" }
    if ($url -notmatch '^https://raw\.githubusercontent\.com/google/fonts/[a-f0-9]{40}/ofl/[a-z]+/OFL\.txt$') { throw '字体许可来源无效' }
    $cached = "conformance/fonts/files/$digest.OFL.txt"
    $license = "$pack/$name.OFL.txt"
    $reuse = (Test-Path -LiteralPath $cached -PathType Leaf) -and (Get-FileHash -LiteralPath $cached).Hash -eq $digest
    if ($reuse) {
        Copy-Item -LiteralPath $cached -Destination $license
    } else {
        Invoke-WebRequest -Uri $url -OutFile $license -TimeoutSec 60
    }
    if ((Get-FileHash -LiteralPath $license).Hash -ne $digest -or
        !(Select-String -LiteralPath $license -Pattern 'SIL OPEN FONT LICENSE' -Quiet)) { throw "字体许可校验失败 $name" }
    if (!$reuse) { Copy-Item -LiteralPath $license -Destination $cached -Force }
}
