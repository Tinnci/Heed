param([Parameter(Mandatory)][string]$FilePath)
$ErrorActionPreference = 'Stop'
try {
    Import-Module (Join-Path $PSScriptRoot 'windows-signing.psm1') -Force
    $HeedSigning = Get-HeedSigningConfiguration
    Invoke-HeedSignature -FilePath $FilePath -Configuration $HeedSigning
} catch {
    # The Tauri hook only publishes fixed application errors, never native output.
    [Console]::Error.WriteLine('Heed signing or verification failed; artifact is not accepted.')
    exit 1
}
