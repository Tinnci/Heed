# Deterministic probe tests. Inject reads; never create/delete registry keys.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'windows-webview2.psm1') -Force
function Assert-Heed {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw $Message }
}
$Cases = @(
    @{ name = 'both absent'; machine = $null; user = $null; mstate = 'missing'; ustate = 'missing'; status = 'missing'; highest = $null },
    @{ name = 'empty and zero'; machine = ''; user = '0.0.0.0'; mstate = 'missing'; ustate = 'missing'; status = 'missing'; highest = $null },
    @{ name = 'machine only'; machine = '154.0.4258.37'; user = $null; mstate = 'registered'; ustate = 'missing'; status = 'registered'; highest = '154.0.4258.37' },
    @{ name = 'user only'; machine = $null; user = '154.0.4258.37'; mstate = 'missing'; ustate = 'registered'; status = 'registered'; highest = '154.0.4258.37' },
    @{ name = 'numeric ordering'; machine = '99.0.0.0'; user = '100.0.0.0'; mstate = 'registered'; ustate = 'registered'; status = 'registered'; highest = '100.0.0.0' },
    @{ name = 'denied and absent'; machine = 'DENIED'; user = $null; mstate = 'unreadable'; ustate = 'missing'; status = 'unknown'; highest = $null },
    @{ name = 'denied with valid fallback'; machine = 'DENIED'; user = '154.0.0.1'; mstate = 'unreadable'; ustate = 'registered'; status = 'registered'; highest = '154.0.0.1' },
    @{ name = 'both denied'; machine = 'DENIED'; user = 'DENIED'; mstate = 'unreadable'; ustate = 'unreadable'; status = 'unknown'; highest = $null },
    @{ name = 'user invalid'; machine = $null; user = 'bad'; mstate = 'missing'; ustate = 'invalid'; status = 'unknown'; highest = $null },
    @{ name = 'user denied'; machine = $null; user = 'DENIED'; mstate = 'missing'; ustate = 'unreadable'; status = 'unknown'; highest = $null },
    @{ name = 'invalid with valid fallback'; machine = 'bad'; user = '154.0.0.1'; mstate = 'invalid'; ustate = 'registered'; status = 'registered'; highest = '154.0.0.1' },
    @{ name = 'valid with invalid user'; machine = '154.0.0.1'; user = 'bad'; mstate = 'registered'; ustate = 'invalid'; status = 'registered'; highest = '154.0.0.1' },
    @{ name = 'valid with unreadable user'; machine = '154.0.0.1'; user = 'DENIED'; mstate = 'registered'; ustate = 'unreadable'; status = 'registered'; highest = '154.0.0.1' }
)
# Invalid values must not enter the report, or be confused with a missing key.
foreach ($Invalid in @('secret@example.test', '1.2.3', '-1.2.3.4', '1.2.3.4 extra', '2147483648.0.0.0', 42, 0, $false, "1.2.3.4`n", ' 1.2.3.4')) {
    $Cases += @{ name = 'invalid registration'; machine = $Invalid; user = $null; mstate = 'invalid'; ustate = 'missing'; status = 'unknown'; highest = $null }
}
$EntryReports = @{}
foreach ($Case in $Cases) {
    $Calls = [System.Collections.Generic.List[string]]::new()
    $Reader = {
        param($Hive, $View)
        $Calls.Add("$Hive/$View")
        $Value = if ($Hive -eq 'LocalMachine') { $Case.machine } else { $Case.user }
        if ($Value -ceq 'DENIED') { throw 'do not disclose this exception secret' }
        return $Value
    }.GetNewClosure()
    $Report = Get-HeedWebView2Report -ReadRegistration $Reader
    Assert-Heed ($Report.status -ceq $Case.status) $Case.name
    Assert-Heed ($Report.highest_registered_version -ceq $Case.highest) $Case.name
    Assert-Heed (($Calls -join ',') -ceq 'LocalMachine/Registry32,CurrentUser/Default') 'wrong registry locations/views'
    Assert-Heed ($Report.registrations.Count -eq 2) 'lost registration result'
    foreach ($Index in @(0, 1)) {
        $Scope = @('machine', 'user')[$Index]
        $View = @('Registry32', 'Default')[$Index]
        $ExpectedState = @($Case.mstate, $Case.ustate)[$Index]
        $ExpectedVersion = if ($ExpectedState -ceq 'registered') { $Case[$Scope] } else { $null }
        $Registration = $Report.registrations[$Index]
        Assert-Heed ($Registration.scope -ceq $Scope -and $Registration.view -ceq $View) 'wrong output scope/view'
        Assert-Heed ($Registration.status -ceq $ExpectedState) "$($Case.name): $Scope state"
        Assert-Heed ($Registration.version -ceq $ExpectedVersion) "$($Case.name): $Scope version"
    }
    Assert-Heed (-not $Report.gui_tested -and -not $Report.installer_executed) 'probe claimed GUI/install evidence'
    Assert-Heed (($Report | ConvertTo-Json -Depth 5) -notmatch 'secret|example.test') 'input leaked into report'
    $EntryReports[$Report.status] = $Report
}

# Execute the unchanged entry script in child PowerShell processes. A private
# sibling module supplies one of the already-tested synthetic reports, so the
# real registry and installed module are never altered to force absence/errors.
$Scratch = Join-Path ([IO.Path]::GetTempPath()) ('heed-webview2-entry-' + [guid]::NewGuid().ToString('N'))
try {
    New-Item -ItemType Directory -Path $Scratch | Out-Null
    Copy-Item (Join-Path $PSScriptRoot 'check-windows-webview2.ps1') $Scratch
    @'
function Get-HeedWebView2Report {
    Get-Content -LiteralPath (Join-Path $PSScriptRoot 'report.json') -Raw | ConvertFrom-Json
}
Export-ModuleMember -Function Get-HeedWebView2Report
'@ | Set-Content -LiteralPath (Join-Path $Scratch 'windows-webview2.psm1') -Encoding UTF8
    foreach ($Status in @('registered', 'missing', 'unknown')) {
        $EntryReports[$Status] | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $Scratch 'report.json') -Encoding UTF8
        $Output = & (Join-Path $PSHOME 'powershell.exe') -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $Scratch 'check-windows-webview2.ps1')
        $ExpectedExit = @{ registered = 0; missing = 1; unknown = 2 }[$Status]
        Assert-Heed ($LASTEXITCODE -eq $ExpectedExit) "entry exit for $Status"
        $Actual = ($Output -join "`n") | ConvertFrom-Json
        Assert-Heed ($Actual.status -ceq $Status) 'entry output changed status'
        Assert-Heed (-not $Actual.gui_tested -and -not $Actual.installer_executed) 'entry claimed GUI/install evidence'
    }
} finally {
    if (Test-Path -LiteralPath $Scratch) { Remove-Item -LiteralPath $Scratch -Recurse -Force }
}
[pscustomobject]@{ passed = $Cases.Count; entry_exit_cases = 3; failed = 0; registry = 'injected read-only inputs'; entry_module = 'isolated stub'; scratch_removed = -not (Test-Path -LiteralPath $Scratch) } | ConvertTo-Json
