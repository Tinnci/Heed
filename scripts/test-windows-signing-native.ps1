# Opt-in real SignTool checks on copies only. No certificate store writes.
param([Parameter(Mandatory)][string]$Core, [Parameter(Mandatory)][string]$Thumbprint,
      [Parameter(Mandatory)][string]$SignTool)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'windows-signing.psm1') -Force
function Assert-Heed([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
$Scratch = Join-Path ([IO.Path]::GetTempPath()) ('heed-signing-native-' + [guid]::NewGuid().ToString('N'))
$Certificate = $null
$Key = $null
$Report = [ordered]@{ trusted_copy_verified = $false; tampering_rejected = $false;
    pfx_signed = $false; untrusted_pfx_rejected = $false; trust_store_modified = $false }
try {
    [IO.Directory]::CreateDirectory($Scratch) | Out-Null
    $Trusted = Join-Path $Scratch 'trusted-core.exe'
    [IO.File]::Copy((Resolve-Path -LiteralPath $Core).Path, $Trusted)
    $Config = Get-HeedSigningConfiguration -Environment @{ HEED_SIGNING_THUMBPRINT=$Thumbprint; HEED_SIGNTOOL_PATH=$SignTool }
    Invoke-HeedSignature -FilePath $Trusted -Configuration $Config
    $Report.trusted_copy_verified = $true
    # Change a DOS-stub byte, preserving PE structure but invalidating its digest.
    $Stream = [IO.File]::Open($Trusted, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite)
    try { $Stream.Position=0x40; $Old=$Stream.ReadByte(); $Stream.Position=0x40; $Stream.WriteByte($Old -bxor 1) }
    finally { $Stream.Dispose() }
    try { Test-HeedSignature -FilePath $Trusted -Configuration $Config }
    catch { $Report.tampering_rejected=$true }
    Assert-Heed $Report.tampering_rejected 'modified signature accepted'

    $Key = [Security.Cryptography.RSA]::Create(2048)
    $Request = [Security.Cryptography.X509Certificates.CertificateRequest]::new(
        'CN=Heed Disposable PFX Test', $Key, [Security.Cryptography.HashAlgorithmName]::SHA256,
        [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $Usages = [Security.Cryptography.OidCollection]::new()
    $Usages.Add([Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3')) | Out-Null
    $Request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($Usages,$false))
    $Certificate = $Request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddMinutes(-5),[DateTimeOffset]::UtcNow.AddDays(1))
    $Pfx = Join-Path $Scratch 'temporary protected.pfx'
    $Password = [guid]::NewGuid().ToString('N')
    [IO.File]::WriteAllBytes($Pfx, $Certificate.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx,$Password))
    $Untrusted = Join-Path $Scratch 'untrusted-core.exe'
    [IO.File]::Copy((Resolve-Path -LiteralPath $Core).Path, $Untrusted)
    $PfxConfig = Get-HeedSigningConfiguration -Environment @{ HEED_SIGNING_PFX=$Pfx; HEED_SIGNING_PFX_PASSWORD=$Password; HEED_SIGNTOOL_PATH=$SignTool }
    $Calls = [Collections.Generic.List[object]]::new()
    $Runner = {
        param($Program,$Parameters)
        $ErrorActionPreference='Continue'; $global:LASTEXITCODE=-1
        & $Program @Parameters 2>&1 | Out-Null
        $Code=$global:LASTEXITCODE
        $Calls.Add(@{ operation=$Parameters[0]; exit=$Code })
        return $Code
    }.GetNewClosure()
    try { Invoke-HeedSignature -FilePath $Untrusted -Configuration $PfxConfig -Runner $Runner }
    catch { $Report.untrusted_pfx_rejected=$true; Assert-Heed ($_.Exception.Message -notmatch [regex]::Escape($Password)) 'PFX password leaked' }
    Assert-Heed ($Calls.Count -eq 2 -and $Calls[0].operation -eq 'sign' -and $Calls[0].exit -eq 0) 'PFX signing did not succeed'
    Assert-Heed ($Calls[1].operation -eq 'verify' -and $Calls[1].exit -ne 0 -and $Report.untrusted_pfx_rejected) 'untrusted PFX bypassed verification'
    $Embedded = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
        [Security.Cryptography.X509Certificates.X509Certificate]::CreateFromSignedFile($Untrusted))
    try { Assert-Heed ($Embedded.Thumbprint -eq $Certificate.Thumbprint) 'wrong PFX signature certificate' }
    finally { $Embedded.Dispose() }
    $Report.pfx_signed=$true
    $Report.pfx_operations=@($Calls)
} finally {
    if ($Certificate) { $Certificate.Dispose() }
    if ($Key) { $Key.Dispose() }
    if (Test-Path -LiteralPath $Scratch) { Remove-Item -LiteralPath $Scratch -Recurse -Force }
}
$Report.scratch_removed = -not (Test-Path -LiteralPath $Scratch)
$Report | ConvertTo-Json -Depth 4
