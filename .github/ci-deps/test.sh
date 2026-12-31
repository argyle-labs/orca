#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail=0
is() {
  if [ "$2" = "$3" ]; then echo "ok: $1"; else echo "not ok: $1 (got '$2', want '$3')"; fail=1; fi
}
md5=1111111111111111 serde_new=2222222222222222 serde_old=3333333333333333
for profile in debug x86_64-unknown-linux-musl/release; do
  mkdir -p "$work/t/$profile/.fingerprint" "$work/t/$profile/build" "$work/t/$profile/deps"
  for hash in $md5 $serde_new $serde_old; do
    case $hash in "$md5") crate=md-5 lib=md5 ;; *) crate=serde lib=serde ;; esac
    mkdir -p "$work/t/$profile/.fingerprint/$crate-$hash" "$work/t/$profile/build/$crate-$hash"
    : > "$work/t/$profile/deps/lib$lib-$hash.rlib"
    : > "$work/t/$profile/deps/$lib-$hash.d"
  done
done
printf '{"reason":"compiler-artifact","filenames":["/t/debug/deps/libmd5-%s.rlib","/t/debug/deps/libserde-%s.rlib"]}\n' "$md5" "$serde_new" > "$work/units.json"
sh "$here/prune-units.sh" "$work/t" "$work/units.json"
present() { [ -e "$work/t/$1" ] && echo yes || echo no; }
for profile in debug x86_64-unknown-linux-musl/release; do
  is "$profile keeps md-5's rlib" "$(present "$profile/deps/libmd5-$md5.rlib")" yes
  is "$profile keeps md-5's fingerprint" "$(present "$profile/.fingerprint/md-5-$md5")" yes
  is "$profile keeps the current serde" "$(present "$profile/deps/libserde-$serde_new.rlib")" yes
  is "$profile drops the old serde rlib" "$(present "$profile/deps/libserde-$serde_old.rlib")" no
  is "$profile drops the old serde fingerprint" "$(present "$profile/.fingerprint/serde-$serde_old")" no
  is "$profile drops the old serde build dir" "$(present "$profile/build/serde-$serde_old")" no
done
exit "$fail"
