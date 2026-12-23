Heed for Windows x64 - portable application archive

Extract the entire ZIP to a writable local folder, then run heed-desktop.exe.
Keep heed-core.exe beside it. Do not run the application from inside the ZIP.
Microsoft Edge WebView2 Evergreen Runtime must already be installed. This archive
does not include a runtime installer. If startup reports a missing runtime, use
Microsoft's official WebView2 download or your administrator's approved package:
https://developer.microsoft.com/en-us/microsoft-edge/webview2/

This is an application-only portable distribution, not a portable mailbox.
Heed uses the same per-user app-data profile as the installed version:
%APPDATA%\dev.heed.mail (configuration, database, backups and event exports).
Passwords use Windows Credential Manager. WebView cache may use local app data.
Builds containing HEED_PROFILE_DIR can select a Unicode absolute local directory
before startup, including WebView data. For example in PowerShell:
  $env:HEED_PROFILE_DIR = Join-Path $env:USERPROFILE 'Heed profiles\Trial'
  & '.\heed-desktop.exe'
An ordinary shortcut does not remember this terminal's selection. Unset the
variable to return to the default; no existing data is deleted or migrated.
The same account_id still shares system credentials across directories, and
removing a directory does not remove credentials. HEED_IMAP_CONFIG overrides
only configuration input; while set, first-time account creation is disabled.
Invalid external configuration leaves cached mail available with repair guidance.
Use trusted current-user local storage, not network/sync paths or links into
another profile. Database backups exclude configuration, WebView and credentials.
Older builds without this option ignore it; rollback requires a compatible
desktop or a schema-compatible core with an explicit database path.
Close an installed or older copy before starting this copy; do not run two copies
against one profile. No automatic profile migration or data relocation is added.

To update, close Heed and extract the new archive into a new folder. Keep the
desktop and core from the same archive together. Back up your profile first.
To remove the application, close it and delete only its extracted folder. Your
mail cache, events, backups, configuration and saved credentials are retained.

The ZIP creates no Heed installation/uninstallation registry entries, shortcuts
or file associations and does not run an installer or request elevation.
Security policy can still block executables. Follow your administrator's approved
distribution/signing policy; this format is not a security-policy bypass.

portable-manifest.json identifies the target/version and SHA-256 of both binaries
and this README. Hashes detect mismatches; they are not an authenticity signature.
Builds can optionally sign both executables. Check Windows signature details and
the publisher's trust policy; a development certificate is not a public release
identity. Synthetic validation does not certify real-account use or Windows
Credential Manager recovery.
