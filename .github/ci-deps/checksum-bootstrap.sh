#!/bin/bash
for a in "$@"; do
  case "$a" in
    -Zchecksum-hash-algorithm*|checksum-hash-algorithm=*) export RUSTC_BOOTSTRAP=1; break ;;
  esac
done
exec "$@"
