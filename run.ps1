param([switch]$Smoke,[switch]$SkipUI,[switch]$Headless)
$ErrorActionPreference='Stop'
Set-Location -LiteralPath $PSScriptRoot
$env:CARGO_TARGET_DIR=Join-Path $PSScriptRoot 'native/target'
$extraPaths=@((Split-Path (rustup which --toolchain stable rustc)))
foreach ($p in @('C:\Program Files\CMake\bin', (Join-Path $env:LOCALAPPDATA 'bin\NASM'), 'C:\Program Files\LLVM\bin', 'C:\Program Files\Git\usr\bin')) {
  if (Test-Path $p) { $extraPaths += $p }
}
$ninjaExe = Get-ChildItem (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages') -Recurse -Filter 'ninja.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
if ($ninjaExe) { $extraPaths += $ninjaExe.DirectoryName; $env:CMAKE_GENERATOR = 'Ninja' }
if (Test-Path 'C:\Program Files\LLVM\bin') { $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin' }
$env:PATH = ($extraPaths -join ';') + ';' + $env:PATH
$vcvars = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'
if (Test-Path $vcvars) {
  cmd /c "`"$vcvars`" >nul && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process') }
  }
}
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
