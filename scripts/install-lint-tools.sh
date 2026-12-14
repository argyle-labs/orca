#!/usr/bin/env bash
set -euo pipefail

TYPOS_VERSION=1.53.0
TAPLO_VERSION=0.10.0
MACHETE_VERSION=0.9.2
DENY_VERSION=0.22.3
SHELLCHECK_VERSION=0.9.0
YAMLLINT_VERSION=1.38.0
SHELLCHECK_IMAGE=koalaman/shellcheck:v0.9.0@sha256:f35e8987b02760d4e76fc99a68ad5c42cc10bb32f3dd2143a3cf92f1e5446a45
ALL_TOOLS=(typos taplo cargo-machete cargo-deny shellcheck yamllint)

usage() {
  echo "usage: scripts/install-lint-tools.sh [--dest DIR] [--check] [tool...]" >&2
  echo "tools: ${ALL_TOOLS[*]}" >&2
  exit 2
}

dest="$HOME/.local/bin"
check=0
tools=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --dest) dest="${2:?}"; shift 2 ;;
    --check) check=1; shift ;;
    -h | --help) usage ;;
    *) tools+=("$1"); shift ;;
  esac
done
[ "${#tools[@]}" -gt 0 ] || tools=("${ALL_TOOLS[@]}")

if [ "$check" -eq 1 ]; then
  missing=()
  for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
  done
  if [ "${#missing[@]}" -gt 0 ]; then
    echo "missing lint tools: ${missing[*]}" >&2
    echo "install them with: scripts/install-lint-tools.sh ${missing[*]}" >&2
    echo "then make sure $dest is on PATH" >&2
    exit 1
  fi
  exit 0
fi

mkdir -p "$dest"
dest="$(cd "$dest" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

platform="$(uname -s)/$(uname -m)"
case "$platform" in
  Linux/x86_64 | Linux/amd64) platform=linux-x86_64 ;;
  Linux/aarch64 | Linux/arm64) platform=linux-aarch64 ;;
  Darwin/arm64 | Darwin/aarch64) platform=darwin-aarch64 ;;
  Darwin/x86_64) platform=darwin-x86_64 ;;
  *) echo "install-lint-tools: unsupported platform $platform" >&2; exit 1 ;;
esac

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

fetch() {
  local url=$1 want=$2 out=$3 got
  curl -fsSL --retry 5 --retry-all-errors --retry-delay 2 --connect-timeout 20 -o "$out" "$url"
  got="$(sha256 "$out")"
  if [ "$got" != "$want" ]; then
    echo "install-lint-tools: sha256 mismatch for $url: got $got, want $want" >&2
    exit 1
  fi
}

install_typos() {
  local target sum
  case "$platform" in
    linux-x86_64) target=x86_64-unknown-linux-musl sum=e9f7ad767336661a22b4977e929bdb8fef3d3d1ddb630e0cace651058e762681 ;;
    linux-aarch64) target=aarch64-unknown-linux-musl sum=836dc050ba38f728ec8ed35ecb6d47d2959a8a6a9f22003c2dac0e08e605f7e6 ;;
    darwin-aarch64) target=aarch64-apple-darwin sum=a4877e9ec7062dcd4115a65184c31452dbdc59f06e42c81e13a2230710d92717 ;;
    darwin-x86_64) target=x86_64-apple-darwin sum=5324d78ad8e0ee0579e515fdfb473c5730b5c76ebbc3da99832f5c48bd08e3b2 ;;
  esac
  fetch "https://github.com/crate-ci/typos/releases/download/v$TYPOS_VERSION/typos-v$TYPOS_VERSION-$target.tar.gz" "$sum" "$work/typos.tar.gz"
  tar -xzf "$work/typos.tar.gz" -C "$work" ./typos
  install -m 0755 "$work/typos" "$dest/typos"
}

install_taplo() {
  local asset sum
  case "$platform" in
    linux-x86_64) asset=taplo-linux-x86_64 sum=8fe196b894ccf9072f98d4e1013a180306e17d244830b03986ee5e8eabeb6156 ;;
    linux-aarch64) asset=taplo-linux-aarch64 sum=033681d01eec8376c3fd38fa3703c79316f5e14bb013d859943b60a07bccdcc3 ;;
    darwin-aarch64) asset=taplo-darwin-aarch64 sum=713734314c3e71894b9e77513c5349835eefbd52908445a0d73b0c7dc469347d ;;
    darwin-x86_64) asset=taplo-darwin-x86_64 sum=898122cde3a0b1cd1cbc2d52d3624f23338218c91b5ddb71518236a4c2c10ef2 ;;
  esac
  fetch "https://github.com/tamasfe/taplo/releases/download/$TAPLO_VERSION/$asset.gz" "$sum" "$work/taplo.gz"
  gunzip -c "$work/taplo.gz" >"$work/taplo"
  install -m 0755 "$work/taplo" "$dest/taplo"
}

install_cargo_machete() {
  local target sum dir
  case "$platform" in
    linux-x86_64) target=x86_64-unknown-linux-musl sum=48200087f54c55aabcd4db4af1e25742b49846c02a1b1bfa134711945b35b2e9 ;;
    linux-aarch64) target=aarch64-unknown-linux-gnu sum=6f96c3e6026a5bdd241b6ae600c6fb86c9197c6e189a894f91371baa01fd10f5 ;;
    darwin-aarch64) target=aarch64-apple-darwin sum=63e28fee386d82d33f2d12406c857f98e2d4697f3f7df7f71f34dff07fca0fde ;;
    darwin-x86_64) target=x86_64-apple-darwin sum=3e8cb936c9b820f84d047a2b5be8b229b2be67bf2467014885376a6faffdcac3 ;;
  esac
  dir="cargo-machete-v$MACHETE_VERSION-$target"
  fetch "https://github.com/bnjbvr/cargo-machete/releases/download/v$MACHETE_VERSION/$dir.tar.gz" "$sum" "$work/machete.tar.gz"
  tar -xzf "$work/machete.tar.gz" -C "$work" "$dir/cargo-machete"
  install -m 0755 "$work/$dir/cargo-machete" "$dest/cargo-machete"
}

