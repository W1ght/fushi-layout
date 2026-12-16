# 从仓库根目录构建独立的 Windows 桌面开发预览。只使用新建的输出目录。
[CmdletBinding()]
param([string] $Flutter = 'flutter', [switch] $Offline)
$pubArgs = if ($Offline) { @('pub','get','--offline') } else { @('pub','get') }
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$example = Join-Path $PSScriptRoot 'example'
$project = Join-Path $root ('target/fl-preview-' + [Guid]::NewGuid().ToString('N'))
function Assert-PreviewStep([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "$Step 失败（退出码 $LASTEXITCODE）" }
}
Push-Location $root
try {
    node conformance/fonts/fetch_fonts.mjs
    Assert-PreviewStep '准备锁定字体'
    cargo build --locked --release -p fl_host --example fl_view_host
    Assert-PreviewStep '构建宿主'
    & $Flutter create --platforms=windows --no-pub --project-name fl_view_example $project
    Assert-PreviewStep '生成 Windows 工程'
    Get-ChildItem (Join-Path $example 'lib') -File | Copy-Item -Destination "$project/lib"
    Copy-Item -LiteralPath "$example/assets" -Destination "$project/assets" -Recurse
    $yaml = [IO.File]::ReadAllText("$example/pubspec.yaml").Replace('path: ..', 'path: ../../bindings/flutter')
    [IO.File]::WriteAllText("$project/pubspec.yaml", $yaml, [Text.UTF8Encoding]::new($false))
    Push-Location $project
    try {
        & $Flutter @pubArgs
        Assert-PreviewStep '准备 Flutter 依赖'
        & $Flutter build windows --release --no-pub
        Assert-PreviewStep '构建预览窗口'
    } finally { Pop-Location }
    $pack = Join-Path $project 'build/windows/x64/runner/Release'
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    Copy-Item -LiteralPath "$target/release/examples/fl_view_host.exe", 'LICENSE', 'THIRD_PARTY_NOTICES' -Destination $pack
    New-Item -ItemType Directory -Path "$pack/fonts/files" -Force | Out-Null
    Copy-Item -LiteralPath 'conformance/fonts/fonts.css' -Destination "$pack/fonts"
    Copy-Item -LiteralPath 'conformance/corpus/dict/mdx/styled-entry.html' -Destination $pack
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
    $priorExe = $env:FL_TEST_EXE
    $priorFonts = $env:FL_TEST_FONTS
    Push-Location $example
    try {
        $env:FL_TEST_EXE = "$pack/fl_view_host.exe"
        $env:FL_TEST_FONTS = "$pack/fonts"
        & $Flutter @pubArgs
        Assert-PreviewStep '准备联调测试'
        & $Flutter test --no-pub tool/live_session_test.dart tool/live_widget_test.dart tool/scroll_pixels_test.dart
        Assert-PreviewStep '随包进程与界面联调'
    } finally {
        $env:FL_TEST_EXE = $priorExe
        $env:FL_TEST_FONTS = $priorFonts
        Pop-Location
    }
    $zip = Join-Path $project 'fl-view-live-windows-x64.zip'
    Compress-Archive -Path "$pack/*" -DestinationPath $zip
    Get-FileHash -LiteralPath $zip
} finally { Pop-Location }
