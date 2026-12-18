{
  lib,
  rustPlatform,
}:
rustPlatform.buildRustPackage {
  pname = "tpp-chatd";
  version = (lib.importTOML ./Cargo.toml).package.version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  meta = {
    description = "Host daemon streaming Claude Code, Codex, and Antigravity transcripts to TermuxPP Chat View";
    license = lib.licenses.gpl3Only;
    mainProgram = "tpp-chatd";
    platforms = [
      "aarch64-linux"
      "x86_64-linux"
    ];
  };
}
