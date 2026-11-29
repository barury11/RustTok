param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'controls-smoke.ps1') -Executable $Executable -Output $Output -Mode Thread
