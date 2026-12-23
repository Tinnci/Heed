Set-StrictMode -Version Latest

function Get-HeedSigningConfiguration {
    param([System.Collections.IDictionary]$Environment)
    if ($null -eq $Environment) {
        $Environment = @{}
        foreach ($Name in @('HEED_SIGNING_THUMBPRINT','HEED_SIGNING_PFX','HEED_SIGNING_PFX_PASSWORD',
                            'HEED_SIGNING_TIMESTAMP_URL','HEED_SIGNTOOL_PATH')) {
            $Environment[$Name] = [Environment]::GetEnvironmentVariable($Name)
        }
    }
    $Thumbprint = ([string]$Environment['HEED_SIGNING_THUMBPRINT'] -replace '\s', '').ToUpperInvariant()
    $Pfx = [string]$Environment['HEED_SIGNING_PFX']
    $Password = [string]$Environment['HEED_SIGNING_PFX_PASSWORD']
    $Timestamp = [string]$Environment['HEED_SIGNING_TIMESTAMP_URL']
    $Tool = [string]$Environment['HEED_SIGNTOOL_PATH']
    if (-not $Thumbprint -and -not $Pfx) {
        if ($Password -or $Timestamp) { throw 'Signing options require a certificate selector.' }
        return [pscustomobject]@{ Enabled = $false }
    }
    if ($Thumbprint -and $Pfx) { throw 'Choose either a signing thumbprint or a PFX, not both.' }
    if ($Thumbprint -and $Thumbprint -notmatch '^[0-9A-F]{40}$') { throw 'Invalid signing certificate thumbprint.' }
    if ($Thumbprint -and $Password) { throw 'PFX password cannot be used with thumbprint selection.' }
    if ($Pfx) {
        if (-not [IO.File]::Exists($Pfx)) { throw 'Signing PFX file was not found.' }
        $Pfx = [IO.Path]::GetFullPath($Pfx)
    }
    if ($Timestamp) {
        $Uri = $null
        if (-not [Uri]::TryCreate($Timestamp, [UriKind]::Absolute, [ref]$Uri) -or
            $Uri.Scheme -notin @('http','https') -or $Uri.UserInfo) { throw 'Invalid signing timestamp URL.' }
    }
    if (-not $Tool) {
        $Sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
        $Candidate = Get-ChildItem -Path (Join-Path $Sdk '*/x64/signtool.exe') -File -ErrorAction SilentlyContinue |
            Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
        if ($Candidate) { $Tool = $Candidate.FullName }
    }
    if (-not $Tool -or -not [IO.File]::Exists($Tool)) { throw 'Windows SDK SignTool was not found.' }
    [pscustomobject]@{ Enabled = $true; Thumbprint = $Thumbprint; Pfx = $Pfx;
        PfxPassword = $Password; Timestamp = $Timestamp; Tool = [IO.Path]::GetFullPath($Tool) }
}

function Invoke-HeedSignTool {
    param([string]$Tool, [string[]]$ToolArguments, [scriptblock]$Runner)
    try {
        if ($Runner) { return & $Runner $Tool $ToolArguments }
        # Do not echo the command, tool diagnostics, PFX path or password.
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = -1 # PowerShell native commands update the global variable.
        & $Tool @ToolArguments 2>&1 | Out-Null
        return $global:LASTEXITCODE
    } catch { throw 'Could not execute SignTool.' }
}

function Test-HeedSignature {
    param([Parameter(Mandatory)][string]$FilePath,
          [Parameter(Mandatory)]$Configuration, [scriptblock]$Runner)
    if (-not $Configuration.Enabled) { throw 'Signature verification requires signing configuration.' }
    if (-not [IO.File]::Exists($FilePath)) { throw 'Signature target was not found.' }
    $Code = Invoke-HeedSignTool $Configuration.Tool @('verify','/pa','/all',[IO.Path]::GetFullPath($FilePath)) $Runner
    if ($Code -ne 0) { throw "SignTool verification failed (exit $Code)." }
}

function Invoke-HeedSignature {
    param([Parameter(Mandatory)][string]$FilePath,
          [Parameter(Mandatory)]$Configuration, [scriptblock]$Runner)
    if (-not $Configuration.Enabled) { throw 'Signing entry requires a certificate selector.' }
    if (-not [IO.File]::Exists($FilePath)) { throw 'Signing target was not found.' }
    $Parameters = @('sign','/fd','SHA256')
    if ($Configuration.Thumbprint) {
        $Parameters += @('/s','My','/sha1',$Configuration.Thumbprint)
    } else {
        $Parameters += @('/f',$Configuration.Pfx)
        if ($Configuration.PfxPassword) { $Parameters += @('/p',$Configuration.PfxPassword) }
    }
    if ($Configuration.Timestamp) { $Parameters += @('/tr',$Configuration.Timestamp,'/td','SHA256') }
    $Parameters += [IO.Path]::GetFullPath($FilePath)
    $Code = Invoke-HeedSignTool $Configuration.Tool $Parameters $Runner
    if ($Code -ne 0) { throw "SignTool signing failed (exit $Code)." }
    Test-HeedSignature -FilePath $FilePath -Configuration $Configuration -Runner $Runner
    Write-Host ('Signed and verified: ' + [IO.Path]::GetFileName($FilePath))
}

Export-ModuleMember -Function Get-HeedSigningConfiguration, Invoke-HeedSignature, Test-HeedSignature
