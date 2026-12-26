# Maakt de losse clipper.exe voor de downloads op GitHub.
# Verschil met een gewone build: hij heeft geen Visual C++-bestanden nodig, en de mapnamen van
# deze pc staan er niet in.
$ErrorActionPreference = 'Stop'
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @(
  '-Ctarget-feature=+crt-static'
  "--remap-path-prefix=$cargo=cargo"
  "--remap-path-prefix=$PSScriptRoot=clipper"
) -join [char]0x1f
cargo build --release --locked --manifest-path "$PSScriptRoot\Cargo.toml" @args
if ($LASTEXITCODE) { throw 'Bouwen lukte niet' }
