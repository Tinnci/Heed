# Pure descriptor tests: no filesystem ACL or system settings are changed.
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'windows-startup-denial.psm1') -Force
$before = 'D:(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;OW)'
$cases = @(
    @{ name='identical'; after=$before; expected=$true },
    @{ name='auto-inherited'; after=$before.Replace('D:', 'D:AI'); expected=$true },
    @{ name='protected'; after=$before.Replace('D:', 'D:PAI'); expected=$false },
    @{ name='inherit-required'; after=$before.Replace('D:', 'D:AR'); expected=$false },
    @{ name='lost-rule'; after='D:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)'; expected=$false },
    @{ name='deny-remains'; after=$before.Replace('D:', 'D:AI(D;;LC;;;LA)'); expected=$false },
    @{ name='rights-changed'; after=$before.Replace('FA;;;OW', 'FR;;;OW'); expected=$false },
    @{ name='inheritance-changed'; after=$before.Replace('OICIID;FA;;;OW', 'ID;FA;;;OW'); expected=$false }
)
foreach ($case in $cases) {
    if ((Test-HeedDaclRestoration $before $case.after) -ne $case.expected) { throw $case.name }
}
[pscustomobject]@{ passed=$true; tests=$cases.Count; cases=@($cases.name) } | ConvertTo-Json -Compress
