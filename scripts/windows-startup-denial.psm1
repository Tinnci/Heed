# Compare access policy while allowing Windows to set the informational
# SE_DACL_AUTO_INHERITED bit when SetAccessControl recomputes inheritance.
function Test-HeedDaclRestoration([string]$Before, [string]$After) {
    $a = [Security.AccessControl.RawSecurityDescriptor]::new($Before)
    $b = [Security.AccessControl.RawSecurityDescriptor]::new($After)
    $mask = -bnot [int][Security.AccessControl.ControlFlags]::DiscretionaryAclAutoInherited
    if (([int]$a.ControlFlags -band $mask) -ne ([int]$b.ControlFlags -band $mask)) { return $false }
    if ($null -eq $a.DiscretionaryAcl -or $null -eq $b.DiscretionaryAcl) {
        return ($null -eq $a.DiscretionaryAcl -and $null -eq $b.DiscretionaryAcl)
    }
    $left = [byte[]]::new($a.DiscretionaryAcl.BinaryLength)
    $right = [byte[]]::new($b.DiscretionaryAcl.BinaryLength)
    $a.DiscretionaryAcl.GetBinaryForm($left, 0)
    $b.DiscretionaryAcl.GetBinaryForm($right, 0)
    return [Convert]::ToBase64String($left) -eq [Convert]::ToBase64String($right)
}
Export-ModuleMember -Function Test-HeedDaclRestoration
