[CmdletBinding()]
param(
    [string]$ConfigPath
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $ConfigPath) {
    $ConfigPath = Join-Path $repoRoot ".relay-deploy.env"
}

if (-not (Test-Path -LiteralPath $ConfigPath)) {
    throw "Config file not found: $ConfigPath. Copy .relay-deploy.env.example to .relay-deploy.env and fill in REMOTE_HOST and DEBIAN_VM_HOST."
}

# Parse KEY=VALUE config file
$config = @{}
foreach ($rawLine in Get-Content -LiteralPath $ConfigPath) {
    $line = $rawLine.Trim()
    if (-not $line -or $line.StartsWith("#")) {
        continue
    }
    $eqIndex = $line.IndexOf("=")
    if ($eqIndex -lt 1) {
        continue
    }
    $key = $line.Substring(0, $eqIndex).Trim()
    $val = $line.Substring($eqIndex + 1).Trim()
    if (($val.StartsWith('"') -and $val.EndsWith('"')) -or ($val.StartsWith("'") -and $val.EndsWith("'"))) {
        $val = $val.Substring(1, $val.Length - 2)
    }
    $config[$key] = $val
}

$remoteHost = $config["REMOTE_HOST"]
$vmName = $config["DEBIAN_VM_NAME"]
$vmHost = $config["DEBIAN_VM_HOST"]
$vmPort = $config["DEBIAN_VM_PORT"]
$vmKey = $config["DEBIAN_VM_KEY"]
$vmBuildDir = if ($config["DEBIAN_VM_BUILD_DIR"]) { $config["DEBIAN_VM_BUILD_DIR"] } else { "~/duplex-build" }
$remoteDest = if ($config["REMOTE_DEST"]) { $config["REMOTE_DEST"] } else { "~/" }

if (-not $remoteHost) {
    throw "REMOTE_HOST is not set in $ConfigPath."
}
if (-not $vmHost) {
    throw "DEBIAN_VM_HOST is not set in $ConfigPath."
}

$sshArgs = @("-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-o", "LogLevel=ERROR")
$scpArgs = @("-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-o", "LogLevel=ERROR")
# Options for the production host only (the VM port/key above must not leak into it).
$remoteArgs = @("-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-o", "LogLevel=ERROR")
if ($vmPort) {
    $sshArgs += @("-p", $vmPort)
    $scpArgs += @("-P", $vmPort)
}
if ($vmKey) {
    if (-not (Test-Path -LiteralPath $vmKey)) {
        throw "DEBIAN_VM_KEY not found: $vmKey"
    }
    $sshArgs += @("-i", $vmKey)
    $scpArgs += @("-i", $vmKey)
}

# Start VirtualBox VM headlessly if configured and not already running
$vboxManage = $null
$startedVm = $false
if ($vmName) {
    $vboxCmd = Get-Command VBoxManage -ErrorAction SilentlyContinue
    if ($vboxCmd) {
        $vboxManage = $vboxCmd.Source
    } elseif (Test-Path "C:\Program Files\Oracle\VirtualBox\VBoxManage.exe") {
        $vboxManage = "C:\Program Files\Oracle\VirtualBox\VBoxManage.exe"
    }

    if ($vboxManage) {
        $vmStateLine = (& $vboxManage showvminfo $vmName --machinereadable | Select-String '^VMState=' | Select-Object -First 1).Line
        if ($vmStateLine -notmatch '"running"') {
            Write-Host "Starting VirtualBox VM '$vmName' (headless)..."
            & $vboxManage startvm $vmName --type headless
            if ($LASTEXITCODE -ne 0) {
                throw "Failed to start VirtualBox VM '$vmName'"
            }
            $startedVm = $true

            Write-Host "Waiting for SSH on $vmHost..."
            $ready = $false
            for ($i = 0; $i -lt 60; $i++) {
                & ssh @sshArgs -o ConnectTimeout=2 -o BatchMode=yes $vmHost "true" 2>$null
                if ($LASTEXITCODE -eq 0) {
                    $ready = $true
                    break
                }
                Start-Sleep -Seconds 2
            }
            if (-not $ready) {
                throw "Timed out waiting for SSH on $vmHost"
            }
        }
    }
}

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("duplex-relay-deploy-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tempDir -Force | Out-Null

$archiveLocal = Join-Path $tempDir "duplex-src.tar.gz"
$binaryLocal = Join-Path $tempDir "duplex-relay"

try {
    Write-Host "[1/4] Packaging workspace..."
    Push-Location $repoRoot
    try {
        & tar --exclude="target" --exclude=".git" --exclude=".relay-deploy.env" -czf $archiveLocal .
        if ($LASTEXITCODE -ne 0) {
            throw "tar failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }

    Write-Host "[2/4] Syncing source to Debian VM ($vmHost)..."
    & ssh @sshArgs $vmHost "mkdir -p $vmBuildDir"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to create build directory on $vmHost"
    }

    & scp @scpArgs $archiveLocal "${vmHost}:${vmBuildDir}/duplex-src.tar.gz"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to copy source archive to $vmHost"
    }

    Write-Host "[3/4] Building duplex-relay inside Debian VM ($vmHost)..."
    $buildCmd = @"
set -e
if [ -f "`$HOME/.cargo/env" ]; then
    . "`$HOME/.cargo/env"
fi
cd $vmBuildDir
tar -xzf duplex-src.tar.gz
rm -f duplex-src.tar.gz
cargo build --release -p duplex-relay
"@
    # Normalize to LF for remote bash/sh
    $buildCmdLf = $buildCmd -replace "`r`n", "`n"
    & ssh @sshArgs $vmHost $buildCmdLf
    if ($LASTEXITCODE -ne 0) {
        throw "Remote cargo build failed with exit code $LASTEXITCODE"
    }

    Write-Host "[4/4] Fetching binary and uploading to $remoteHost ($remoteDest)..."
    & scp @scpArgs "${vmHost}:${vmBuildDir}/target/release/duplex-relay" $binaryLocal
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download built binary from $vmHost"
    }

    & scp @remoteArgs $binaryLocal "${remoteHost}:${remoteDest}"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to upload binary to $remoteHost"
    }

    # Routing the binary through the Windows temp dir drops the execute bit
    # (it lands as 664), which makes systemd fail with 203/EXEC. Restore it.
    $remoteFile = if ($remoteDest.EndsWith("/")) { "${remoteDest}duplex-relay" } else { $remoteDest }
    & ssh @remoteArgs $remoteHost "chmod 0755 -- $remoteFile"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to make binary executable on $remoteHost (chmod 0755 $remoteFile)"
    }

    Write-Host "Done! duplex-relay deployed to ${remoteHost}:${remoteDest}"
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($vmName -and $vboxManage) {
        $vmStateLine = (& $vboxManage showvminfo $vmName --machinereadable | Select-String '^VMState=' | Select-Object -First 1).Line
        if ($vmStateLine -match '"running"') {
            Write-Host "Powering off VirtualBox VM '$vmName'..."
            & $vboxManage controlvm $vmName acpipowerbutton | Out-Null
        }
    }
}
