self:
{ config, lib, pkgs, ... }:

let
  cfg = config.programs.cubby;
  toml = pkgs.formats.toml { };
  json = pkgs.formats.json { };
  packages = self.packages.${pkgs.stdenv.hostPlatform.system};

  binding = lib.types.either lib.types.str (lib.types.listOf lib.types.str);

  scopes = {
    global = "Keys that work everywhere, including the leader itself.";
    leader = "Keys pressed after the leader. Space-separated specs are sequences, e.g. \"b t\".";
    nav = "Keys in the sidebar's navigation mode.";
    dialog = "Keys shared by dialogs and lists: moving, confirming, closing.";
    picker = "Keys in the tag and workspace pickers.";
    filter = "Keys in the sidebar tag filter.";
    find = "Keys in the in-session find bar.";
  };

  scopeOption =
    _: description:
    lib.mkOption {
      type = lib.types.attrsOf binding;
      default = { };
      inherit description;
    };

  keys = lib.filterAttrs (_: v: v != { }) cfg.keys;
  explicit = lib.filterAttrs (_: v: v != null) {
    inherit (cfg) server password opencode;
  };
  settings = lib.recursiveUpdate cfg.settings (
    lib.optionalAttrs (keys != { }) { inherit keys; }
    // explicit
    // lib.optionalAttrs (cfg.mcpProfile != null) { mcp_profile = cfg.mcpProfile; }
    // lib.optionalAttrs (cfg.defaultModel != null) { default_model = cfg.defaultModel; }
  );
  mcpConfig = {
    mcpServers = cfg.mcpServers;
  } // lib.optionalAttrs (cfg.mcpProfiles != { }) {
    profiles = lib.mapAttrs (_: profile: { inherit (profile) mcpServers; }) cfg.mcpProfiles;
  };
  skillLinks = dir: lib.mapAttrs' (name: source: lib.nameValuePair "${dir}/${name}" { inherit source; });
