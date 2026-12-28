self:
{ config, lib, pkgs, ... }:

let
  cfg = config.programs.wyrda;
  toml = pkgs.formats.toml { };

  binding = lib.types.either lib.types.str (lib.types.listOf lib.types.str);

  scopes = {
    global = "Keys that work everywhere, including the leader itself.";
    leader = "Keys pressed after the leader. Space-separated specs are sequences, e.g. \"b t\".";
    nav = "Keys in the sidebar's navigation mode.";
    dialog = "Keys shared by dialogs and lists: moving, confirming, closing.";
    picker = "Keys in the tag and workspace pickers.";
    filter = "Keys in the sidebar tag filter.";
  };

  scopeOption =
    _: description:
    lib.mkOption {
      type = lib.types.attrsOf binding;
      default = { };
      inherit description;
    };

  keys = lib.filterAttrs (_: v: v != { }) cfg.keys;
  settings = lib.recursiveUpdate cfg.settings (lib.optionalAttrs (keys != { }) { inherit keys; });
in
{
  imports = [ ./dictation.nix ];

  options.programs.wyrda = {
    enable = lib.mkEnableOption "wyrda, a desktop client for opencode";

    package = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.wyrda;
      defaultText = lib.literalExpression "wyrda.packages.\${pkgs.stdenv.hostPlatform.system}.wyrda";
      description = "The wyrda package to install; null only writes configuration.";
    };

    settings = lib.mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''
        {
          leader_timeout = 2.0;
          remove = "delete";
          sidebar_width = 300;
        }
      '';
      description = ''
        Written to {file}`$XDG_CONFIG_HOME/wyrda/config.toml`. See the
        Configuration section of wyrda's DEVELOPMENT.md for the fields.
      '';
    };

    keys = lib.mkOption {
      type = lib.types.submodule { options = lib.mapAttrs scopeOption scopes; };
      default = { };
      example = lib.literalExpression ''
        {
          global.leader = "ctrl+b";
          leader.sidebar = "e";
          leader.tag-filter = "f";
          nav.down = [ "j" "down" "ctrl+n" ];
          dialog.close = [ "escape" "ctrl+c" ];
        }
      '';
      description = ''
        Keybindings, by section and action id. Each value is a key spec or a
        list of alternatives; specs use Rune's chord syntax ("ctrl+a",
        "mod+shift+r", "escape", "J" for shift+j). "none" or [ ] unbinds an
        action, and actions left out keep their defaults. Run
        `wyrda --print-keys` to list every action with its default keys.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = lib.optional (cfg.package != null) cfg.package;

    xdg.configFile."wyrda/config.toml" = lib.mkIf (settings != { }) {
      source = toml.generate "wyrda-config.toml" settings;
    };
  };
}
