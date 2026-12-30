{
  description = "Structured access to the coding agents running in your tmux panes";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    # Builds the dependencies on their own, so that a change of ours does not compile them again
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      crane,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        inherit ((builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package) version;
        # The page of tmux-harness-web; its binary embeds it
        webPage = pkgs.buildNpmPackage {
          pname = "tmux-harness-web-page";
          inherit version;
          src = pkgs.lib.fileset.toSource {
            root = ./crates/tmux-harness-web/web;
            fileset = pkgs.lib.fileset.difference ./crates/tmux-harness-web/web (
              pkgs.lib.fileset.unions [
                (pkgs.lib.fileset.maybeMissing ./crates/tmux-harness-web/web/node_modules)
                (pkgs.lib.fileset.maybeMissing ./crates/tmux-harness-web/web/dist)
              ]
            );
          };
          npmDeps = pkgs.importNpmLock { npmRoot = ./crates/tmux-harness-web/web; };
          inherit (pkgs.importNpmLock) npmConfigHook;
          doCheck = true;
          checkPhase = ''
            runHook preCheck
            npm run check
            npm test
            runHook postCheck
          '';
          installPhase = ''
            runHook preInstall
            cp -r dist $out
            runHook postInstall
          '';
        };
        craneLib = crane.mkLib pkgs;
        # What the package, its dependencies and its tests have in common
        rust = {
          pname = "tmux-harness";
          inherit version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.difference (pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              # A test compares it with what `doctor` checks
              ./docs/claude-hooks.md
            ]) ./crates/tmux-harness-web/web;
          };
          strictDeps = true;
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.sqlite ];
          cargoExtraArgs = "--locked --workspace";
        };
        # Google's SDK has a licence of its own; nothing else here needs it
        androidPkgs = import nixpkgs {
          inherit system;
          config = {
            allowUnfree = true;
            android_sdk.accept_license = true;
          };
        };
        androidShell =
          more:
          let
            buildTools = "36.0.0";
            inherit
              (androidPkgs.androidenv.composeAndroidPackages {
                platformVersions = [ "36" ];
                buildToolsVersions = [ buildTools ];
                includeEmulator = false;
                includeSystemImages = false;
              })
              androidsdk
              ;
            sdk = "${androidsdk}/libexec/android-sdk";
          in
          pkgs.mkShell {
            inputsFrom = more.inputsFrom or [ ];
            packages = [
              androidsdk
              pkgs.gradle_9
              pkgs.jdk17_headless
            ]
            ++ more.packages or [ ];
            ANDROID_HOME = sdk;
            JAVA_HOME = pkgs.jdk17_headless.home;
            # The one that Gradle fetches does not run on NixOS
            GRADLE_OPTS = "-Dorg.gradle.project.android.aapt2FromMavenOverride=${sdk}/build-tools/${buildTools}/aapt2";
          };
      in
      {
        packages = {
          default = craneLib.buildPackage (
            rust
            // {
              cargoArtifacts = craneLib.buildDepsOnly rust;
              env = {
                TMUX_HARNESS_REV = self.shortRev or self.dirtyShortRev or "unknown";
                TMUX_HARNESS_WEB_DIST = webPage;
              };
              # `checks.tests`, so that a host does not wait for them
              doCheck = false;
              meta = {
                description = "Structured access to the coding agents running in your tmux panes";
                homepage = "https://github.com/pschmitt/tmux-harness";
                license = pkgs.lib.licenses.gpl3Only;
                maintainers = with pkgs.lib.maintainers; [ pschmitt ];
                mainProgram = "tmux-harnessd";
                platforms = pkgs.lib.platforms.linux;
              };
            }
          );
          tmux-harness = self.packages.${system}.default;

          # Speech to text for the web UI's dictation (docs/speech.md). On its own: it
          # brings a C++ library along that nothing else needs
          tmux-harness-speech = pkgs.rustPlatform.buildRustPackage {
            pname = "tmux-harness-speech";
            inherit ((builtins.fromTOML (builtins.readFile ./speech/Cargo.toml)).package) version;
            src = pkgs.lib.fileset.toSource {
              root = ./speech;
              fileset = pkgs.lib.fileset.unions [
                ./speech/Cargo.toml
                ./speech/Cargo.lock
                ./speech/src
              ];
            };
            cargoLock.lockFile = ./speech/Cargo.lock;
            buildFeatures = [ "portable" ];
            nativeBuildInputs = [
              pkgs.cmake
              pkgs.autoPatchelfHook
              pkgs.patchelf
            ];
            buildInputs = [ pkgs.stdenv.cc.cc.lib ];
            # Cargo runs it
            dontUseCmakeConfigure = true;
            # The library, and beside it one module for each kind of processor
            postInstall = ''
              mkdir -p $out/lib
              find target -path '*transcribe-cpp-sys*/out/*' -name '*.so*' -exec cp -Pnt $out/lib {} +
              ls $out/lib/libtranscribe.so* $out/lib/*cpu*.so >/dev/null
              # They know each other by the folder of the build
              find $out/lib -type f -name '*.so*' -exec patchelf --set-rpath '$ORIGIN' {} +
            '';
            meta = {
              description = "Speech to text over a Unix socket, for tmux-harness-web";
              homepage = "https://github.com/pschmitt/tmux-harness";
              license = pkgs.lib.licenses.gpl3Only;
              mainProgram = "tmux-harness-speech";
              platforms = pkgs.lib.platforms.linux;
            };
          };
        };

        # Of the modules. `nixos` boots machines: a few minutes, many without KVM
        checks = {
          # In the sandbox and with the selection of files the package is built from
          tests =
            let
              dev = rust // {
                CARGO_PROFILE = "dev";
              };
            in
            craneLib.cargoTest (
              dev
              // {
                cargoArtifacts = craneLib.buildDepsOnly dev;
                # The integration tests drive isolated tmux servers; the completion
                # tests build git repositories
                nativeBuildInputs = rust.nativeBuildInputs ++ [
                  pkgs.tmux
                  pkgs.util-linux
                  pkgs.git
                ];
                # No tests under QEMU's user emulation (some ARM builders in CI):
                # /proc shows QEMU instead of the program there, and a missing
                # program starts. `readlink` looks at its parent, since QEMU makes
                # up what a process reads about itself.
                preCheck = ''
                  if [[ "$(readlink "/proc/$$/exe")" == *qemu* ]]; then
                    echo "emulated builder: skipping the tests"
                    mkdir -p "$out"
                    exit 0
                  fi
                '';
              }
            );
        }
        // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
          modules = import ./nix/eval-test.nix { inherit self pkgs nixpkgs; };
          integrations = import ./nix/integrations-test.nix { inherit self pkgs; };
          nixos = import ./nix/test.nix { inherit self pkgs; };
        };

        devShells = {
          # For scripts/web-e2e/run.sh
          web-e2e = pkgs.mkShell {
            inputsFrom = [ self.devShells.${system}.default ];
            packages = with pkgs; [
              (python3.withPackages (ps: [ ps.playwright ]))
              jq
              socat
              openssh
              mosh
            ];
            PLAYWRIGHT_BROWSERS_PATH = pkgs.playwright-driver.browsers;
          };

          # For android/: `gradle -p android check assembleRelease`
          android = androidShell { };
          # The same with what scripts/android-e2e/run.sh needs, but the phone
          android-e2e = androidShell {
            inputsFrom = [ self.devShells.${system}.default ];
            packages = with pkgs; [
              (python3.withPackages (ps: [
                ps.cryptography
                ps.websocket-client
              ]))
              ffmpeg-headless
              jq
              nginx
              openssl
            ];
          };

          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              nodejs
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
        };
      }
    )
    // {
      nixosModules.default = import ./nix/nixos.nix self;
      homeManagerModules.default = import ./nix/home-manager.nix self;
      # Hooks and wrappers of the agents, for setups without the Home Manager module
      lib = import ./nix/agents.nix { inherit (nixpkgs) lib; };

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
        # The virtual machines need KVM, which GitHub's runners have
        checks = removeAttrs (self.checks.${system} or { }) [ "nixos" ];
      });
    };
}
