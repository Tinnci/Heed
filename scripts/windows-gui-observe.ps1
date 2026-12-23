# Read-only native process/argument and TCP listener observations. No profile reads.
param([Parameter(Mandatory=$true)][string]$Root, [int]$DesktopPid = 0, [int]$Port = 0)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class HeedGuiArgv {
  [DllImport("shell32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  static extern IntPtr CommandLineToArgvW(string command, out int count);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr memory);
  public static string[] Parse(string command) {
    int count; var memory = CommandLineToArgvW(command, out count);
    if (memory == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    try {
      var args = new string[count];
      for (int i=0; i<count; i++) args[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(memory, i*IntPtr.Size));
      return args;
    } finally { LocalFree(memory); }
  }
}
'@
$processes = @(Get-CimInstance Win32_Process -Filter "Name = 'heed-desktop.exe' OR Name = 'heed-core.exe' OR Name = 'msedgewebview2.exe'" |
  Where-Object {
    ($_.ExecutablePath -and $_.ExecutablePath.StartsWith($Root + '\', [StringComparison]::OrdinalIgnoreCase)) -or
    ($DesktopPid -gt 0 -and $_.ParentProcessId -eq $DesktopPid) -or
    ($_.CommandLine -and $_.CommandLine.Contains($Root + '\'))
  } | ForEach-Object {
    [pscustomobject]@{ ProcessId=$_.ProcessId; ParentProcessId=$_.ParentProcessId; Name=$_.Name;
      ExecutablePath=$_.ExecutablePath; Created=$_.CreationDate.ToUniversalTime().ToString('o');
      Arguments=@([HeedGuiArgv]::Parse($_.CommandLine)) }
  })
# Query all listeners: a missing port is an empty array, while query failure is fatal.
$listeners = @()
if ($Port -gt 0) {
  $listeners = @(Get-NetTCPConnection -State Listen | Where-Object { $_.LocalPort -eq $Port } |
    Select-Object LocalAddress,LocalPort,OwningProcess)
}
ConvertTo-Json -InputObject ([pscustomobject]@{processes=$processes; listeners=$listeners}) -Depth 6 -Compress
