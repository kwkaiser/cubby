{ lib
, stdenv
, craneLib
, callPackage
, linkFarm
, pkg-config
, patchelf
, makeDesktopItem
, desktopToDarwinBundle
, zstd
, kache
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
, alsa-lib
, ghostty
, opencode
, gitHash ? "dev"
, compilerCacheDir ? "/nix/var/cache/kache"
}:

let
  manifest = lib.importTOML ../Cargo.toml;

  cargoVendorDir = callPackage ./vendor.nix { inherit craneLib opencode; };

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
    alsa-lib
  ];

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../build.rs
      ../assets
      ../plugins
      ../src
    ];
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
      if ! grep -qF 'GHOSTTY_COMMIT: &str = "${ghostty.rev}"' ${opencode}/packages/desktop/crates/terminal/build_support.rs; then
        echo "the ghostty flake input does not match the commit pinned by opencode's terminal crate:" >&2
        grep -F 'GHOSTTY_COMMIT: &str' ${opencode}/packages/desktop/crates/terminal/build_support.rs >&2
        exit 1
      fi
    '' + lib.optionalString (compilerCacheDir != null) ''
      if [ -w ${compilerCacheDir} ]; then
        export RUSTC_WRAPPER=${kache}/bin/kache
        export KACHE_CACHE_DIR=${compilerCacheDir}
        export KACHE_RUNTIME_DIR=$TMPDIR/kache
      else
        echo "${compilerCacheDir} is not writable by $(id -un); building without the compiler cache" >&2
      fi
    '';
  } // lib.optionalAttrs (compilerCacheDir != null) {
    postBuild = ''
      if [ -n "''${RUSTC_WRAPPER:-}" ]; then
        ${kache}/bin/kache stats || true
        ${kache}/bin/kache daemon stop || true
      fi
    '';
  };

  cargoArtifacts = craneLib.buildDepsOnly (commonArgs // {
    buildPhaseCargoCommand = "cargoWithProfile build --locked";
  });

  buildCache = linkFarm "cubby-build-cache" {
    deps = cargoArtifacts;
    vendor = cargoVendorDir;
    ghostty = libghostty-vt.dev;
  };

  desktopItem = makeDesktopItem {
    name = "cubby";
    desktopName = "Cubby";
    comment = "Desktop client for opencode";
    exec = "cubby";
    icon = "cubby";
    categories = [ "Development" ];
    terminal = false;
    startupNotify = true;
    startupWMClass = "cubby";
  };
in
craneLib.buildPackage (commonArgs // {
  inherit cargoArtifacts;
  env = commonArgs.env // { CUBBY_GIT_HASH = gitHash; };
  disallowedReferences = [ cargoVendorDir ];
  nativeBuildInputs = commonArgs.nativeBuildInputs
    ++ lib.optionals stdenv.hostPlatform.isDarwin [ desktopToDarwinBundle ];
  postInstall = ''
    install -Dm644 ${desktopItem}/share/applications/cubby.desktop $out/share/applications/cubby.desktop
    install -Dm644 assets/icon/icon.png $out/share/icons/hicolor/1024x1024/apps/cubby.png
  '' + lib.optionalString (compilerCacheDir != null) ''
    sed -i 's!/kache/cc-root/[a-z0-9]\{32\}-!/kache/cc-root/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-!g' $out/bin/cubby
  '';
  postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/cubby
  '';
  passthru = { inherit buildCache cargoVendorDir libghostty-vt runtimeLibs; };
  meta = {
    description = "Desktop client for opencode";
    mainProgram = "cubby";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
})
