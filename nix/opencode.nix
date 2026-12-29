{ lib
, callPackage
, opencode
, nodeModulesHash
}:

let
  rev = (lib.importTOML ../Cargo.toml).dependencies.opencode-kit.rev;
in
assert lib.assertMsg (opencode.rev == rev)
  "the opencode flake input (${opencode.rev}) does not match the revision pinned in Cargo.toml (${rev})";
callPackage "${opencode}/nix/opencode.nix" {
  node_modules = callPackage "${opencode}/nix/node_modules.nix" {
    rev = opencode.shortRev;
    hash = nodeModulesHash;
  };
}