install_cargo_deny() {
  local target sum dir
  case "$platform" in
    linux-x86_64) target=x86_64-unknown-linux-musl sum=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c ;;
    linux-aarch64) target=aarch64-unknown-linux-musl sum=7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d ;;
    darwin-aarch64) target=aarch64-apple-darwin sum=be9bf38764d7b87998a27cd1897e507161bd6ac18fca12609cb292b6853ba4c9 ;;
    darwin-x86_64)
      cargo install --locked --root "$work/deny" cargo-deny --version "=$DENY_VERSION"
      install -m 0755 "$work/deny/bin/cargo-deny" "$dest/cargo-deny"
      return
      ;;
  esac
  dir="cargo-deny-$DENY_VERSION-$target"
  fetch "https://github.com/EmbarkStudios/cargo-deny/releases/download/$DENY_VERSION/$dir.tar.gz" "$sum" "$work/deny.tar.gz"
  tar -xzf "$work/deny.tar.gz" -C "$work" "$dir/cargo-deny"
  install -m 0755 "$work/$dir/cargo-deny" "$dest/cargo-deny"
}

install_shellcheck() {
  local asset sum
  case "$platform" in
    linux-x86_64) asset=linux.x86_64 sum=700324c6dd0ebea0117591c6cc9d7350d9c7c5c287acbad7630fa17b1d4d9e2f ;;
    linux-aarch64) asset=linux.aarch64 sum=179c579ef3481317d130adebede74a34dbbc2df961a70916dd4039ebf0735fae ;;
    darwin-x86_64) asset=darwin.x86_64 sum=7d3730694707605d6e60cec4efcb79a0632d61babc035aa16cda1b897536acf5 ;;
    darwin-aarch64)
      docker pull --quiet "$SHELLCHECK_IMAGE" >/dev/null
      printf "#!/bin/sh\nexec docker run --rm -i -v \"\$PWD:\$PWD\" -w \"\$PWD\" %s \"\$@\"\n" "$SHELLCHECK_IMAGE" >"$work/shellcheck"
      install -m 0755 "$work/shellcheck" "$dest/shellcheck"
      return
      ;;
  esac
  fetch "https://github.com/koalaman/shellcheck/releases/download/v$SHELLCHECK_VERSION/shellcheck-v$SHELLCHECK_VERSION.$asset.tar.xz" "$sum" "$work/shellcheck.tar.xz"
  tar -xJf "$work/shellcheck.tar.xz" -C "$work" "shellcheck-v$SHELLCHECK_VERSION/shellcheck"
  install -m 0755 "$work/shellcheck-v$SHELLCHECK_VERSION/shellcheck" "$dest/shellcheck"
}

install_yamllint() {
  local lib="$dest/.yamllint-lib" pypi=https://files.pythonhosted.org/packages
  rm -rf "$lib"
  mkdir -p "$lib"
  fetch "$pypi/05/92/aed08e68de6e6a3d7c2328ce7388072cd6affc26e2917197430b646aed02/yamllint-$YAMLLINT_VERSION-py3-none-any.whl" \
    fc394a5b3be980a4062607b8fdddc0843f4fa394152b6da21722f5d59013c220 "$work/yamllint.whl"
  fetch "$pypi/f1/d9/7fb5aa316bc299258e68c73ba3bddbc499654a07f151cba08f6153988714/pathspec-1.1.1-py3-none-any.whl" \
    a00ce642f577bf7f473932318056212bc4f8bfdf53128c78bbd5af0b9b20b189 "$work/pathspec.whl"
  fetch "$pypi/76/b8/c0b780928e2fb1c87e9e375818c6f121da2398b071012d1747be300b83f4/pyyaml-6.0.4.tar.gz" \
    e24bf71af8a432d7808fabff134d38dfe16d3cbb41f2873bb4b1e42422de0a1a "$work/pyyaml.tar.gz"
  python3 -m zipfile -e "$work/yamllint.whl" "$lib"
  python3 -m zipfile -e "$work/pathspec.whl" "$lib"
  tar -xzf "$work/pyyaml.tar.gz" -C "$work" pyyaml-6.0.4/lib/yaml
  cp -R "$work/pyyaml-6.0.4/lib/yaml" "$lib/yaml"
  printf '#!/bin/sh\nPYTHONPATH="%s" exec python3 -m yamllint "$@"\n' "$lib" >"$work/yamllint"
  install -m 0755 "$work/yamllint" "$dest/yamllint"
}

for tool in "${tools[@]}"; do
  case "$tool" in
    typos) install_typos ;;
    taplo) install_taplo ;;
    cargo-machete) install_cargo_machete ;;
    cargo-deny) install_cargo_deny ;;
    shellcheck) install_shellcheck ;;
    yamllint) install_yamllint ;;
    *) usage ;;
  esac
  echo "installed $tool into $dest"
done

case ":$PATH:" in
  *":$dest:"*) ;;
  *) echo "add $dest to PATH" >&2 ;;
esac
