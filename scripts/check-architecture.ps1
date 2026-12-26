[CmdletBinding()]
param(
    [switch]$Changed,
    [switch]$Staged
)

$ErrorActionPreference = 'Stop'
# Use the same file classification, line counter and reporting as the renderer.
$arguments = @((Join-Path $PSScriptRoot 'check-code-size.mjs'), '--rust')
if ($Changed) { $arguments += '--changed' }
if ($Staged) { $arguments += '--staged' }
& node @arguments
if ($LASTEXITCODE -ne 0) {
    throw "Rust architecture check failed (exit $LASTEXITCODE)."
}
Write-Host 'Architecture checks passed.'
