#!/usr/bin/env bash
set -euo pipefail

root=$(git rev-parse --show-toplevel)
cache=${CUBBY_UPSTREAM:-${XDG_CACHE_HOME:-$HOME/.cache}/cubby/upstream}
oc=$cache/opencode
rune=$cache/rune
desktop=packages/desktop
ctx=plugins/context
fonts=assets/fonts

die() { echo "error: $*" >&2; exit 1; }
pin() { sed -nE "s|.*anomalyco/$1\", rev = \"([0-9a-f]{40})\".*|\1|p" "$root/Cargo.toml" | sort -u; }
rune_at() { git -C "$oc" show "$1:$desktop/Cargo.toml" | sed -nE 's|^rune = .*anomalyco/rune", rev = "([0-9a-f]{40})".*|\1|p'; }

resolve() {
  [ -d "$oc" ] && [ -d "$rune" ] || die "run '$0 fetch' first"
  old_oc=$(pin opencode)
  old_rune=$(pin rune)
  [ "$(echo "$old_oc" | wc -w)" -eq 1 ] && [ "$(echo "$old_rune" | wc -w)" -eq 1 ] || die "Cargo.toml must pin exactly one opencode and one rune revision"
  new_oc=$(git -C "$oc" rev-parse --verify "${1:-origin/HEAD}^{commit}")
  new_rune=$(rune_at "$new_oc")
  [ -n "$new_rune" ] || die "no rune revision in $desktop/Cargo.toml at $new_oc"
  git -C "$oc" merge-base --is-ancestor "$old_oc" "$new_oc" || die "$new_oc does not descend from the current pin $old_oc"
  git -C "$rune" cat-file -e "$new_rune^{commit}" 2>/dev/null || git -C "$rune" fetch -q origin "$new_rune"
}

clone() {
  if [ -d "$cache/$1/.git" ]; then
    git -C "$cache/$1" fetch -q --prune origin
    git -C "$cache/$1" remote set-head origin --auto >/dev/null
  else
    git clone -q --filter=blob:none --no-checkout "https://github.com/anomalyco/$1" "$cache/$1"
  fi
}

crate_dirs() {
  local repo=$1 name=$2 rev=$3
  awk -v src="anomalyco/$name?" '/^name = /{n=$3} /^source = /{if (index($0, src)) print n}' "$root/Cargo.lock" | tr -d '"' | sort -u >"$tmp/used"
  git -C "$repo" grep -E '^name = "' "$rev" -- '*Cargo.toml' |
    sed -nE 's|^[^:]*:(.*)/Cargo.toml:name = "(.*)"$|\2 \1|p' | sort -u >"$tmp/all"
  join "$tmp/used" "$tmp/all" | cut -d' ' -f2 | sort -u
}

section() { printf '\n## %s\n\n' "$1"; }
log() { git -C "$1" log --no-merges --format='%h %s' "$2..$3" -- "${@:4}"; }

cmd_fetch() {
  mkdir -p "$cache"
  clone opencode &
  local a=$!
  clone rune &
  local b=$!
  wait "$a" && wait "$b"
  resolve "${1:-}"
  git -C "$oc" sparse-checkout set "$desktop"
  git -C "$oc" checkout -q --detach "$new_oc"
  git -C "$rune" checkout -q --detach "$new_rune"
  echo "opencode $oc @ $new_oc"
  echo "rune     $rune @ $new_rune"
}

cmd_report() {
  resolve "${1:-}"
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  local oc_dirs rune_dirs
  oc_dirs=$(crate_dirs "$oc" opencode "$new_oc")
  rune_dirs=$(crate_dirs "$rune" rune "$new_rune")

  echo "opencode $old_oc -> $new_oc"
  echo "rune     $old_rune -> $new_rune"

  section "linked: opencode crates in cubby's lockfile"
  log "$oc" "$old_oc" "$new_oc" $oc_dirs | tee "$tmp/linked"
  section "host only: apps/desktop, not in linked crates"
  log "$oc" "$old_oc" "$new_oc" "$desktop/apps/desktop" | grep -vxFf "$tmp/linked" | tee "$tmp/host" || true
  section "unlinked: everything else under $desktop"
  cat "$tmp/linked" "$tmp/host" >"$tmp/seen"
  log "$oc" "$old_oc" "$new_oc" "$desktop" | grep -vxFf "$tmp/seen" || true
  section "rune crates in cubby's lockfile"
  log "$rune" "$old_rune" "$new_rune" $rune_dirs

  section "changed files that define host traits"
  git -C "$oc" grep -lE '^pub trait (App[A-Za-z]+|[A-Za-z]+Host)([^A-Za-z]|$)' "$new_oc" -- $oc_dirs | cut -d: -f2 >"$tmp/traits"
  [ -s "$tmp/traits" ] || die "found no host traits, the pattern needs updating"
  git -C "$oc" diff --stat "$old_oc" "$new_oc" -- $(cat "$tmp/traits")
  section "changed plugin contract, vendored files, manifests"
  git -C "$oc" diff --stat "$old_oc" "$new_oc" -- "$desktop/plugins/opencode.d.ts" "$desktop/plugins/types" "$desktop/$ctx" ":!$desktop/$ctx/locales" "$desktop/$ctx/locales/en.json" "$desktop/apps/desktop/$fonts" "$desktop/Cargo.toml" "$desktop/rust-toolchain.toml"
}

