# Builds the standalone clippie.exe for the downloads on GitHub.
# Unlike a normal build it needs no Visual C++ files, and the folder names of this PC are not in it.
$ErrorActionPreference = 'Stop'
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @(
  '-Ctarget-feature=+crt-static'
  "--remap-path-prefix=$cargo=cargo"
  "--remap-path-prefix=$PSScriptRoot=clippie"
) -join [char]0x1f
cargo build --release --locked --manifest-path "$PSScriptRoot\Cargo.toml" @args
if ($LASTEXITCODE) { throw 'Build failed' }
