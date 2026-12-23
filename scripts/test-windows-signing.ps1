# Deterministic failure/argument tests; never sign files or access certificates.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'windows-signing.psm1') -Force
function Assert-Heed([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
$Scratch = Join-Path ([IO.Path]::GetTempPath()) ('heed signing ' + [guid]::NewGuid().ToString('N'))
$Passed = 0
try {
    [IO.Directory]::CreateDirectory($Scratch) | Out-Null
    $Tool = Join-Path $Scratch 'fake signtool.exe'
    $Target = Join-Path $Scratch 'target app.exe'
    $Pfx = Join-Path $Scratch 'private input.pfx'
    foreach ($File in @($Tool,$Target,$Pfx)) { [IO.File]::WriteAllText($File, 'synthetic input') }
    $Thumb = 'A' * 40
    $Base = @{ HEED_SIGNING_THUMBPRINT = $Thumb; HEED_SIGNTOOL_PATH = $Tool }
    Assert-Heed (-not (Get-HeedSigningConfiguration -Environment @{}).Enabled) 'default signing must be disabled'
    $Passed++
    $Config = Get-HeedSigningConfiguration -Environment $Base
    $Calls = [Collections.Generic.List[object]]::new()
    $Success = { param($Program,$Parameters) $Calls.Add(@($Program,@($Parameters))); return 0 }.GetNewClosure()
    Invoke-HeedSignature -FilePath $Target -Configuration $Config -Runner $Success
    Assert-Heed ($Calls.Count -eq 2) 'sign and verify must both run'
    Assert-Heed (($Calls[0][1] -join '|') -eq "sign|/fd|SHA256|/s|My|/sha1|$Thumb|$Target") 'wrong store selection or quoting'
    Assert-Heed (($Calls[1][1] -join '|') -eq "verify|/pa|/all|$Target") 'wrong verification policy'
    $Passed++
    $Calls.Clear()
    $Config = Get-HeedSigningConfiguration -Environment @{ HEED_SIGNING_PFX=$Pfx; HEED_SIGNING_PFX_PASSWORD='PRIVATE_TEST_MARKER';
        HEED_SIGNING_TIMESTAMP_URL='https://timestamp.example.test'; HEED_SIGNTOOL_PATH=$Tool }
    Invoke-HeedSignature -FilePath $Target -Configuration $Config -Runner $Success
    Assert-Heed (($Calls[0][1] -join '|') -eq "sign|/fd|SHA256|/f|$Pfx|/p|PRIVATE_TEST_MARKER|/tr|https://timestamp.example.test|/td|SHA256|$Target") 'wrong PFX or RFC3161 arguments'
    $Passed++
    foreach ($Failure in @('sign','verify','launch')) {
        $Calls.Clear()
        $Runner = {
            param($Program,$Parameters)
            $Calls.Add(@($Program,@($Parameters)))
            if ($Failure -eq 'launch') { throw 'PRIVATE_TEST_MARKER' }
            if (($Failure -eq 'sign' -and $Parameters[0] -eq 'sign') -or
                ($Failure -eq 'verify' -and $Parameters[0] -eq 'verify')) { return 1 }
            return 0
        }.GetNewClosure()
        $Rejected = $false
        try { Invoke-HeedSignature -FilePath $Target -Configuration $Config -Runner $Runner }
        catch { $Rejected=$true; Assert-Heed ($_.Exception.Message -notmatch 'PRIVATE_TEST_MARKER') 'secret leaked' }
        Assert-Heed $Rejected "accepted $Failure failure"
        Assert-Heed ($Calls.Count -eq $(if ($Failure -eq 'verify') { 2 } else { 1 })) 'continued after failure'
        $Passed++
    }
    foreach ($Case in @('both','bad-thumb','missing-pfx','missing-tool','orphan-password','orphan-timestamp','password-with-thumb','bad-url','url-credentials')) {
        $Values = $Base.Clone()
        switch ($Case) {
            'both' { $Values.HEED_SIGNING_PFX=$Pfx }
            'bad-thumb' { $Values.HEED_SIGNING_THUMBPRINT='PRIVATE_TEST_MARKER' }
            'missing-pfx' { $Values.Remove('HEED_SIGNING_THUMBPRINT'); $Values.HEED_SIGNING_PFX=Join-Path $Scratch 'missing.pfx' }
            'missing-tool' { $Values.HEED_SIGNTOOL_PATH=Join-Path $Scratch 'absent.exe' }
            'orphan-password' { $Values.Remove('HEED_SIGNING_THUMBPRINT'); $Values.HEED_SIGNING_PFX_PASSWORD='PRIVATE_TEST_MARKER' }
            'orphan-timestamp' { $Values.Remove('HEED_SIGNING_THUMBPRINT'); $Values.HEED_SIGNING_TIMESTAMP_URL='https://example.test' }
            'password-with-thumb' { $Values.HEED_SIGNING_PFX_PASSWORD='PRIVATE_TEST_MARKER' }
            'bad-url' { $Values.HEED_SIGNING_TIMESTAMP_URL='file:///PRIVATE_TEST_MARKER' }
            'url-credentials' { $Values.HEED_SIGNING_TIMESTAMP_URL='https://user:PRIVATE_TEST_MARKER@example.test' }
        }
        $Rejected=$false
        try { Get-HeedSigningConfiguration -Environment $Values | Out-Null }
        catch { $Rejected=$true; Assert-Heed ($_.Exception.Message -notmatch 'PRIVATE_TEST_MARKER') 'config secret leaked' }
        Assert-Heed $Rejected "accepted $Case"
        $Passed++
    }
    Assert-Heed ([IO.File]::ReadAllText($Target) -eq 'synthetic input') 'stub changed target'
} finally { if (Test-Path -LiteralPath $Scratch) { Remove-Item -LiteralPath $Scratch -Recurse -Force } }
[pscustomobject]@{ passed=$Passed; failed=0; signing='injected runner only'; scratch_removed=-not (Test-Path $Scratch) } | ConvertTo-Json
