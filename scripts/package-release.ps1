<#
.SYNOPSIS
    로컬에서 릴리스 산출물을 만듭니다.

.DESCRIPTION
    cargo test와 cargo build --release를 실행한 뒤, 릴리스 워크플로우
    (.github/workflows/release.yml)와 같은 이름의 파일을 dist\ 폴더에 만듭니다.
    - dist\ComportMonitorWidget.exe
    - dist\SHA256SUMS.txt  (<소문자 SHA-256>  ComportMonitorWidget.exe)

.PARAMETER SkipTests
    cargo test 단계를 건너뜁니다.

.PARAMETER SkipBuild
    cargo build --release 단계를 건너뜁니다. (이미 빌드된 exe를 패키징할 때 사용)
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$exeName = 'ComportMonitorWidget.exe'
$builtExe = Join-Path (Join-Path $repoRoot 'target\release') $exeName
$distDir = Join-Path $repoRoot 'dist'
$distExe = Join-Path $distDir $exeName
$sumsPath = Join-Path $distDir 'SHA256SUMS.txt'

Push-Location -LiteralPath $repoRoot
try {
    if (-not $SkipTests) {
        Write-Host '==> cargo test --locked'
        & cargo test --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo test 실패 (exit code $LASTEXITCODE)" }
    } else {
        Write-Host '==> cargo test 건너뜀 (-SkipTests)'
    }

    if (-not $SkipBuild) {
        Write-Host '==> cargo build --release --locked'
        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release 실패 (exit code $LASTEXITCODE)" }
    } else {
        Write-Host '==> cargo build --release 건너뜀 (-SkipBuild)'
    }

    if (-not (Test-Path -LiteralPath $builtExe -PathType Leaf)) {
        throw "빌드 결과를 찾을 수 없습니다: $builtExe"
    }

    New-Item -ItemType Directory -Path $distDir -Force | Out-Null
    Copy-Item -LiteralPath $builtExe -Destination $distExe -Force

    $file = Get-Item -LiteralPath $distExe
    if ($file.Length -le 0) { throw "실행 파일이 비어 있습니다: $distExe" }

    $cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
    $versionMatch = [regex]::Match($cargoToml, '(?ms)^\s*\[package\]\s*$.*?^\s*version\s*=\s*"([^"]+)"')
    if (-not $versionMatch.Success) { throw 'Cargo.toml에서 [package] version을 읽을 수 없습니다.' }
    $parts = $versionMatch.Groups[1].Value.Split('.')
    if ($parts.Count -ne 3) { throw "Cargo.toml version은 X.Y.Z 형식이어야 합니다: $($versionMatch.Groups[1].Value)" }
    if ($file.VersionInfo.FileMajorPart -ne [int]$parts[0] -or
        $file.VersionInfo.FileMinorPart -ne [int]$parts[1] -or
        $file.VersionInfo.FileBuildPart -ne [int]$parts[2]) {
        throw "PE 버전($($file.VersionInfo.FileVersion))이 Cargo.toml 버전($($versionMatch.Groups[1].Value))과 일치하지 않습니다."
    }

    $hash = (Get-FileHash -LiteralPath $distExe -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText($sumsPath, "$hash  $exeName`n", [System.Text.Encoding]::ASCII)

    Write-Host ''
    Write-Host '릴리스 산출물 준비 완료'
    Write-Host ("  파일:    {0}" -f $distExe)
    Write-Host ("  크기:    {0:N0} bytes" -f $file.Length)
    Write-Host ("  버전:    {0}" -f $file.VersionInfo.FileVersion)
    Write-Host ("  SHA-256: {0}" -f $hash)
    Write-Host ("  체크섬:  {0}" -f $sumsPath)
} finally {
    Pop-Location
}
