# Build the Rust MCP server and copy the native binary into
# plugins/zcode-session-context/bin/<platform>-<arch>/.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

Push-Location $root
try {
    & cargo build --release -p zcode-session-context
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo build failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }
} catch {
    Write-Error "Failed to run cargo: $($_.Exception.Message)"
    exit 1
} finally {
    Pop-Location
}

$isMac = $false
if (Test-Path variable:IsMacOS) { $isMac = $IsMacOS }
$platform = if ($env:OS -eq "Windows_NT") { "win32" } elseif ($isMac) { "darwin" } else { "linux" }

if ($platform -eq "win32") {
    $rawArch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
} else {
    $rawArch = (& uname -m)
}
$normalizedArch = $rawArch.Trim().ToLowerInvariant()
if ($normalizedArch -in @("amd64", "x86_64")) {
    $arch = "x64"
} elseif ($normalizedArch -in @("arm64", "aarch64")) {
    $arch = "arm64"
} elseif ($normalizedArch -match '^(x86|i[3-6]86)$') {
    $arch = "ia32"
} else {
    $arch = $normalizedArch
}

$exeName = if ($platform -eq "win32") { "zcode-session-context.exe" } else { "zcode-session-context" }
$source = Join-Path (Join-Path (Join-Path $root "target") "release") $exeName
if (-not (Test-Path -LiteralPath $source)) {
    Write-Error "Build artifact not found: $source"
    exit 1
}

$destDir = Join-Path (Join-Path (Join-Path (Join-Path $root "plugins") "zcode-session-context") "bin") "$platform-$arch"
New-Item -ItemType Directory -Force -Path $destDir | Out-Null
$dest = Join-Path $destDir $exeName
Copy-Item -LiteralPath $source -Destination $dest -Force

$sizeMb = [Math]::Round((Get-Item -LiteralPath $dest).Length / 1MB, 2)
Write-Host "Copied $dest ($sizeMb MB)"
if ("$platform-$arch" -ne "win32-x64") {
    Write-Host "Note: .mcp.json is currently configured for win32-x64; update the command path for other platforms."
}
