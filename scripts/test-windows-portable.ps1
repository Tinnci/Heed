# Package integrity tests with synthetic PE headers; no executable is launched.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'windows-portable.psm1') -Force
Add-Type -AssemblyName System.IO.Compression.FileSystem
function Assert-Heed([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
function Write-FakePE([string]$Path, [uint16]$Machine, [byte]$Marker) {
    $Bytes = New-Object byte[] 128
    $Bytes[0] = 0x4d; $Bytes[1] = 0x5a; $Bytes[0x3c] = 64
    $Bytes[64] = 0x50; $Bytes[65] = 0x45
    [BitConverter]::GetBytes($Machine).CopyTo($Bytes, 68)
    $Bytes[100] = $Marker
    [IO.File]::WriteAllBytes($Path, $Bytes)
}
$Scratch = Join-Path ([IO.Path]::GetTempPath()) ('heed portable ' + [guid]::NewGuid().ToString('N'))
$Passed = 0
try {
    [IO.Directory]::CreateDirectory($Scratch) | Out-Null
    $Desktop = Join-Path $Scratch 'desktop.exe'
    $Core = Join-Path $Scratch 'core-target.exe'
    $Readme = Join-Path $Scratch 'readme.txt'
    $Zip = Join-Path $Scratch 'Heed.zip'
    Write-FakePE $Desktop 0x8664 1
    Write-FakePE $Core 0x8664 2
    [IO.File]::WriteAllText($Readme, 'test instructions')
    $Report = New-HeedPortableArchive -Desktop $Desktop -Core $Core -Readme $Readme -Destination $Zip -Version '0.1.0'
    $Original = [IO.File]::ReadAllBytes($Zip)
    $Extracted = Join-Path $Scratch 'extracted'
    [IO.Compression.ZipFile]::ExtractToDirectory($Zip, $Extracted)
    Assert-Heed (((Get-ChildItem $Extracted -File).Name | Sort-Object) -join ',' -eq 'heed-core.exe,heed-desktop.exe,portable-manifest.json,README.txt') 'wrong archive layout'
    $Manifest = Get-Content (Join-Path $Extracted 'portable-manifest.json') -Raw | ConvertFrom-Json
    Assert-Heed ($Manifest.target -eq 'x86_64-pc-windows-msvc' -and $Manifest.version -eq '0.1.0') 'wrong manifest identity'
    foreach ($Name in @('heed-core.exe','heed-desktop.exe','README.txt')) {
        $Hasher = [Security.Cryptography.SHA256]::Create()
        try { $Hash = [BitConverter]::ToString($Hasher.ComputeHash([IO.File]::ReadAllBytes((Join-Path $Extracted $Name)))).Replace('-', '').ToLowerInvariant() }
        finally { $Hasher.Dispose() }
        Assert-Heed ($Hash -eq $Manifest.files.$Name) 'archive hash mismatch'
    }
    Assert-Heed ($Manifest.files.'heed-core.exe' -ne $Manifest.files.'heed-desktop.exe') 'payloads mixed up'
    $Passed++
    foreach ($Case in @('overwrite','missing','same-file','wrong-machine','invalid-header','truncated')) {
        $PackageParams = @{ Desktop = $Desktop; Core = $Core; Readme = $Readme; Destination = (Join-Path $Scratch "$Case.zip"); Version = '0.1.0' }
        Write-FakePE $Core 0x8664 2
        switch ($Case) {
            'overwrite' { $PackageParams.Destination = $Zip }
            'missing' { $PackageParams.Core = Join-Path $Scratch 'absent.exe' }
            'same-file' { $PackageParams.Core = $Desktop }
            'wrong-machine' { Write-FakePE $Core 0xaa64 2 }
            'invalid-header' { [IO.File]::WriteAllText($Core, ('x' * 128)) }
            'truncated' { [IO.File]::WriteAllBytes($Core, [byte[]]@(0x4d, 0x5a)) }
        }
        $Rejected = $false
        try { New-HeedPortableArchive @PackageParams | Out-Null } catch { $Rejected = $true }
        Assert-Heed $Rejected "accepted $Case"
        if ($Case -eq 'overwrite') {
            Assert-Heed ([Convert]::ToBase64String([IO.File]::ReadAllBytes($Zip)) -eq [Convert]::ToBase64String($Original)) 'overwrote archive'
        } else { Assert-Heed (-not (Test-Path -LiteralPath $PackageParams.Destination)) 'published invalid archive' }
        Assert-Heed (@(Get-ChildItem $Scratch -Filter '.heed-portable-*' -Force).Count -eq 0) 'scratch leaked'
        $Passed++
    }
} finally { if (Test-Path -LiteralPath $Scratch) { Remove-Item -LiteralPath $Scratch -Recurse -Force } }
[pscustomobject]@{ passed = $Passed; failed = 0; synthetic_pe_only = $true; scratch_removed = -not (Test-Path $Scratch) } | ConvertTo-Json
