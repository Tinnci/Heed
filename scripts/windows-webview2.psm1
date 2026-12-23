# Read only the two Evergreen Runtime registrations documented by Microsoft.
Set-StrictMode -Version Latest

function Read-HeedWebView2Registration {
    param([string]$Hive, [string]$View)
    $Base = $Key = $null
    try {
        $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey(
            [Microsoft.Win32.RegistryHive]$Hive, [Microsoft.Win32.RegistryView]$View)
        $Key = $Base.OpenSubKey('SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', $false)
        if ($null -eq $Key) { return $null }
        # Do not expand strings or read unrelated installation/user data.
        return $Key.GetValue('pv', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        if ($null -ne $Key) { $Key.Dispose() }
        if ($null -ne $Base) { $Base.Dispose() }
    }
}

function Get-HeedWebView2Report {
    param([scriptblock]$ReadRegistration = { param($Hive, $View) Read-HeedWebView2Registration $Hive $View })
    $Candidates = @(
        @{ scope = 'machine'; hive = 'LocalMachine'; view = 'Registry32' },
        @{ scope = 'user'; hive = 'CurrentUser'; view = 'Default' }
    )
    $Highest = [version]'0.0.0.0'
    $Uncertain = $false
    $Registrations = @(foreach ($Candidate in $Candidates) {
        $State = 'missing'
        $VersionText = $null
        try {
            $Value = & $ReadRegistration $Candidate.hive $Candidate.view
            if ($null -ne $Value -and -not ($Value -is [string] -and $Value -ceq '')) {
                $Parsed = $null
                if ($Value -isnot [string] -or $Value -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+\z' -or
                    -not [version]::TryParse($Value, [ref]$Parsed)) {
                    $State = 'invalid'
                    $Uncertain = $true
                } elseif ($Parsed -gt [version]'0.0.0.0') {
                    $State = 'registered'
                    $VersionText = $Parsed.ToString()
                    if ($Parsed -gt $Highest) { $Highest = $Parsed }
                }
            }
        } catch {
            # Never treat access denied as proof that the runtime is absent.
            # Do not print registry exception contents or malformed input values.
            $State = 'unreadable'
            $Uncertain = $true
        }
        [pscustomobject]@{ scope = $Candidate.scope; view = $Candidate.view; status = $State; version = $VersionText }
    })
    $Status = 'missing'
    $HighestText = $null
    if ($Highest -gt [version]'0.0.0.0') {
        $Status = 'registered'
        $HighestText = $Highest.ToString()
    } elseif ($Uncertain) {
        $Status = 'unknown'
    }
    [pscustomobject]@{
        report_version = 1
        detection = 'evergreen_registry'
        status = $Status
        highest_registered_version = $HighestText
        registrations = $Registrations
        gui_tested = $false
        installer_executed = $false
    }
}

Export-ModuleMember -Function Get-HeedWebView2Report
