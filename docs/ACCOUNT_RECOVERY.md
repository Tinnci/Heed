# Recover an existing account's credentials

If Heed has an account configured but its system credential entry is missing,
locked, revoked, or has an outdated password, open **工具与外观** in the top bar and choose **更新登录密码**.
The action is available for an existing account both online and offline. Enter
the account password or application-specific password, then choose **保存并重新连接**.

The native host determines the credential identity from the current profile;
the UI cannot submit another account ID to this command. The password is saved
using the same system credential service as initial setup. No password is written
to `imap.json`, SQLite, or event logs; cached messages and configuration remain
unchanged. Empty/overlong secrets and profiles without an account are rejected.

On successful save the app relaunches and obtains the credential through its normal
startup path. If relaunch fails, the dialog tells you to close and reopen Heed.
A save failure leaves the app open and reports the error; the input is cleared on
save completion/failure and on dialog close. Cancel is disabled during a save.
Saving credentials does not itself prove server authentication succeeded: check
sync status after restart. A locked/unavailable credential manager must be unlocked
or restored before retrying. This flow does not add OAuth or edit server settings.

Development overrides: startup still gives `HEED_IMAP_PASSWORD` precedence over
the system credential store. Launch without that variable when validating this
recovery path; also use the intended `HEED_IMAP_CONFIG` or normal profile config.

## Initial setup: saved account, failed relaunch

Initial setup now distinguishes account-save failure from app-relaunch failure.
After native `configure_account` acknowledges success, the form clears the password,
locks its account fields, and changes the submit action to **重新启动**. If relaunch
fails, the status explicitly says the account is already saved. Clicking the button
again retries only relaunch; it does not call `configure_account` a second time.
You can also close and reopen Heed manually. Disabled saved fields prevent required
password validation from blocking a restart-only retry.

A save error clears the password, keeps account fields editable, and does not
attempt relaunch. Duplicate submissions while saving/restarting are ignored.
`npm test` covers successful ordering, both failure stages, and concurrent submits.
This is frontend state-machine evidence, not a packaged-process relaunch test.
If the native save succeeds but its acknowledgement is lost, this flow cannot yet
infer that success; close/reopen to let startup read the saved profile.

## Acceptance

Use a disposable profile and owned test credential to check missing/wrong credentials, save failures, relaunch and subsequent authentication. Helper/unit tests do not prove packaged native behavior. [Windows evidence](WINDOWS_VALIDATION.md) and [Linux packages](PACKAGE_VALIDATION.md) identify historical runs; locked-store and current-build platform acceptance remain separate.

## Historical evidence

Earlier run details, failures and build-specific acceptance are preserved in the [Markdown archive](archive/README.md) under `docs/ACCOUNT_RECOVERY.md`. Those results do not certify the current source. See [current verification](CORE_REFACTOR_PROGRESS.md) for the implementation baseline and remaining platform/scale limits.
