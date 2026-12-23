# ADR 0001: Explicit Evergreen WebView2 installation policy

Date: 2026-09-29. Status: policy selected by the independent
[decision](../../DECISIONS/resolved/windows-webview2-policy.md); preparation
adjustments are reported there separately from installation/GUI acceptance.

## Context

Heed's Windows desktop uses Tauri's WebView2 backend. Linux uses WebKitGTK.
Before this change, the NSIS configuration implicitly used Tauri's default
WebView2 install mode. Historical native builds and selected synthetic GUI/credential runs are indexed in [Windows validation](../WINDOWS_VALIDATION.md); current installation/runtime acceptance remains incomplete.
An explicit policy and a read-only runtime inventory make those checks repeatable.

## Decision

Set `bundle.windows.webviewInstallMode` explicitly to
`{"type":"downloadBootstrapper","silent":true}` in `tauri.conf.json`. This preserves
the existing default: if needed, the installer downloads and runs Microsoft's
Evergreen bootstrapper. A machine missing the runtime needs internet access and
permission to install it. Enterprise proxies/policies can prevent installation.
This does not make an unprovisioned offline machine ready to run Heed.

Do not set an arbitrary `minimumWebview2Version`; a future minimum needs a concrete
product/API requirement and its own compatibility evidence. Do not bundle a fixed
runtime that would create a separate patching responsibility. The updater and MSI
are outside this work item's acceptance; the existing build target remains NSIS.

| Option | Benefit | Cost or limitation |
| --- | --- | --- |
| Download bootstrapper (selected) | Existing behavior, smallest installer | Needs internet when runtime installation is needed |
| Embed bootstrapper | Avoids downloading the small bootstrapper at install time | Still downloads the runtime; about 1.8 MB extra, no offline installation benefit |
| Embed offline installer | Can provision a machine without internet | About 127 MB extra plus release/download/validation overhead; no current offline-install requirement |
| Skip | Suitable for a separately managed runtime prerequisite | A clean machine may fail to start; unsuitable as the ordinary default |

Sizes are upstream approximations, not measured Heed package deltas.

## Detection and validation

`scripts/check-windows-webview2.ps1` follows Microsoft's Evergreen registry check:
the WebView2 GUID's `pv` value in machine-wide 32-bit `EdgeUpdate\Clients` and
current-user `EdgeUpdate\Clients`. `Registry32` explicitly reaches the documented
WOW6432Node location on 64-bit Windows without relying on PowerShell's bitness;
the same view works on 32-bit Windows. Current-user lookup uses the default view.
Keys are opened read-only and disposed. No enumeration of profiles or credentials
and no installation, elevation, registry writes or network requests occur.

Null, empty and `0.0.0.0` mean absent at that location. Positive four-part versions
mean registered. Invalid values or read exceptions make absence uncertain; they
never become a false missing result. One valid registration establishes presence
even if the other location is unreadable, which remains visible in the report.
Raw invalid values and exception messages are omitted.

Exit codes: 0 registered; 1 both locations absent; 2 unknown/unsupported platform.
The highest registered version means the highest among **successfully read**
registrations. An unreadable source may have a higher version. This inventory
value is not a claim about the version selected by the WebView2 loader.
Registration can be stale. The report
explicitly says `gui_tested=false` and `installer_executed=false`.

The probe does not gate compilation: a build-only machine need not have a working
GUI runtime. Run it before actual Windows acceptance. Keep missing-runtime install
testing in a disposable Windows environment; do not uninstall the shared runtime
from a user's machine just to force a test state.

## Evidence, consequences and rollback

The native PowerShell test suite injects registry reads for missing, per-user,
per-machine, numeric version ordering, invalid values and access failures. Those
cases do not claim to test actual missing-runtime installation or registry ACLs.
The host check recorded Windows build 26100, PowerShell 5.1 and runtime
154.0.4258.37; see [retained evidence](../evidence/webview2/2026-09-29/README.md).
The [review follow-up](../evidence/webview2/2026-09-29/review-1/README.md) adds exact
per-source assertions and entry-exit tests. x86 PowerShell runs on the same x64
Windows host; it does not establish 32-bit Windows or an x86 package's support.

No core, schema, frontend behavior or dependency changes in the policy task.
The later B1 current-source native rebuild is recorded in
[Windows validation](../WINDOWS_VALIDATION.md); current-build installation, missing-runtime/download-failure behavior and real-account use remain open. Historical GUI/credential evidence has its own build identity.

Rollback removes the explicit configuration key, returning to the same default
in the currently locked Tauri version, and removes the standalone probe/tests.
Recheck that equivalence after toolchain upgrades. Existing profiles are unaffected.

## Sources checked

- [Tauri Windows installer options](https://v2.tauri.app/distribute/windows-installer/#webview2-installation-options), checked 2026-09-29, and the installed locked CLI's `config.schema.json` (`WebviewInstallMode`).
- [Microsoft: detect an installed runtime](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution#detect-if-a-webview2-runtime-is-already-installed), checked 2026-09-29. This probe uses registry detection, not the alternative WebView2 API (which can also report preview channels).
