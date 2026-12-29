{ lib
, craneLib
, fetchFromGitHub
, opencode
}:

let
  manifest = lib.importTOML ../Cargo.toml;
  lock = lib.importTOML ../Cargo.lock;

  gitPackage = name:
    lib.findFirst (p: p.name == name) (throw "missing Cargo.lock package ${name}") lock.package;
  lockedRev = name: lib.last (lib.splitString "#" (gitPackage name).source);

  opencodeRev = manifest.dependencies.opencode-kit.rev;

  repos = {
    opencode-kit = {
      src = opencode;
      hash = opencode.narHash;
      workspace = "packages/desktop";
    };
    rune = rec {
      hash = "sha256-keD2dXX0P1pr00S3WdPMxBvLT4vwOLvZ870Vz3A1Wzs=";
      workspace = ".";
      src = fetchFromGitHub {
        owner = "anomalyco";
        repo = "rune";
        rev = lockedRev "rune";
        inherit hash;
      };
    };
    psychoscript = rec {
      hash = "sha256-uTNGxrulqKNyjryYfWK0Aqg3l8W+ufcFyt++iOaTYrM=";
      workspace = "rust";
      src = fetchFromGitHub {
        owner = "anomalyco";
        repo = "psychoscript";
        rev = lockedRev "psychoscript";
        inherit hash;
      };
    };
  };

  repoFor = ps:
    lib.findFirst (name: lib.any (p: p.name == name) ps)
      (throw "nix/vendor.nix has no source for ${(lib.head ps).source}")
      (lib.attrNames repos);

  patchOpencode = ''
    chmod -R u+w $out
    desktop=${opencode}/packages/desktop

    cp -r $desktop/apps/desktop/assets $out/opencode-ui-0.0.1/assets
    cp $desktop/crates/opencode-kit/src/json/packed.rs $out/opencode-ui-0.0.1/packed.rs
    substituteInPlace $out/opencode-ui-0.0.1/build.rs --replace-fail '../../apps/desktop/assets' 'assets'
    substituteInPlace $out/opencode-ui-0.0.1/build_themes.rs --replace-fail '../opencode-kit/src/json/packed.rs' 'packed.rs'

    cp -r $desktop/apps/desktop/assets/sounds $out/opencode-platform-0.0.1/sounds
    substituteInPlace $out/opencode-platform-0.0.1/build.rs --replace-fail '../../apps/desktop/assets/sounds' 'sounds'

    cp -r $desktop/plugins $out/opencode-plugin-spec-1.0.0/plugins
    substituteInPlace $out/opencode-plugin-spec-1.0.0/src/lib.rs --replace-fail '../../../plugins/' '../plugins/'
  '';
in
assert lib.assertMsg (opencode.rev == opencodeRev)
  "the opencode flake input (${opencode.rev}) does not match the revision pinned in Cargo.toml (${opencodeRev})";
craneLib.vendorCargoDeps {
  cargoLock = ../Cargo.lock;
  outputHashes = lib.mapAttrs' (name: repo: lib.nameValuePair (gitPackage name).source repo.hash) repos;
  overrideVendorGitCheckout = ps: drv:
    let
      name = repoFor ps;
      repo = repos.${name};
    in
    drv.overrideAttrs {
      inherit (repo) src;
      locked = lib.concatMapStringsSep "\n" (p: "${p.name}-${p.version}") ps;
      passAsFile = [ "locked" ];
      installPhase = ''
        runHook preInstall

        mkdir -p $out
        cd ${repo.workspace}
        cargo metadata --format-version 1 --no-deps \
          | jq -r '.packages[] | "\(.name)-\(.version)\t\(.manifest_path)"' \
          | awk -F '\t' 'NR == FNR { want[$1]; next } $1 in want' $lockedPath - > crates.tsv

        if [ "$(wc -l < crates.tsv)" -ne ${toString (lib.length ps)} ]; then
          echo "expected ${toString (lib.length ps)} locked crates, found:" >&2
          cat crates.tsv >&2
          exit 1
        fi

        vendorCrate() {
          set -euo pipefail
          local dest="$out/$1"
          cp -rL "$(dirname "$2")" "$dest"
          chmod -R u+w "$dest"
          crane-resolve-workspace-inheritance "$2" > "$dest/Cargo.toml"
          echo '{"files":{}, "package":null}' > "$dest/.cargo-checksum.json"
        }
        export -f vendorCrate
        tr '\t\n' '\0\0' < crates.tsv | xargs -0 -n 2 -P "$NIX_BUILD_CORES" bash -c 'vendorCrate "$@"' vendorCrate

        ${lib.optionalString (name == "opencode-kit") patchOpencode}
        runHook postInstall
      '';
    };
}
