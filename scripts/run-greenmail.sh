#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE_DIR="$PROJECT_DIR/.cache"
GREENMAIL_JAR="$CACHE_DIR/greenmail-standalone-2.1.14.jar"
GREENMAIL_SHA256="0381392f3a44e4d8ae78051778440f58820d01acaf5757c3f43649deda8c1d23"

mkdir -p "$CACHE_DIR"
if [[ ! -f "$GREENMAIL_JAR" ]]; then
  curl --fail --location --silent --show-error \
    'https://repo.maven.apache.org/maven2/com/icegreen/greenmail-standalone/2.1.14/greenmail-standalone-2.1.14.jar' \
    --output "$GREENMAIL_JAR.part"
  mv "$GREENMAIL_JAR.part" "$GREENMAIL_JAR"
fi
printf '%s  %s\n' "$GREENMAIL_SHA256" "$GREENMAIL_JAR" | sha256sum --check --status

exec java \
  -Dgreenmail.setup.test.all \
  -Dgreenmail.hostname=127.0.0.1 \
  -Dgreenmail.users=heed:heed-test-password@localhost \
  -jar "$GREENMAIL_JAR"
