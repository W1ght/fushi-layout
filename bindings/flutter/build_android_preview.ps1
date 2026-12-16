# Windows 上构建 Android 64 位双架构调试预览，专用于阅读器联调。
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
    foreach ($arch in 'x86_64', 'aarch64') {
        $target = "$arch-linux-android"
        $suffix = "${arch}_linux_android"
        $variables = @{
            "CC_$suffix" = "$bin/${target}26-clang.cmd"
            "CXX_$suffix" = "$bin/${target}26-clang++.cmd"
            "AR_$suffix" = "$bin/llvm-ar.exe"
            "CARGO_TARGET_$($suffix.ToUpperInvariant())_LINKER" = "$bin/${target}26-clang.cmd"
        }
        foreach ($name in $variables.Keys) {
            $previous[$name] = [Environment]::GetEnvironmentVariable($name)
            [Environment]::SetEnvironmentVariable($name, $variables[$name])
        }
        cargo build --locked --release -p fl_host --example fl_view_host --target $target --target-dir "$root/target" -j 2
        Assert-AndroidPreviewStep "构建 $target 宿主"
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
            & .\gradlew.bat :app:assembleDebug --offline --no-daemon --max-workers=2 '-Ptarget-platform=android-arm64,android-x64'
        } else {
            & .\gradlew.bat :app:assembleDebug --no-daemon --max-workers=2 '-Ptarget-platform=android-arm64,android-x64'
        }
        Assert-AndroidPreviewStep '构建阅读器 APK'
    } finally { Pop-Location }
    $apk = Join-Path $project 'build/app/outputs/flutter-apk/app-debug.apk'
    Get-FileHash -LiteralPath $apk
    Write-Output $apk
} finally {
    foreach ($name in $previous.Keys) { [Environment]::SetEnvironmentVariable($name, $previous[$name]) }
    Pop-Location
}