merge_context() {
  local base=$tmp/base theirs=$tmp/theirs f rc
  for f in $( (git -C "$oc" ls-tree -r --name-only "$old_oc" "$desktop/$ctx"; git -C "$oc" ls-tree -r --name-only "$new_oc" "$desktop/$ctx") | sort -u); do
    f=${f#"$desktop/$ctx/"}
    case $f in locales/en.json) ;; locales/*) continue ;; esac
    git -C "$oc" show "$old_oc:$desktop/$ctx/$f" >"$base" 2>/dev/null || : >"$base"
    if ! git -C "$oc" show "$new_oc:$desktop/$ctx/$f" >"$theirs" 2>/dev/null; then
      [ ! -e "$root/$ctx/$f" ] || echo "removed upstream, decide by hand: $ctx/$f"
      continue
    fi
    cmp -s "$base" "$theirs" && continue
    if [ ! -e "$root/$ctx/$f" ]; then
      mkdir -p "$(dirname "$root/$ctx/$f")"
      cp "$theirs" "$root/$ctx/$f"
      echo "added, register in src/plugins/mod.rs: $ctx/$f"
      continue
    fi
    rc=0
    git merge-file -L cubby -L "opencode@${old_oc:0:9}" -L "opencode@${new_oc:0:9}" "$root/$ctx/$f" "$base" "$theirs" || rc=$?
    if [ "$rc" -eq 0 ]; then echo "merged: $ctx/$f"; else echo "CONFLICT: $ctx/$f"; fi
  done
}

cmd_bump() {
  resolve "${1:-}"
  [ -z "$(git -C "$root" status --porcelain -- Cargo.toml Cargo.lock DEVELOPMENT.md flake.nix flake.lock "$ctx" "$fonts")" ] || die "commit or discard changes to the pinned files first"
  if [ "$old_oc" = "$new_oc" ]; then echo "already at $new_oc"; return; fi
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT

  local f
  for f in Cargo.toml DEVELOPMENT.md flake.nix; do
    sed -e "s/$old_oc/$new_oc/g" -e "s/$old_rune/$new_rune/g" "$root/$f" >"$tmp/pins"
    cat "$tmp/pins" >"$root/$f"
  done
  git -C "$oc" show "$new_oc:$desktop/Cargo.lock" >"$root/Cargo.lock"
  for f in "$root/$fonts"/*; do
    git -C "$oc" show "$new_oc:$desktop/apps/desktop/$fonts/$(basename "$f")" >"$tmp/font" 2>/dev/null || { echo "font missing upstream: $(basename "$f")"; continue; }
    cmp -s "$tmp/font" "$f" || { cat "$tmp/font" >"$f"; echo "updated: $fonts/$(basename "$f")"; }
  done
  merge_context
  (cd "$root" && cargo metadata --format-version 1 >/dev/null)
  nix flake lock "$root"
  echo "update nodeModulesHashes in flake.nix: build .#opencode and check the hash it reports"
  echo "opencode $old_oc -> $new_oc"
  echo "rune     $old_rune -> $new_rune"
}

cmd_snap() {
  local out=${1:?usage: $0 snap OUT_DIR} scene
  mkdir -p "$out"
  for scene in $("$root/target/debug/cubby" --list-scenes); do
    RUNE_PERF_WARN=0 "$root/target/debug/cubby" --scene "$scene" --snap "$out/$scene.png" --tree "$out/$scene.json" --at 1 --settle >"$out/$scene.log" 2>&1 || { cat "$out/$scene.log"; die "scene $scene failed"; }
    echo "$out/$scene.png"
  done
}

case ${1:-} in
  fetch | report | bump | snap) cmd=$1; shift; "cmd_$cmd" "$@" ;;
  *) die "usage: $0 fetch [REF] | report [REF] | bump [REF] | snap OUT_DIR" ;;
esac
