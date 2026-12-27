{ lib
, stdenv
, rustPlatform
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

  opencodeRev = manifest.dependencies.opencode-kit.rev;
  opencodeHash = "sha256-YbVroNn2JjViBLK3OhSDLMbxVVrfYsCA44gtLgtl5Co=";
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
in
rustPlatform.buildRustPackage {
  pname = manifest.package.name;
  inherit (manifest.package) version;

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

  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes = {
      "opencode-kit-0.0.1" = opencodeHash;
      "psychoscript-0.9.0" = "sha256-uTNGxrulqKNyjryYfWK0Aqg3l8W+ufcFyt++iOaTYrM=";
      "rune-0.0.1" = "sha256-uohehumJeJS1fUV3nCdQYwJjmxa/8ZgfVw/RaGyNfJ0=";
    };
  };

  nativeBuildInputs = [ pkg-config ] ++ lib.optionals stdenv.hostPlatform.isLinux [ patchelf ];
  buildInputs = [ zstd ] ++ runtimeLibs;

  env.GHOSTTY_VT_LIB = "${libghostty-vt.dev}/lib/libghostty-vt.a";

  prePatch = ''
    ln -s ${opencodeSrc}/packages/desktop/{apps,plugins} "$(dirname "$cargoDepsCopy")/"
    mkdir "$cargoDepsCopy/opencode-kit"
    ln -s ../opencode-kit-0.0.1/src "$cargoDepsCopy/opencode-kit/src"

    if ! grep -qF 'GHOSTTY_COMMIT: &str = "${ghostty.rev}"' "$cargoDepsCopy"/terminal-*/build_support.rs; then
      echo "the ghostty flake input does not match the commit pinned by opencode's terminal crate:" >&2
      grep -F 'GHOSTTY_COMMIT: &str' "$cargoDepsCopy"/terminal-*/build_support.rs >&2
      exit 1
    fi
  '';

  doCheck = false;

  postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/wyrda
  '';

  passthru = { inherit libghostty-vt runtimeLibs; };

  meta = {
    description = "Desktop client for opencode";
    mainProgram = "wyrda";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}
