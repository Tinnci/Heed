# Run from Windows PowerShell 5.1+; no elevation, installation or registry writes.
# Exit 0: registration found; 1: absent; 2: unable to establish presence/absence.
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    [Console]::Error.WriteLine('This check requires native Windows PowerShell.')
    exit 2
}
Import-Module (Join-Path $PSScriptRoot 'windows-webview2.psm1') -Force
$Report = Get-HeedWebView2Report
$Report | Add-Member -NotePropertyName os_version -NotePropertyValue ([Environment]::OSVersion.Version.ToString())
$Report | Add-Member -NotePropertyName os_64_bit -NotePropertyValue ([Environment]::Is64BitOperatingSystem)
$Report | Add-Member -NotePropertyName process_64_bit -NotePropertyValue ([Environment]::Is64BitProcess)
$Report | Add-Member -NotePropertyName powershell_version -NotePropertyValue ($PSVersionTable.PSVersion.ToString())
$Report | ConvertTo-Json -Depth 5
switch ($Report.status) {
    'registered' { exit 0 }
    'missing' { exit 1 }
    default { exit 2 }
}
