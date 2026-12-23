# Pending native acceptance. Only use in an independently established exclusive,
# disposable Windows test session. This switch asserts, but cannot prove, that.
param(
    [Parameter(Mandatory=$true)][int]$DesktopPid,
    [Parameter(Mandatory=$true)][string]$ExpectedPath,
    [Parameter(Mandatory=$true)][string]$ExpectedCreated,
    [Parameter(Mandatory=$true)][string]$Root,
    [Parameter(Mandatory=$true)][ValidateSet('Tab','ShiftTab','Enter','Escape')][string]$Key,
    [switch]$ExclusiveDisposableSession
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# Refuse by default before loading user32 or observing any process/window/keys.
if (-not $ExclusiveDisposableSession) { throw 'Exclusive disposable session required; native acceptance remains open' }
Add-Type -Path (Join-Path $PSScriptRoot 'windows_key_engine.cs'), (Join-Path $PSScriptRoot 'windows_key_win32.cs')
$target = New-Object Heed.Keyboard.Target
$target.Root = $Root
$target.Path = $ExpectedPath
$target.Pid = $DesktopPid
$target.CreatedTicks = [DateTime]::Parse($ExpectedCreated).ToUniversalTime().Ticks
$target.ExclusiveDisposableSession = $true
$boundary = New-Object Heed.Keyboard.Win32Boundary($target)
try {
    $result = [Heed.Keyboard.Engine]::Run($target, $Key, $boundary)
    $result | ConvertTo-Json -Depth 6 -Compress
    if (-not $result.Passed) { exit 1 }
} finally { $boundary.Dispose() }
