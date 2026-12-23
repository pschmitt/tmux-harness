{
  description = "Structured access to the coding agents running in your tmux panes";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        inherit ((builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package) version;
      in
      {
        packages = {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "tmux-harness";
            inherit version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
                # A test compares it with what `doctor` checks
                ./docs/claude-hooks.md
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;
            env.TMUX_HARNESS_REV = self.shortRev or self.dirtyShortRev or "unknown";
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [ pkgs.sqlite ];
            # The integration tests drive isolated tmux servers; the completion
            # tests build git repositories
            nativeCheckInputs = [
              pkgs.tmux
              pkgs.util-linux
              pkgs.git
            ];

            meta = {
              description = "Structured access to the coding agents running in your tmux panes";
              homepage = "https://github.com/pschmitt/tmux-harness";
              license = pkgs.lib.licenses.gpl3Only;
              maintainers = with pkgs.lib.maintainers; [ pschmitt ];
              mainProgram = "tmux-harnessd";
              platforms = pkgs.lib.platforms.linux;
            };
          };
          tmux-harness = self.packages.${system}.default;
        };

        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            pkg-config
            sqlite
            tmux
            util-linux
            git
            nixfmt
            statix
            deadnix
          ];
        };
      }
    )
    // {
      circus.consumerBuilds.nixos-config = {
        repository = "pschmitt/nixos-config";
        ref = "main";
        input = "tmux-harness";
        follows = [
          "nixpkgs"
          "flake-utils"
        ];
        packages.aarch64-linux = [ "default" ];
      };

      # Linux package builds and checks run on the self-hosted nixbot.
      hydraJobs = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (system: {
        packages = self.packages.${system} or { };
        checks = self.checks.${system} or { };
      });
    };
}
