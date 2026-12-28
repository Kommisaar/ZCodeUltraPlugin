# Package the plugin directory as the zip consumed by ZCode's URL zip source.
# The archive contains the single top-level directory zcode-session-context/.
[CmdletBinding()]
param(
    [string]$PluginDir,
    [string]$OutputDir,
    [string]$BinaryPath
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $PluginDir) { $PluginDir = Join-Path $repoRoot "plugins/zcode-session-context" }
if (-not $OutputDir) { $OutputDir = Join-Path $repoRoot "dist" }

$resolvedPluginDir = (Resolve-Path -LiteralPath $PluginDir -ErrorAction Stop).Path
$manifestPath = Join-Path $resolvedPluginDir ".zcode-plugin/plugin.json"
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Plugin manifest not found: $manifestPath"
}
if ($BinaryPath) {
    $resolvedBinary = (Resolve-Path -LiteralPath $BinaryPath -ErrorAction Stop).Path
} else {
    $resolvedBinary = $null
}

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$resolvedOutputDir = (Resolve-Path -LiteralPath $OutputDir).Path
$zipPath = Join-Path $resolvedOutputDir "zcode-session-context.zip"
$stageRoot = Join-Path $resolvedOutputDir "zcode-session-context-stage"
$stagePlugin = Join-Path $stageRoot "zcode-session-context"

if (Test-Path -LiteralPath $stageRoot) { Remove-Item -LiteralPath $stageRoot -Recurse -Force }
if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }

try {
    New-Item -ItemType Directory -Force -Path $stageRoot | Out-Null
    Copy-Item -LiteralPath $resolvedPluginDir -Destination $stagePlugin -Recurse -Force
    if ($resolvedBinary) {
        $destBinary = Join-Path $stagePlugin "bin/win32-x64/zcode-session-context.exe"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destBinary) | Out-Null
        Copy-Item -LiteralPath $resolvedBinary -Destination $destBinary -Force
    }
    Compress-Archive -LiteralPath $stagePlugin -DestinationPath $zipPath -CompressionLevel Optimal
} finally {
    if (Test-Path -LiteralPath $stageRoot) { Remove-Item -LiteralPath $stageRoot -Recurse -Force }
}

$hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$shaPath = "$zipPath.sha256"
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($shaPath, "$hash  zcode-session-context.zip`n", $utf8NoBom)
Write-Host "Created $zipPath"
Write-Host "SHA256 $hash"
