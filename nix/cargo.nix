{ writeShellScriptBin
, cargo
, cargoVendorDir
, libghostty-vt
}:

writeShellScriptBin "cargo" ''
  root=$PWD
  while [ "$root" != / ] && [ ! -e "$root/Cargo.lock" ]; do
    root=$(dirname "$root")
  done

  if grep -qs '^name = "cubby"$' "$root/Cargo.toml"; then
    link=$root/.cargo/vendor.toml
    case "''${1:-}" in
      add | remove | update | generate-lockfile) vendored= ;;
      *) vendored=1 ;;
    esac

    if [ -n "$vendored" ] && cmp -s "$root/Cargo.lock" ${../Cargo.lock} && cmp -s "$root/Cargo.toml" ${../Cargo.toml}; then
      export GHOSTTY_VT_LIB=${libghostty-vt.dev}/lib/libghostty-vt.a
      [ "$(readlink "$link")" = ${cargoVendorDir}/config.toml ] || ln -sfn ${cargoVendorDir}/config.toml "$link"
    else
      rm -f "$link"
    fi

    chmod -R u+w "''${CARGO_TARGET_DIR:-$root/target}"/{,*/}{debug,release}/build/zstd-sys{,-*}/{,*/}out/include 2>/dev/null
  fi

  exec ${cargo}/bin/cargo "$@"
''
