[CmdletBinding()]
param(
    [string]$Version,
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutDir = "dist",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot
try {
    if (-not $Version) {
        $match = Select-String -Path (Join-Path $repoRoot "Cargo.toml") -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
        if (-not $match) {
            throw "Could not determine workspace version from Cargo.toml"
        }
        $Version = $match.Matches[0].Groups[1].Value
    }

    if (-not $SkipBuild) {
        Write-Host "Building Duplex and duplex-relay (release)..."
        & cargo build --release -p duplex-app -p duplex-relay
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    $targetDir = Join-Path $repoRoot "target\release"
    $appBin = Join-Path $targetDir "Duplex.exe"
    $relayBin = Join-Path $targetDir "duplex-relay.exe"
    $license = Join-Path $repoRoot "LICENSE"

    if (-not (Test-Path -LiteralPath $appBin)) { throw "Missing binary: $appBin" }
    if (-not (Test-Path -LiteralPath $relayBin)) { throw "Missing binary: $relayBin" }

    $outPath = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $repoRoot $OutDir }
    New-Item -ItemType Directory -Path $outPath -Force | Out-Null

    $appZip = Join-Path $outPath "Duplex-$Version-$Target.zip"
    $relayZip = Join-Path $outPath "duplex-relay-$Version-$Target.zip"

    $stage = Join-Path ([System.IO.Path]::GetTempPath()) ("duplex-pkg-" + [System.Guid]::NewGuid().ToString("N"))
    try {
        $appStage = Join-Path $stage "Duplex-$Version-$Target"
        $relayStage = Join-Path $stage "duplex-relay-$Version-$Target"
        New-Item -ItemType Directory -Path $appStage, $relayStage -Force | Out-Null

        Copy-Item -LiteralPath $appBin -Destination (Join-Path $appStage "Duplex.exe")
        Copy-Item -LiteralPath $license -Destination (Join-Path $appStage "LICENSE")

        Copy-Item -LiteralPath $relayBin -Destination (Join-Path $relayStage "duplex-relay.exe")
        Copy-Item -LiteralPath $license -Destination (Join-Path $relayStage "LICENSE")

        if (Test-Path -LiteralPath $appZip) { Remove-Item -LiteralPath $appZip -Force }
        if (Test-Path -LiteralPath $relayZip) { Remove-Item -LiteralPath $relayZip -Force }

        Compress-Archive -Path "$appStage\*" -DestinationPath $appZip -CompressionLevel Optimal
        Compress-Archive -Path "$relayStage\*" -DestinationPath $relayZip -CompressionLevel Optimal
    } finally {
        if (Test-Path -LiteralPath $stage) {
            Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Host "Packaged:"
    Write-Host "  $appZip"
    Write-Host "  $relayZip"
} finally {
    Pop-Location
}
