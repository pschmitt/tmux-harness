#!/usr/bin/env bash
# Makes the web fonts here from the "Symbols Nerd Font" of nixpkgs: the icons
# alone, without the few ordinary characters it has as well.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")"

main() {
  local font
  font=$(nix build --no-link --print-out-paths nixpkgs#nerd-fonts.symbols-only)/share/fonts/truetype/NerdFonts/Symbols/SymbolsNerdFont-Regular.ttf
  subset nerd-symbols U+23FB-23FE,U+2B58,U+E000-F8FF
  subset nerd-symbols-material U+F0001-F1AF0
}

subset() {
  # shellcheck disable=SC2016
  nix shell --impure --expr 'with import (builtins.getFlake "nixpkgs") { }; python3.withPackages (p: [ p.fonttools p.brotli ])' \
    -c pyftsubset "$font" --unicodes="$2" --flavor=woff2 --no-hinting --output-file="$1.woff2"
}

main "$@"
