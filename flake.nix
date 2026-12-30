{
  description = "cubby, a desktop client for opencode";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    ghostty = {
      url = "github:ghostty-org/ghostty/83fb95624b0439ee660c2679b43b38c8b63769cd";
      flake = false;
    };

    opencode = {
      url = "github:anomalyco/opencode/09fb927b6d2ec0baf56c7049d5c442efc4db52d8";
      flake = false;
    };

    hex = {
      url = "github:anomalyco/hex";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.home-manager.follows = "";
    };

    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      ghostty,
      opencode,
      hex,
      crane,
      ...
    }:
    let
      lib = nixpkgs.lib;
      eachSystem = lib.genAttrs [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      nodeModulesHashes.aarch64-darwin = "sha256-TTCOuptIbTZGUMVttpnZPzp4RIXwhHHtOjaY/sBuPKA=";
      gitHash = self.dirtyShortRev or self.shortRev or "dev";
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      packages = eachSystem (
        system: let
          pkgs = pkgsFor system;
          craneLib = crane.mkLib pkgs;
        in {
          cubby = pkgs.callPackage ./nix/cubby.nix { inherit ghostty opencode craneLib gitHash; };
          default = self.packages.${system}.cubby;
        }
        // lib.optionalAttrs (nodeModulesHashes ? ${system}) {
          opencode = pkgs.callPackage ./nix/opencode.nix {
            inherit opencode;
            nodeModulesHash = nodeModulesHashes.${system};
          };
        }
      );

      devShells = eachSystem (
        system:
        let
          pkgs = pkgsFor system;
          inherit (self.packages.${system}.cubby) cargoVendorDir libghostty-vt runtimeLibs;
        in
        {
          default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                (callPackage ./nix/cargo.nix { inherit cargoVendorDir libghostty-vt; })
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

      homeModules.default = {
        imports = [
          hex.homeManagerModules.default
          (import ./nix/hm-module.nix self)
        ];
      };
      homeManagerModules.default = self.homeModules.default;
    };
}