in
{
  imports = [ ./dictation.nix ];

  options.programs.cubby = {
    enable = lib.mkEnableOption "cubby, a desktop client for opencode";

    package = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = packages.cubby;
      defaultText = lib.literalExpression "cubby.packages.\${pkgs.stdenv.hostPlatform.system}.cubby";
      description = "The cubby package to install; null only writes configuration.";
    };

    keepBuildCache = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Keep cubby's compiled dependencies and vendored sources in the
        profile, so garbage collection leaves them alone and the next cubby
        build only compiles cubby itself. Useful on machines that build cubby
        rather than substitute it; costs about 1.2 GB of store space.
      '';
    };

    server = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "http://192.168.1.10:4096";
      description = ''
        URL of an existing OpenCode server to connect to. When null, cubby
        uses OpenCode's managed service if it is running, and otherwise
        reuses or starts its own local OpenCode server.
      '';
    };

    password = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Password for the OpenCode server configured with `server`.";
    };

    opencode = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = if packages ? opencode then lib.getExe packages.opencode else null;
      defaultText = lib.literalExpression "lib.getExe cubby.packages.\${pkgs.stdenv.hostPlatform.system}.opencode";
      example = "opencode";
      description = ''
        Executable cubby runs with `serve` when starting its own local OpenCode
        server. Defaults to the build matching cubby's OpenCode crates where
        the flake provides one; null uses `opencode` on `PATH`.
      '';
    };

    mcpServers = lib.mkOption {
      type = lib.types.attrsOf lib.types.anything;
      default = { };
      example = lib.literalExpression ''
        {
          grafana = {
            command = "mcp-grafana";
            env = {
              GRAFANA_URL = "https://stats.example.com";
              GRAFANA_SERVICE_ACCOUNT_TOKEN = "''${GRAFANA_ACCESS_TOKEN}";
            };
          };
          docs = {
            type = "http";
            url = "https://example.com/mcp";
          };
        }
      '';
      description = ''
        Global MCP servers in the `mcpServers` shape (`command`/`args`/`env`,
        or `type`/`url`/`headers`/`oauth`, with `''${VAR}` env references)
        shared by every MCP profile. Written to
        {file}`$XDG_CONFIG_HOME/cubby/mcp.json`. Servers from `.mcp.json`
        files in a session's folder take precedence over these.
      '';
    };

    mcpProfiles = lib.mkOption {
      type = lib.types.attrsOf (lib.types.submodule {
        options.mcpServers = lib.mkOption {
          type = lib.types.attrsOf lib.types.anything;
          default = { };
          description = "MCP servers available only while this profile is active.";
        };
      });
      default = { };
      example = lib.literalExpression ''
        {
          work.mcpServers.notion = {
            type = "http";
            url = "https://mcp.notion.com/mcp";
          };
          personal.mcpServers = { };
        }
      '';
      description = ''
        Named MCP profiles, each adding to or overriding `mcpServers` with its
        own servers while it is the active profile. Switch profiles in Cubby's
        MCP dialog; the default is chosen by {option}`mcpProfile`, then the
        first profile.
      '';
    };

    mcpProfile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "work";
      description = ''
        Default MCP profile when Cubby has no saved profile choice from the UI.
        Written as `mcp_profile` to {file}`$XDG_CONFIG_HOME/cubby/config.toml`.
      '';
    };

    skills = lib.mkOption {
      type = lib.types.attrsOf lib.types.path;
      default = { };
      example = lib.literalExpression "{ release-notes = ./skills/release-notes; }";
      description = ''
        Global skill directories (each holding a SKILL.md), keyed by skill
        name and run with `/<name>`. Linked under
        {file}`$XDG_CONFIG_HOME/cubby/skills`. Skills in the repo a session is
        working in take precedence over these.
      '';
    };

    skillProfiles = lib.mkOption {
      type = lib.types.attrsOf (lib.types.attrsOf lib.types.path);
      default = { };
      example = lib.literalExpression "{ work.oncall = ./skills/oncall; }";
      description = ''
        Skill directories available only while the MCP profile of the same
        name is active, adding to or overriding `skills`. Linked under
        {file}`$XDG_CONFIG_HOME/cubby/profiles/<profile>/skills`.
      '';
    };

    defaultModel = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "amazon-bedrock/us.anthropic.claude-sonnet-5-5#high";
      description = ''
        Model new sessions start on, as `providerID/modelID`, optionally with
        `#variant`, when no default is chosen on Cubby's Settings page. Written
        as `default_model` to {file}`$XDG_CONFIG_HOME/cubby/config.toml`.
      '';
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
        Written to {file}`$XDG_CONFIG_HOME/cubby/config.toml`. See the
        Configuration section of cubby's DEVELOPMENT.md for the fields.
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
        `cubby --print-keys` to list every action with its default keys.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = lib.optional (cfg.mcpProfile != null && !(cfg.mcpProfiles ? ${cfg.mcpProfile})) {
      assertion = false;
      message = "programs.cubby.mcpProfile (${cfg.mcpProfile}) is not defined in programs.cubby.mcpProfiles.";
    } ++ map (name: {
      assertion = cfg.mcpProfiles ? ${name};
      message = "programs.cubby.skillProfiles.${name} has no matching profile in programs.cubby.mcpProfiles.";
    }) (lib.attrNames cfg.skillProfiles);

    home.packages = lib.optional (cfg.package != null) cfg.package;

    xdg.dataFile."cubby/build-cache" = lib.mkIf (cfg.keepBuildCache && cfg.package != null) {
      source = cfg.package.buildCache;
    };

    xdg.configFile = lib.mkMerge ([
      {
        "cubby/config.toml" = lib.mkIf (settings != { }) {
          source = toml.generate "cubby-config.toml" settings;
        };
        "cubby/mcp.json" = lib.mkIf (cfg.mcpServers != { } || cfg.mcpProfiles != { }) {
          source = json.generate "cubby-mcp.json" mcpConfig;
        };
      }
      (skillLinks "cubby/skills" cfg.skills)
    ] ++ lib.mapAttrsToList (name: skillLinks "cubby/profiles/${name}/skills") cfg.skillProfiles);
  };
}
