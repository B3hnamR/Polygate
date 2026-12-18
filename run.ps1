param([switch]$Smoke,[switch]$SkipUI,[switch]$Headless)
$ErrorActionPreference='Stop'
Set-Location -LiteralPath $PSScriptRoot
$env:CARGO_TARGET_DIR=Join-Path $PSScriptRoot 'native/target'
$env:PATH=(Split-Path (rustup which --toolchain stable rustc))+';'+$PSScriptRoot+'\runtime;'+$env:PATH
if (!(Test-Path runtime/bun.exe)) {throw 'Provide Bun 1.4.4 in runtime/bun.exe. See README.md'}
if (!(Test-Path node_modules/.bin/vite.cmd)){npm.cmd ci --ignore-scripts; if($LASTEXITCODE){exit $LASTEXITCODE}}
if (!$SkipUI){& .\runtime\bun.exe run build:ui; if($LASTEXITCODE){exit $LASTEXITCODE}}
if ($Smoke -and $Headless){throw 'Choose either Smoke or Headless'}
$flags=@()
if ($Smoke){$flags+='--smoke'}
if ($Headless){$flags+='--headless'}
cargo build --locked --manifest-path native/Cargo.toml --lib
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cargo run --locked --manifest-path native/Cargo.toml -- @flags
exit $LASTEXITCODE
