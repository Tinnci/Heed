# Read only the UI Automation subtree of one identity-verified synthetic window.
param(
    [Parameter(Mandatory=$true)][int]$DesktopPid,
    [Parameter(Mandatory=$true)][string]$ExpectedPath,
    [Parameter(Mandatory=$true)][string]$ExpectedCreated
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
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
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class HeedAccessibilityWindow {
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
  [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  public static Rect ClientPixels(IntPtr hwnd) {
    var previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
    if (previous == IntPtr.Zero) throw new InvalidOperationException("DPI context unavailable");
    try {
      Rect rect;
      if (!GetClientRect(hwnd, out rect)) throw new InvalidOperationException("Client rectangle unavailable");
      return rect;
    } finally { SetThreadDpiAwarenessContext(previous); }
  }
}
'@
    [uint32]$actualPid = 0
    $null = [HeedAccessibilityWindow]::GetWindowThreadProcessId($window, [ref]$actualPid)
    if ($actualPid -ne $DesktopPid -or $owned.HasExited) { throw 'Window owner changed' }
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($window)
    if ($root.Current.ProcessId -ne $DesktopPid) { throw 'UIA root owner mismatch' }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $nodes = [Collections.Generic.List[object]]::new()
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    function Visit([System.Windows.Automation.AutomationElement]$element, [int]$parent, [int]$depth) {
        if ($nodes.Count -ge 2048 -or $depth -gt 64 -or $clock.ElapsedMilliseconds -gt 10000) { throw 'UIA traversal limit exceeded' }
        $current = $element.Current
        $index = $nodes.Count
        # Never request Value/Text patterns or password contents. Names here are
        # accessibility labels and synthetic document text within this test window.
        $nodes.Add([pscustomobject]@{
            index=$index; parent=$parent; depth=$depth; process_id=$current.ProcessId;
            automation_id=$current.AutomationId; name=$current.Name;
            control_type=$current.ControlType.ProgrammaticName; help_text=$current.HelpText;
            enabled=$current.IsEnabled; offscreen=$current.IsOffscreen;
            focusable=$current.IsKeyboardFocusable; focused=$current.HasKeyboardFocus;
            password=$current.IsPassword;
            rectangle=$(if ($current.BoundingRectangle.IsEmpty) { $null } else {
                @($current.BoundingRectangle.X,$current.BoundingRectangle.Y,$current.BoundingRectangle.Width,$current.BoundingRectangle.Height)
            })
        })
        $child = $walker.GetFirstChild($element)
        while ($null -ne $child) {
            Visit $child $index ($depth + 1)
            $child = $walker.GetNextSibling($child)
        }
    }
    $attempts = 0
    do {
        $nodes.Clear()
        Visit $root -1 0
        $attempts++
        $documentReady = @($nodes | Where-Object control_type -eq 'ControlType.Document').Count -gt 0
        if (-not $documentReady) { Start-Sleep -Milliseconds 200 }
    } while (-not $documentReady -and $clock.ElapsedMilliseconds -lt 9000)
    $null = [HeedAccessibilityWindow]::GetWindowThreadProcessId($window, [ref]$actualPid)
    if ($actualPid -ne $DesktopPid -or $owned.HasExited) { throw 'Window owner changed during UIA query' }
    $client = [HeedAccessibilityWindow]::ClientPixels($window)
    [pscustomobject]@{
        desktop_pid=$DesktopPid; window_handle=$window.ToInt64(); root_process_id=$root.Current.ProcessId;
        dpi=[HeedAccessibilityWindow]::GetDpiForWindow($window);
        client_pixels=@(($client.Right - $client.Left), ($client.Bottom - $client.Top));
        foreground=([HeedAccessibilityWindow]::GetForegroundWindow() -eq $window);
        traversal_complete=$true; document_ready=$documentReady; attempts=$attempts;
        milliseconds=$clock.ElapsedMilliseconds; nodes=$nodes.ToArray()
    } | ConvertTo-Json -Depth 8 -Compress
} finally { $owned.Dispose() }
