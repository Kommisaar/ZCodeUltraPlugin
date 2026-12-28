# Update the root marketplace.json zip source after a GitHub Release asset is published.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$Sha256,
    [string]$Repository = "Kommisaar/ZCodeUltraPlugins",
    [string]$ManifestPath
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $ManifestPath) { $ManifestPath = Join-Path $repoRoot "marketplace.json" }

$resolvedManifest = (Resolve-Path -LiteralPath $ManifestPath -ErrorAction Stop).Path
if ($Sha256 -notmatch '^[a-fA-F0-9]{64}$') {
    throw "Invalid SHA-256: $Sha256"
}

$manifest = Get-Content -Raw -LiteralPath $resolvedManifest | ConvertFrom-Json
$entries = @($manifest.plugins | Where-Object { $_.name -eq "zcode-session-context" })
if ($entries.Count -ne 1) {
    throw "Expected exactly one zcode-session-context entry in $resolvedManifest"
}
$entry = $entries[0]
if ($null -eq $entry.source -or $entry.source.source -ne "url" -or $entry.source.type -ne "zip") {
    throw "Root marketplace entry must use a URL zip source"
}

$entry.version = $Version
$entry.source.url = "https://github.com/$Repository/releases/download/$Tag/zcode-session-context.zip"
$entry.source.sha256 = $Sha256.ToLowerInvariant()

$json = ($manifest | ConvertTo-Json -Depth 10) -replace "`r`n", "`n"
if (-not $json.EndsWith("`n")) { $json += "`n" }
[System.IO.File]::WriteAllText($resolvedManifest, $json, [System.Text.UTF8Encoding]::new($false))
Write-Host "Updated $resolvedManifest for $Version ($Tag)"
