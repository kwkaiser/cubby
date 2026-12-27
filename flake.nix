{
  description = "wyrda dev shell";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs, ... }:
    let
      lib = nixpkgs.lib;
      eachSystem = lib.genAttrs lib.systems.flakeExposed;
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      devShells = eachSystem (
        system:
        let
          pkgs = pkgsFor system;
          runtimeLibs = with pkgs; [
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
        {
          default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                rustc
                cargo
                rustfmt
                clippy
                pkg-config
                cmake
                clang
                nasm
                zig
                typescript
              ]
              ++ lib.optionals stdenv.hostPlatform.isDarwin [ darwin.cctools ]
              ++ lib.optionals stdenv.hostPlatform.isLinux (runtimeLibs ++ [ mold openssl ]);
            LD_LIBRARY_PATH = lib.optionalString pkgs.stdenv.hostPlatform.isLinux (lib.makeLibraryPath runtimeLibs);
          };
        }
      );

      homeModules.default = import ./nix/hm-module.nix;
      homeManagerModules.default = self.homeModules.default;
    };
}
