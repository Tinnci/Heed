#!/usr/bin/env bash
set -euo pipefail

if ! command -v dovecot >/dev/null 2>&1; then
  echo 'Install dovecot-imapd before running this local test server.' >&2
  exit 1
fi
if [[ $(dovecot --version) != 2.4.* ]]; then
  echo 'This test configuration expects Dovecot 2.4.' >&2
  exit 1
fi

HEED_PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HEED_TEST_DIR="$HEED_PROJECT_DIR/.cache/dovecot"
HEED_TEST_CONFIG="$HEED_TEST_DIR/dovecot.conf"
mkdir -p "$HEED_TEST_DIR/Maildir/cur" "$HEED_TEST_DIR/Maildir/new" \
  "$HEED_TEST_DIR/Maildir/tmp" "$HEED_TEST_DIR/run"
umask 077
cat > "$HEED_TEST_CONFIG" <<EOF
dovecot_config_version = 2.4.0
dovecot_storage_version = 2.4.0
protocols = imap
listen = 127.0.0.1
base_dir = $HEED_TEST_DIR/run
ssl = no
auth_allow_cleartext = yes
mail_driver = maildir
mail_path = $HEED_TEST_DIR/Maildir
passdb static {
  password = {PLAIN}heed-test-password
}
userdb static {
  fields {
    uid = $(id -u)
    gid = $(id -g)
    home = $HEED_TEST_DIR
  }
}
service imap-login {
  inet_listener imap {
    port = 3144
  }
  inet_listener imaps {
    port = 0
  }
}
EOF
doveconf -c "$HEED_TEST_CONFIG" -n >/dev/null
if [[ $EUID -eq 0 ]]; then
  exec dovecot -F -c "$HEED_TEST_CONFIG"
fi
exec sudo dovecot -F -c "$HEED_TEST_CONFIG"
