{ config, lib, pkgs, ... }:

let
  cfg = config.programs.wyrda.dictation;
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux;

  app = "/Applications/Hex.app";
  hex = "${app}/Contents/MacOS/hex";
  supportDir = "${config.home.homeDirectory}/Library/Application Support/hex";

  settings = (pkgs.formats.json { }).generate "hex-settings.json" {
    "transcription.model" = cfg.model;
    "transcription.language" = cfg.language;
  };

  start = pkgs.writeShellScript "wyrda-dictation" ''
    if [ ! -x ${hex} ]; then
      echo "${app} is missing; install the anomaly-hex Homebrew cask" >&2
      exit 1
    fi

    if ! ${hex} status >/dev/null 2>&1; then
      if [ -e ${lib.escapeShellArg "${supportDir}/onboarding-complete"} ]; then
        /usr/bin/open -g ${app} --args app --hidden
      else
        /usr/bin/open ${app}
      fi
    fi

    exec ${hex} model install "$@"
  '';
in
{
  options.programs.wyrda.dictation = {
    enable = lib.mkEnableOption "dictation in wyrda, by keeping Hex running in the background";

    model = lib.mkOption {
      type = lib.types.str;
      default = "parakeet_unified_en";
      example = "parakeet_v3";
      description = ''
        Hex transcription model, an id from `hex model list`. It is downloaded
        when missing and applies to everything Hex dictates into.
      '';
    };

    language = lib.mkOption {
      type = lib.types.str;
      default = "en";
      example = "de";
      description = "Dictation language, a code the model supports.";
    };
  };

  config = lib.mkIf (config.programs.wyrda.enable && cfg.enable) (
    lib.mkMerge [
      (lib.mkIf isLinux {
        programs.hex = {
          enable = true;
          autostart = true;
          installModel = true;
          inherit (cfg) model language;
        };
      })

      (lib.mkIf isDarwin {
        home.activation.wyrdaDictation =
          lib.hm.dag.entryBetween [ "setupLaunchAgents" ] [ "writeBoundary" ]
            ''
              if [ ! -x ${hex} ]; then
                warnEcho "${app} is missing; install the anomaly-hex Homebrew cask for dictation."
              elif ! run ${hex} settings apply ${settings}; then
                warnEcho "Hex didn't apply programs.wyrda.dictation; see the message above."
              fi
            '';

        launchd.agents.wyrda-dictation = {
          enable = true;
          config = {
            ProgramArguments = [
              "${start}"
              cfg.model
              "--language"
              cfg.language
            ];
            RunAtLoad = true;
            StandardOutPath = "${config.home.homeDirectory}/Library/Logs/wyrda-dictation.log";
            StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/wyrda-dictation.log";
          };
        };
      })
    ]
  );
}
