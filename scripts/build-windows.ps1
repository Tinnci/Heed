# Build needs a Windows checkout, Rust MSVC, C++ Build Tools and Node.
# A working WebView2 runtime is required for GUI acceptance, not compilation.
param([ValidateSet('nsis', 'msi', 'portable')][string]$Bundle = 'nsis')
$ErrorActionPreference = 'Stop'
$HeedRoot = Split-Path $PSScriptRoot -Parent
Import-Module (Join-Path $PSScriptRoot 'windows-signing.psm1') -Force
$HeedSigning = Get-HeedSigningConfiguration
$HeedSigningConfig = $null
if (-not $HeedSigning.Enabled) { Write-Warning 'No Heed signing certificate configured; artifacts will be unsigned.' }
function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
Push-Location $HeedRoot
try {
    $HeedTarget = (& rustc --print host-tuple).Trim()
    if ($LASTEXITCODE -ne 0 -or $HeedTarget -notlike '*-windows-msvc') {
        throw 'A native Windows MSVC Rust toolchain is required.'
    }
    if ($Bundle -eq 'portable' -and $HeedTarget -ne 'x86_64-pc-windows-msvc') {
        throw 'The portable archive currently supports Windows x64 only.'
    }
    Invoke-Checked cargo @('build', '--locked', '-p', 'heed-core', '--release', '--target', $HeedTarget)
    New-Item -ItemType Directory -Force 'desktop/src-tauri/binaries' | Out-Null
    Copy-Item "target/$HeedTarget/release/heed-core.exe" "desktop/src-tauri/binaries/heed-core-$HeedTarget.exe" -Force
    Invoke-Checked cargo @('test', '--locked', '--workspace')
    Invoke-Checked npm.cmd @('--prefix', 'desktop', 'ci')
    Invoke-Checked npm.cmd @('--prefix', 'desktop', 'test')
    if ($Bundle -eq 'portable') {
        & (Join-Path $PSScriptRoot 'test-windows-portable.ps1')
        Invoke-Checked npm.cmd @('--prefix', 'desktop', 'run', 'tauri', '--', 'build', '--no-bundle', '--', '--locked')
        if ($HeedSigning.Enabled) {
            Invoke-HeedSignature -FilePath (Join-Path $HeedRoot 'target/release/heed-desktop.exe') -Configuration $HeedSigning
            Invoke-HeedSignature -FilePath (Join-Path $HeedRoot "desktop/src-tauri/binaries/heed-core-$HeedTarget.exe") -Configuration $HeedSigning
        }
        Import-Module (Join-Path $PSScriptRoot 'windows-portable.psm1') -Force
        $HeedVersion = (Get-Content 'desktop/src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
        New-HeedPortableArchive -Desktop (Join-Path $HeedRoot 'target/release/heed-desktop.exe') `
            -Core (Join-Path $HeedRoot "desktop/src-tauri/binaries/heed-core-$HeedTarget.exe") `
            -Readme (Join-Path $HeedRoot 'docs/WINDOWS_PORTABLE_README.txt') -Version $HeedVersion `
            -Destination (Join-Path $HeedRoot "target/release/bundle/portable/Heed_$($HeedVersion)_x64-portable.zip") | ConvertTo-Json -Depth 5
    } else {
        $HeedBuildArguments = @('--prefix', 'desktop', 'run', 'tauri', '--', 'build', '--bundles', $Bundle)
        if ($HeedSigning.Enabled) {
            # The sidecar has no Tauri bundle marker; sign the staged input before copying.
            Invoke-HeedSignature -FilePath (Join-Path $HeedRoot "desktop/src-tauri/binaries/heed-core-$HeedTarget.exe") -Configuration $HeedSigning
            $HeedSigningConfig = Join-Path $HeedRoot ('target/heed-signing-' + [guid]::NewGuid().ToString('N') + '.json')
            $HeedHook = @{ bundle = @{ windows = @{ signCommand = @{
                cmd = (Join-Path $PSHOME 'powershell.exe');
                args = @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',
                         (Join-Path $PSScriptRoot 'sign-windows-artifact.ps1'),'%1')
            } } } }
            [IO.File]::WriteAllText($HeedSigningConfig, ($HeedHook | ConvertTo-Json -Depth 6), [Text.UTF8Encoding]::new($false))
            $HeedBuildArguments += @('--config',$HeedSigningConfig)
        }
        Invoke-Checked npm.cmd ($HeedBuildArguments + @('--','--locked'))
        if ($HeedSigning.Enabled) {
            foreach ($HeedInstaller in Get-ChildItem "target/release/bundle/$Bundle" -File -Recurse | Where-Object { $_.Extension -in @('.exe','.msi') }) {
                Test-HeedSignature -FilePath $HeedInstaller.FullName -Configuration $HeedSigning
            }
        }
    }
    $HeedHashes = foreach ($Artifact in Get-ChildItem "target/release/bundle/$Bundle" -File -Recurse) {
        $Stream = [System.IO.File]::OpenRead($Artifact.FullName)
        $Hasher = [System.Security.Cryptography.SHA256]::Create()
        try {
            $Digest = [System.BitConverter]::ToString($Hasher.ComputeHash($Stream)).Replace('-', '').ToLowerInvariant()
            "$Digest  $($Artifact.FullName)"
        } finally {
            $Stream.Dispose()
            $Hasher.Dispose()
        }
    }
    $HeedHashes
    [System.IO.File]::WriteAllLines((Join-Path $HeedRoot 'target/release/windows-SHA256SUMS.txt'), [string[]]$HeedHashes)
} finally {
    if ($HeedSigningConfig -and (Test-Path -LiteralPath $HeedSigningConfig)) { Remove-Item -LiteralPath $HeedSigningConfig -Force }
    Pop-Location
}
