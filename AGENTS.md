# Project Direction

- Manage Linux systems with NixOS and integrate Hjem into the NixOS configuration.
- Manage Darwin homes with standalone Hjem. Do not introduce nix-darwin unless explicitly requested.
- Use Hjem rather than Home Manager. Home Manager implementations may be inspected as references when building our own Hjem modules.
- Organize configuration as feature-oriented modules. A feature should own its packages, environment variables, files, and user services where practical.
- Keep host modules thin: hardware, identity, and composition belong in hosts; reusable behavior belongs in modules.
- Put custom package definitions under `packages/`.
- Do not enable global Hjem clobbering by default. Prefer explicit per-file ownership during migration.

# Version Control

- Never use `git`. Use Jujutsu (`jj`). Instead of `git add`, use `jj file track`.

# Development Rules

- Never search `/nix/store` with `find` or an equivalent command. Prefer `nix flake archive --json`.
- Run `nix flake archive --json` separately, then refer to literal store paths from its output in later commands. Do not combine archive evaluation and searching in one command or hide the path in a variable.
- Always prefer new Nix CLI commands: use `nix build` instead of `nix-build`, `nix shell` instead of `nix-shell`, and so on.
- Prefer `jq` over Python for ordinary JSON parsing.

# Nix Architecture

- Use the Dendritic Pattern: flake-parts discovers `*.mod.nix` modules.
- Modules should contribute narrowly scoped flake outputs such as `flake.homeModules`, `flake.nixosModules`, `packages`, and checks.
- Keep module discovery and output plumbing centralized. Feature modules must not implement their own ad hoc discovery.
- Use explicit module options and composition rather than duplicated constants or host-specific conditionals scattered through feature modules.
- Keep Linux system concerns in NixOS modules and user concerns in Hjem modules.
- Standalone Darwin Hjem must not assume nix-darwin options or activation behavior.
- Keep secrets out of Nix store-backed text and generated files. Use a dedicated runtime secret mechanism when secrets are introduced.

# Nix Style Rules

- Prefer `lib.lists.singleton` over a single-item list.
- Use full library paths when inheriting, such as `inherit (lib.lists) head singleton`; do not use `inherit (lib) foo` when `foo` belongs to a library namespace.
- Prefer `${lib.meta.getExe pkgs.package}` over bare command names in generated shell code and aliases. Bind the executable once when it is used repeatedly.
- Leave an empty line between unrelated options.
- In Hjem modules, order keys as: environment variables, aliases, packages, XDG files, then program-specific configuration.
- Never put values in `let` bindings that duplicate module options. When a value is configurable through `config.*`, reference `config.*`. Reserve `let` for computed derivations, helper functions, and executable shortcuts.
- Prefer destructured attribute-set arguments when that improves clarity, such as `{ home, ... }:` instead of `value: value.home`.
- Prefix multiline embedded source strings with a language comment, for example `/* bash */ ''`.
- Write category comments in uppercase without a trailing period, such as `# PACKAGES`.
- Prefer applying `lib.modules.mkIf` to individual option values rather than wrapping an entire attribute set when practical.
- Use `darwin`, not `macos`, in file names, module names, and platform identifiers.
- Define inline packages with `pkgs.callPackage` and destructured arguments.
- For inline package source code, use `writeText` directly in `src` instead of creating a separate `let` binding.
- If a custom package is its own concern, define its `perSystem` package output in its own `.mod.nix` file, separate from modules that consume it.
- Prefer the pipe-last operator `<|` over parentheses when the parenthesized expression is the final function argument. Do not use it where Nix syntax does not permit it, including an `if`, `let`, or lambda directly on the right-hand side.
- In modules defining both `darwinModules` and other module types, put `darwinModules` first.
- Prefer explicitly inherited builtins over `builtins.*` references inside modules.
- Never use recursive attribute sets (`rec`). Use module fixpoints or a narrowly scoped fixed-point helper when recursion is genuinely required.
- Use long-form CLI arguments in checked-in scripts whenever available. Short forms are acceptable for interactive commands only.
- Never use `toString` for paths that must retain derivation context. Use `"${path}"`.
