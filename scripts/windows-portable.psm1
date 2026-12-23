Set-StrictMode -Version Latest

function Get-HeedSha256 {
    param([string]$Path)
    $Stream = [IO.File]::OpenRead($Path)
    $Hasher = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($Hasher.ComputeHash($Stream)).Replace('-', '').ToLowerInvariant() }
    finally { $Stream.Dispose(); $Hasher.Dispose() }
}

function Assert-HeedX64Executable {
    param([string]$Path)
    $Reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($Reader.BaseStream.Length -lt 64 -or $Reader.ReadUInt16() -ne 0x5a4d) {
            throw 'Portable payload must be a Windows PE executable.'
        }
        $Reader.BaseStream.Position = 0x3c
        $Offset = $Reader.ReadUInt32()
        if ($Offset -lt 64 -or $Offset + 6 -gt $Reader.BaseStream.Length) { throw 'Invalid PE header offset.' }
        $Reader.BaseStream.Position = $Offset
        if ($Reader.ReadUInt32() -ne 0x00004550 -or $Reader.ReadUInt16() -ne 0x8664) {
            throw 'Portable v1 requires x64 Windows executables.'
        }
    } finally { $Reader.Dispose() }
}

function New-HeedPortableArchive {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Desktop,
        [Parameter(Mandatory)][string]$Core,
        [Parameter(Mandatory)][string]$Readme,
        [Parameter(Mandatory)][string]$Destination,
        [Parameter(Mandatory)][ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?$')][string]$Version
    )
    $Desktop = (Resolve-Path -LiteralPath $Desktop -ErrorAction Stop).Path
    $Core = (Resolve-Path -LiteralPath $Core -ErrorAction Stop).Path
    $Readme = (Resolve-Path -LiteralPath $Readme -ErrorAction Stop).Path
    $Destination = [IO.Path]::GetFullPath($Destination)
    if (Test-Path -LiteralPath $Destination) { throw 'Refusing to overwrite an existing portable archive.' }
    if ($Desktop -eq $Core) { throw 'Desktop and core must be distinct files.' }
    Assert-HeedX64Executable $Desktop
    Assert-HeedX64Executable $Core
    $Inputs = [ordered]@{ 'heed-desktop.exe' = $Desktop; 'heed-core.exe' = $Core; 'README.txt' = $Readme }
    $Hashes = [ordered]@{}
    foreach ($Name in $Inputs.Keys) { $Hashes[$Name] = Get-HeedSha256 $Inputs[$Name] }
    $Parent = [IO.Path]::GetDirectoryName($Destination)
    [IO.Directory]::CreateDirectory($Parent) | Out-Null
    $Scratch = Join-Path $Parent ('.heed-portable-' + [guid]::NewGuid().ToString('N'))
    try {
        $Payload = Join-Path $Scratch 'payload'
        [IO.Directory]::CreateDirectory($Payload) | Out-Null
        foreach ($Name in $Inputs.Keys) {
            [IO.File]::Copy($Inputs[$Name], (Join-Path $Payload $Name))
            if ((Get-HeedSha256 (Join-Path $Payload $Name)) -ne $Hashes[$Name]) { throw 'Portable input changed while copying.' }
        }
        $Manifest = [ordered]@{ format_version = 1; product = 'Heed'; version = $Version;
            target = 'x86_64-pc-windows-msvc'; files = $Hashes }
        [IO.File]::WriteAllText((Join-Path $Payload 'portable-manifest.json'),
            ($Manifest | ConvertTo-Json -Depth 4), [Text.UTF8Encoding]::new($false))
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $Archive = Join-Path $Scratch 'archive.zip'
        [IO.Compression.ZipFile]::CreateFromDirectory($Payload, $Archive, [IO.Compression.CompressionLevel]::Optimal, $false)
        foreach ($Name in $Inputs.Keys) {
            if ((Get-HeedSha256 $Inputs[$Name]) -ne $Hashes[$Name]) { throw 'Portable input changed while packaging.' }
        }
        $ArchiveHash = Get-HeedSha256 $Archive
        [IO.File]::Move($Archive, $Destination) # Atomic publication; no overwrite.
        [pscustomobject]@{ archive = $Destination; sha256 = $ArchiveHash; manifest = $Manifest }
    } finally {
        if (Test-Path -LiteralPath $Scratch) { Remove-Item -LiteralPath $Scratch -Recurse -Force }
    }
}

Export-ModuleMember -Function New-HeedPortableArchive
