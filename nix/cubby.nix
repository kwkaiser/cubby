{ lib
, stdenv
, craneLib
, callPackage
, fetchgit
, pkg-config
, patchelf
, zstd
, wayland
, libxkbcommon
, vulkan-loader
, libGL
, libx11
, libxcursor
, libxi
, libxrandr
, libxcb
, fontconfig
, freetype
, dbus
, udev
, ghostty
}:

let
  manifest = lib.importTOML ../Cargo.toml;
  lock = builtins.fromTOML (builtins.readFile ../Cargo.lock);

  gitSource = name:
    (lib.findFirst (p: p.name == name) (throw "missing Cargo.lock package ${name}") lock.package).source;

  opencodeRev = manifest.dependencies.opencode-kit.rev;
  opencodeHash = "sha256-5qCkGE3la6NDL5spaHBGS47Ge/L0E3r0Ze8CumC6Ja4=";
  opencodeSrc = fetchgit {
    url = manifest.dependencies.opencode-kit.git;
    rev = opencodeRev;
    sha256 = opencodeHash;
  };

  libghostty-vt = callPackage "${ghostty}/nix/libghostty-vt.nix" {
    revision = ghostty.shortRev;
    optimize = "ReleaseFast";
  };

  runtimeLibs = lib.optionals stdenv.hostPlatform.isLinux [
    wayland
    libxkbcommon
    vulkan-loader
    libGL
    libx11
    libxcursor
    libxi
    libxrandr
    libxcb
    fontconfig
    freetype
    dbus
    udev
  ];

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../assets
      ../plugins
      ../src
    ];
  };

  cargoVendorDir = craneLib.vendorCargoDeps {
    cargoLock = ../Cargo.lock;
    outputHashes = {
      "${gitSource "opencode-kit"}" = opencodeHash;
      "${gitSource "psychoscript"}" = "sha256-uTNGxrulqKNyjryYfWK0Aqg3l8W+ufcFyt++iOaTYrM=";
      "${gitSource "rune"}" = "sha256-keD2dXX0P1pr00S3WdPMxBvLT4vwOLvZ870Vz3A1Wzs=";
    };
    overrideVendorGitCheckout = ps: drv:
      drv.overrideAttrs (old: {
        preInstall = (old.preInstall or "") + ''
          find . -name Cargo.toml.orig -delete
        '';
        postInstall =
          (old.postInstall or "")
          + lib.optionalString (lib.any (p: p.name == "opencode-kit") ps) ''
            chmod -R u+w $out
            ln -s ${opencodeSrc}/packages/desktop/apps/desktop/assets $out/opencode-ui-0.0.1/assets
            ln -s ${opencodeSrc}/packages/desktop/crates/opencode-kit/src/json/packed.rs $out/opencode-ui-0.0.1/packed.rs
            substituteInPlace $out/opencode-ui-0.0.1/build.rs --replace-fail '../../apps/desktop/assets' 'assets'
            substituteInPlace $out/opencode-ui-0.0.1/build_themes.rs --replace-fail '../opencode-kit/src/json/packed.rs' 'packed.rs'

            ln -s ${opencodeSrc}/packages/desktop/apps/desktop/assets/sounds $out/opencode-platform-0.0.1/sounds
            substituteInPlace $out/opencode-platform-0.0.1/build.rs --replace-fail '../../apps/desktop/assets/sounds' 'sounds'

            ln -s ${opencodeSrc}/packages/desktop/plugins $out/opencode-plugin-spec-1.0.0/plugins
            substituteInPlace $out/opencode-plugin-spec-1.0.0/src/lib.rs --replace-fail '../../../plugins/' '../plugins/'
          '';
      });
  };

  commonArgs = {
    pname = manifest.package.name;
    inherit (manifest.package) version;
    inherit src;
    strictDeps = true;
    nativeBuildInputs = [ pkg-config ] ++ lib.optionals stdenv.hostPlatform.isLinux [ patchelf ];
    buildInputs = [ zstd ] ++ runtimeLibs;
    env.GHOSTTY_VT_LIB = "${libghostty-vt.dev}/lib/libghostty-vt.a";
    doCheck = false;
    inherit cargoVendorDir;
    preBuild = ''
      if ! grep -qF 'GHOSTTY_COMMIT: &str = "${ghostty.rev}"' ${opencodeSrc}/packages/desktop/crates/terminal/build_support.rs; then
        echo "the ghostty flake input does not match the commit pinned by opencode's terminal crate:" >&2
        grep -F 'GHOSTTY_COMMIT: &str' ${opencodeSrc}/packages/desktop/crates/terminal/build_support.rs >&2
        exit 1
      fi
    '';
  };

  cargoArtifacts = craneLib.buildDepsOnly (commonArgs // {
    buildPhaseCargoCommand = "cargoWithProfile build --locked";
  });
in
craneLib.buildPackage (commonArgs // {
  inherit cargoArtifacts;
  postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/cubby
  '';
  passthru = { inherit libghostty-vt runtimeLibs; };
  meta = {
    description = "Desktop client for opencode";
    mainProgram = "cubby";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
})
