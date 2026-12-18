#!/bin/sh
# Reproducible local-only helper; no JAR is committed and cargo never downloads it.
set -eu
DESTINATION=${1:-"${XDG_CACHE_HOME:-$HOME/.cache}/identitybench/v6"}
mkdir -p "$DESTINATION"
JAR="$DESTINATION/h2-2.3.232.jar"
if [ ! -f "$JAR" ]; then
  curl --fail --silent --show-error --location \
    https://repo.maven.apache.org/maven2/com/h2database/h2/2.3.232/h2-2.3.232.jar \
    --output "$JAR.partial"
  mv "$JAR.partial" "$JAR"
fi
DIGEST=$(shasum -a 256 "$JAR" | cut -d ' ' -f 1)
if [ "$DIGEST" != '8dae62d22db8982c3dcb3826edb9c727c5d302063a67eef7d63d82de401f07d3' ]; then
  echo 'Pinned H2 checksum mismatch' >&2
  exit 1
fi
printf '%s\n' "$JAR"
