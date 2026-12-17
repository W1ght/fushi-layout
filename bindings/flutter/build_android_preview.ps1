# Windows 上构建 Android 三架构调试预览，专用于阅读器联调。
[CmdletBinding()]
param(
    [string] $Flutter = 'flutter',
    [string] $Ndk = "$env:ANDROID_HOME/ndk/28.2.13676358",
    [switch] $Offline
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$project = Join-Path $root ('target/fl-android-' + [Guid]::NewGuid().ToString('N'))
$bin = (Resolve-Path "$Ndk/toolchains/llvm/prebuilt/windows-x86_64/bin").Path
function Assert-AndroidPreviewStep([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "$Step 失败（退出码 $LASTEXITCODE）" }
}
$previous = @{}
Push-Location $root
try {
    $abis = Get-Content -LiteralPath "$PSScriptRoot/android_preview/abis.json" -Raw -Encoding utf8 | ConvertFrom-Json
    $platforms = ($abis | Where-Object { $_.flutter } | ForEach-Object { $_.flutter }) -join ','
    foreach ($abi in $abis) {
        $target = $abi.rust
        $prefix = $abi.clang
        $suffix = $target.Replace('-', '_')
        $variables = @{
            "CC_$suffix" = "$bin/${prefix}26-clang.cmd"
            "CXX_$suffix" = "$bin/${prefix}26-clang++.cmd"
            "AR_$suffix" = "$bin/llvm-ar.exe"
            "CARGO_TARGET_$($suffix.ToUpperInvariant())_LINKER" = "$bin/${prefix}26-clang.cmd"
        }
        foreach ($name in $variables.Keys) {
            $previous[$name] = [Environment]::GetEnvironmentVariable($name)
            [Environment]::SetEnvironmentVariable($name, $variables[$name])
        }
        cargo build --locked --release -p fl_host --example fl_view_host --target $target --target-dir "$root/target" -j 2
        Assert-AndroidPreviewStep "构建 $target 宿主"
        node crates/fl_engine/scripts/check_imports.mjs "$root/target/$target/release/examples/fl_view_host"
        Assert-AndroidPreviewStep "检查 $target 宿主导入"
    }
    node conformance/fonts/fetch_fonts.mjs
    Assert-AndroidPreviewStep '准备锁定字体'
    & $Flutter create --no-pub --platforms android --org dev.fushilayout --project-name fl_view_example $project
    Assert-AndroidPreviewStep '创建 Android 工程'
    python bindings/flutter/android_preview/prepare.py $project
    Assert-AndroidPreviewStep '装配 Android 资源'
    & "$PSScriptRoot/copy_preview_fonts.ps1" -pack $project
    Push-Location $project
    try {
        if ($Offline) { & $Flutter pub get --offline } else { & $Flutter pub get }
        Assert-AndroidPreviewStep '准备 Flutter 依赖'
        Set-Location android
        if ($Offline) {
            & .\gradlew.bat :app:assembleDebug --offline --no-daemon --max-workers=2 "-Ptarget-platform=$platforms"
        } else {
            & .\gradlew.bat :app:assembleDebug --no-daemon --max-workers=2 "-Ptarget-platform=$platforms"
        }
        Assert-AndroidPreviewStep '构建阅读器 APK'
    } finally { Pop-Location }
    $apk = Join-Path $project 'build/app/outputs/flutter-apk/app-debug.apk'
    python bindings/flutter/android_preview/verify.py --apk $apk --out "$project/size-report.json"
    Assert-AndroidPreviewStep '校验宿主、Flutter 架构和 APK 体积'
    Get-FileHash -LiteralPath $apk
    Write-Output $apk
} finally {
    foreach ($name in $previous.Keys) { [Environment]::SetEnvironmentVariable($name, $previous[$name]) }
    Pop-Location
}
