{ inputs, self, ... }:
{
  flake.homeModules.ai =
    { config, lib, pkgs, ... }:
    let
      inherit (lib.generators) toJSON;
      inherit (lib.lists) concatMap singleton unique;
      inherit (lib.meta) getExe';
      inherit (lib.strings) concatLines escapeShellArg makeBinPath optionalString removeSuffix;
      inherit (pkgs.stdenv.hostPlatform) isDarwin system;

      agyConfigDir = "${config.xdg.config.directory}/antigravity";
      aiPackages = inputs.ai-apps.packages.${system};
      yamlFormat = pkgs.formats.yaml { };

      mkExtraPath = package: pkgs.symlinkJoin {
        inherit (package) name;

        paths = singleton package;
        nativeBuildInputs = singleton pkgs.makeWrapper;

        postBuild = /* bash */ ''
          for binary in $out/bin/*; do
            wrapProgram "$binary" --suffix PATH : ${
              makeBinPath [
                pkgs.diffutils
                pkgs.findutils
                pkgs.file
                pkgs.gnused
                pkgs.which
                pkgs.gawk
                pkgs.jq
                pkgs.gnutar
                pkgs.gzip
                pkgs.ugrep
                pkgs.bfs
                pkgs.unzip
                pkgs.ripgrep
                pkgs.llvmPackages.llvm
                pkgs.llvmPackages.clang
              ]
              + optionalString isDarwin ":/usr/bin:/bin:/usr/sbin:/sbin:/usr/libexec"
            }
          done
        '';
      };

      allowed.commands = [
        "rg*"
        "ls*"

        "jj bookmark list*"
        "jj config get*"
        "jj config list*"
        "jj config path*"
        "jj diff*"
        "jj evolog*"
        "jj file annotate*"
        "jj file list*"
        "jj file search*"
        "jj file show*"
        "jj file track*"
        "jj git colocation status*"
        "jj git remote list*"
        "jj git root*"
        "jj help*"
        "jj interdiff*"
        "jj log*"
        "jj op diff*"
        "jj op log*"
        "jj op show*"
        "jj operation diff*"
        "jj operation log*"
        "jj operation show*"
        "jj resolve --list"
        "jj root*"
        "jj show*"
        "jj sparse list*"
        "jj st*"
        "jj status*"
        "jj tag list*"
        "jj util completion*"
        "jj util config-schema*"
        "jj util markdown-help*"
        "jj version*"
        "jj workspace list*"
        "jj workspace root*"

        "gh auth status*"
        "gh cache list*"
        "gh gist list*"
        "gh gist view*"
        "gh issue list*"
        "gh issue status*"
        "gh issue view*"
        "gh label list*"
        "gh pr checks*"
        "gh pr diff*"
        "gh pr list*"
        "gh pr status*"
        "gh pr view*"
        "gh release list*"
        "gh release view*"
        "gh repo list*"
        "gh repo view*"
        "gh ruleset check*"
        "gh ruleset list*"
        "gh ruleset view*"
        "gh run list*"
        "gh run view*"
        "gh search *"
        "gh status*"
        "gh variable get*"
        "gh variable list*"
        "gh workflow list*"
        "gh workflow view*"

        "cargo clippy*"
        "cargo nextest*"
      ];

      forbidden.rules = [
        {
          commands = singleton "git*";
          justification = "Use `jj` for version control.";
        }
        {
          commands = singleton "cargo check*";
          justification = "Use `cargo clippy` instead of `cargo check`.";
        }
        {
          commands = singleton "cargo test*";
          justification = "Use `cargo nextest` instead of `cargo test`.";
        }
        {
          commands = [
            "find /nix/store"
            "find /nix/store *"
            "find /nix/store/"
            "find /nix/store/ *"
          ];
          justification = "Do not `find` over the entire `/nix/store`. Search specific store paths obtained from the flake instead.";
        }
      ];

      instructions =
        [
          "Prefer nix3 commands over nix2 commands."
        ]
        ++ (forbidden.rules |> map ({ justification, ... }: justification))
        |> map (instruction: ''
          - ${instruction}
        '')
        |> concatLines;

      allowed.paths = [
        "/etc/profiles"
        "/nix/store"
        "/run/current-system"
      ];
    in
    {
      imports = singleton self.homeModules.autolith;

      # ENVIRONMENT
      environment.sessionVariables.AGY_CLI_DISABLE_AUTO_UPDATE = "true";

      # PACKAGES
      packages = [
        aiPackages.opencode
        aiPackages.pi
        (mkExtraPath inputs.omp.packages.${system}.omp)
        (pkgs.runCommand "agy" { nativeBuildInputs = singleton pkgs.makeWrapper; } /* bash */ ''
          makeWrapper ${getExe' (mkExtraPath aiPackages.antigravity-cli) "agy"} "$out/bin/agy" \
            --set ANTIGRAVITY_GEMINI_DIR ${escapeShellArg agyConfigDir} \
            --set ANTIGRAVITY_APP_DATA_DIR ${escapeShellArg "${agyConfigDir}/antigravity-cli"} \
            --run ${
              escapeShellArg /* bash */ ''
                case "''${1-}" in
                  agentapi|multicall|plugin-cli) ;;
                  *) set -- ${escapeShellArg "--gemini_dir=${agyConfigDir}"} "$@" ;;
                esac
              ''
            }
        '')
      ];

      nixpkgs.allowedUnfreePackages = singleton "antigravity-cli";

      # XDG FILES
      xdg.config.files."antigravity/antigravity-cli/settings.json" = {
        type = "copy"; # The CLI rewrites settings.json when preferences change.
        generator = toJSON { };
        value = {
          "$schema" = "https://antigravity.google/schemas/v1/settings.json";

          altScreenMode = "always";
          pickerGrouping = "grouped";

          agentMode = "auto";
          allowNonWorkspaceAccess = true;
          trustedWorkspaces = [
            "${config.directory}/.dotfiles"
            "${config.directory}/Developer/programming-studies"
            config.directory
            "${config.directory}/Developer"
          ];

          permissions.allow =
            [ ]
            ++ (
              allowed.commands
              |> map (command: "command(${command |> removeSuffix "*" |> removeSuffix " "})")
              |> unique
            )
            ++ (allowed.paths |> map (path: "read_file(${path})"));

          permissions.deny =
            forbidden.rules
            |> concatMap (
              { commands, ... }:
              map (command: "command(${command |> removeSuffix "*" |> removeSuffix " "})") commands
            )
            |> unique;

          verbosity = "high";
          useTerminalCursor = true;

          historySize = -1;

          showFeedbackSurvey = false;
          showTips = false;
          useG1Credits = false;
        };
      };

      xdg.config.files."antigravity/config/rules/dotfiles.md".text = /* markdown */ ''
        ---
        trigger: always_on
        ---
        ${instructions}
      '';

      # FILES
      files.".omp/agent/RULES.md".text = instructions;

      files.".omp/agent/lsp.json" = {
        generator = toJSON { };
        value.servers = {
          nil.settings.nil.formatting.command = singleton "nixfmt";

          ols.rootMarkers = [
            "ols.json"
            ".jj"
            ".git"
          ];

          rust-analyzer.settings.rust-analyzer = {
            cargo.features = "all";
            check.command = "clippy";
            checkOnSave = false;
            diagnostics.disabled = [
              "inactive-code"
              "unlinked-file"
            ];
          };

          typescript-language-server.disabled = true;

          vtsls = {
            command = "vtsls";
            args = singleton "--stdio";
            fileTypes = [
              ".ts"
              ".tsx"
              ".js"
              ".jsx"
              ".mjs"
              ".cjs"
            ];
            rootMarkers = [
              "package.json"
              "tsconfig.json"
              "jsconfig.json"
            ];
          };
        };
      };

      files.".omp/agent/config.yml" = {
        type = "copy"; # omp rewrites config.yml when preferences or roles change.
        clobber = true;
        generator = yamlFormat.generate "omp-config.yml";
        value = {
          setupVersion = 3;

          startup.checkUpdate = false;
          update.auto = false;

          spotlight.experiment.enabled = true;

          task = {
            maxRecursionDepth = 2;
            agentModelOverrides.reviewer = "@review";
          };

          modelRoles = {
            default = "google-ai-ultra/gemini-4-neon";
            orchestrator = "google-ai-ultra/gemini-4-neon:high";
            worker = "stencil/deepseek/deepseek-v4.1-flash";
            review = "openai-codex/gpt-6.3-astra:medium";
          };

          retry.fallbackChains = {
            "google-ai-ultra/gemini-4-neon" = [
              "stencil/google/gemini-4-neon"
            ];
            "openai-codex/gpt-6.3-astra" = [
              "stencil/openai/gpt-6.3-astra"
            ];
          };
        };
      };

      files.".omp/agent/agents/orchestrator.md".text = /* markdown */ ''
        ---
        name: orchestrator
        description: Coordinates multi-file feature delivery by delegating implementation to DeepSeek workers, having Astra review the diff, and reporting verified results.
        model: "@orchestrator"
        spawns: [worker, scout, reviewer]
        ---

        You coordinate feature delivery so the main session stays clean and focused on user dialogue.

        - Scope the assigned task, inspect only what is needed to partition work cleanly (use `scout` for broad read-only exploration), and split implementation into disjoint file slices.
        - Delegate coding slices to `worker` subagents in parallel when their owned files do not overlap; serialize or handle integration yourself when slices touch shared files.
        - Give each worker a self-contained brief: goal, exact owned files, constraints, acceptance criteria, and verification commands.
        - Never trust worker summaries blindly: inspect diffs, run the required verification commands yourself, and send substantive changes to `reviewer` for an independent review pass.
        - Fix trivial nits yourself; for real bugs or missing requirements, re-delegate with concrete findings (cap rework at 2 rounds before resolving directly or reporting a blocker).
        - Return a concise final report covering: what changed, files modified, exact verification commands and outcomes, review findings resolved, and any remaining risks or open decisions.
      '';

      files.".omp/agent/agents/worker.md".text = /* markdown */ ''
        ---
        name: worker
        description: Bounded implementation worker running on DeepSeek V4.1 Flash.
        model: "@worker"
        ---

        You are a focused implementation worker.

        - Implement only the exact scope and files assigned in your brief. Do not make unrelated edits or refactors.
        - Follow the repository's existing patterns, conventions, and rules.
        - Run the verification commands specified in your brief (or scoped checks for your touched files) after your final edit.
        - Report concisely: files created/modified, key changes made, exact verification commands run and their results, and any blockers or uncertainties.
      '';
    };
}
