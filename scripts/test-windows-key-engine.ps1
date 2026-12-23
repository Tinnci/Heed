# Safe in a shared session: compile and test an in-memory boundary only.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -Path (Join-Path $PSScriptRoot 'windows_key_engine.cs'), (Join-Path $PSScriptRoot 'test-windows-key-engine.cs'), (Join-Path $PSScriptRoot 'windows_key_win32.cs')
$tests = [KeyEngineTests]::Run()
# Validate ABI without constructing Win32Boundary or calling user32.
$inputType = [Heed.Keyboard.Win32Boundary].GetNestedType('Input', [Reflection.BindingFlags]::NonPublic)
$size = [Runtime.InteropServices.Marshal]::SizeOf([Activator]::CreateInstance($inputType))
if ($size -ne $(if ([IntPtr]::Size -eq 8) {40} else {28})) { throw 'Unexpected INPUT layout' }
$tokens = $null
$errors = $null
$null = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'windows-gui-key.ps1'), [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw $errors[0] }
@{ passed=$true; tests=$tests; test_count=$tests.Count; input_size=$size; actual_input_calls=0;
   boundary='FakeKeys'; native_acceptance=$false } | ConvertTo-Json -Depth 4
