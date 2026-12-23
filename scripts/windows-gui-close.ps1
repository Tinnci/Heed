param(
    [Parameter(Mandatory=$true)][int]$DesktopPid,
    [Parameter(Mandatory=$true)][string]$ExpectedPath,
    [Parameter(Mandatory=$true)][string]$ExpectedCreated
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# Keep the Process handle while checking identity and sending WM_CLOSE. Never
# choose a window by caption, foreground state, or executable name alone.
$owned = [Diagnostics.Process]::GetProcessById($DesktopPid)
try {
    $null = $owned.Handle
    if ($owned.MainModule.FileName -ine $ExpectedPath) { throw 'Desktop path changed' }
    $expected = [DateTime]::Parse($ExpectedCreated).ToUniversalTime()
    if ([Math]::Abs(($owned.StartTime.ToUniversalTime() - $expected).TotalMilliseconds) -ge 1) {
        throw 'Desktop creation time changed'
    }
    $owned.Refresh()
    $window = $owned.MainWindowHandle
    if ($window -eq [IntPtr]::Zero) { throw 'Owned desktop has no main window' }
    $accepted = $owned.CloseMainWindow()
    @{ desktop_pid=$DesktopPid; window_handle=$window.ToInt64(); requested=$accepted;
       method='Process.CloseMainWindow'; forced=$false } | ConvertTo-Json -Compress
    if (-not $accepted) { throw 'Normal close request was not accepted' }
} finally { $owned.Dispose() }
