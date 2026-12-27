param([switch]$Smoke,[switch]$SkipUI,[switch]$Headless)
$ErrorActionPreference='Stop'
Set-Location -LiteralPath $PSScriptRoot
. (Join-Path $PSScriptRoot 'scripts/windows-toolchain.ps1')
if (!$SkipUI) {
  if (!(Test-Path node_modules/.bin/vite.cmd)) { npm.cmd ci --ignore-scripts; if ($LASTEXITCODE) {exit $LASTEXITCODE} }
  npm.cmd run build:ui
  if ($LASTEXITCODE) {exit $LASTEXITCODE}
}
if ($Smoke -and $Headless){throw 'Choose either Smoke or Headless'}
$features=@()
$flags=@()
if ($Smoke){$flags+='--smoke'}
if ($Headless){$flags+='--headless'}
if ($env:POLYGATE_NATIVE_ONLY -in @('0','false')) {
  if (!(Test-Path runtime/bun.exe)) {throw 'The optional legacy worker requires runtime/bun.exe.'}
  $features=@('--features','legacy-worker')
  cargo build --locked --manifest-path native/Cargo.toml --lib
  if ($LASTEXITCODE) {exit $LASTEXITCODE}
  & .\runtime\bun.exe scripts/check-vault-library.ts (Join-Path $env:CARGO_TARGET_DIR 'debug/polygate_vault.dll')
} else {
  # Only temporary-vault tests. Do not start a second gateway or open the profile.
  cargo test --locked --manifest-path native/Cargo.toml --bin polygate-v2 -- storage::vault_write_tests:: storage::retired::
}
if ($LASTEXITCODE) {throw 'Storage checks failed. The desktop profile was not opened.'}
cargo run --locked --manifest-path native/Cargo.toml @features -- @flags
exit $LASTEXITCODE
