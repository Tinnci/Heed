# Change only creation rights on one of two owned, disposable test directories.
param(
    [Parameter(Mandatory=$true)][string]$Root,
    [Parameter(Mandatory=$true)][ValidateSet('parent_denied','webview_denied')][string]$Kind,
    [Parameter(Mandatory=$true)][ValidateSet('acquire','restore')][string]$Mode,
    [string]$OriginalSddl
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Import-Module (Join-Path $PSScriptRoot 'windows-startup-denial.psm1') -Force
if (-not (Test-Path -LiteralPath (Join-Path $Root '.owned-startup-profile') -PathType Leaf)) {
    throw 'Owned startup root marker required'
}
# Keep this PowerShell 5.1 source ASCII; the runner uses this exact Unicode name.
$cases = Join-Path $Root ('startup cases ' + [char]0x8d44 + [char]0x6599)
$target = Join-Path $cases $Kind
$directory = Get-Item -LiteralPath $target
if (-not $directory.PSIsContainer -or ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Expected owned regular directory'
}
$section = [Security.AccessControl.AccessControlSections]::Access
function Restore-Original([string]$sddl) {
    if ([string]::IsNullOrWhiteSpace($sddl)) { throw 'Original DACL required' }
    $acl = [IO.Directory]::GetAccessControl($target)
    $acl.SetSecurityDescriptorSddlForm($sddl, $section)
    [IO.Directory]::SetAccessControl($target, $acl)
    $actual = ([IO.Directory]::GetAccessControl($target)).GetSecurityDescriptorSddlForm($section)
    if (-not (Test-HeedDaclRestoration $sddl $actual)) { throw 'DACL restoration mismatch' }
    return $actual
}
if ($Mode -eq 'restore') {
    $restored = Restore-Original $OriginalSddl
    [pscustomobject]@{ kind=$Kind; restored=$true; equivalent=$true; original_sddl=$OriginalSddl;
        sddl=$restored; auto_inherited_normalized=($restored -ne $OriginalSddl) } | ConvertTo-Json -Compress
    exit 0
}
if (@(Get-ChildItem -LiteralPath $target -Force).Count -ne 0) { throw 'Denial target must start empty' }
# Direct .NET ACL APIs avoid changing/loading PowerShell Security type data.
$acl = [IO.Directory]::GetAccessControl($target)
$original = $acl.GetSecurityDescriptorSddlForm($section)
$probe = Join-Path $target 'owned-creation-probe'
try {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    # Non-inherited, current-user CreateDirectories denial only. Read/delete and
    # permissions on the containing root are unchanged, so cleanup stays possible.
    $rule = [Security.AccessControl.FileSystemAccessRule]::new($sid,
        [Security.AccessControl.FileSystemRights]::CreateDirectories,
        [Security.AccessControl.AccessControlType]::Deny)
    $acl.AddAccessRule($rule)
    [IO.Directory]::SetAccessControl($target, $acl)
    $denied = $false
    try { $null = [IO.Directory]::CreateDirectory($probe) }
    catch [UnauthorizedAccessException] { $denied = $true }
    if (-not $denied -or (Test-Path -LiteralPath $probe)) { throw 'Directory creation was not denied' }
    $applied = ([IO.Directory]::GetAccessControl($target)).GetSecurityDescriptorSddlForm($section)
    if ($applied -eq $original) { throw 'DACL did not change' }
    [pscustomobject]@{ kind=$Kind; denied=$true; original_sddl=$original; applied_sddl=$applied } |
        ConvertTo-Json -Compress
} catch {
    $primaryError = $_
    # A failed acquire must not leave an unreported ACL behind.
    if (Test-Path -LiteralPath $probe) { Remove-Item -LiteralPath $probe }
    $null = Restore-Original $original
    throw $primaryError
}
