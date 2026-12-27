# Shared process-local environment for development, tests and preview compilation.
$projectRoot=Split-Path -Parent $PSScriptRoot
$env:CARGO_TARGET_DIR=Join-Path $projectRoot 'native/target'
$compiler=rustup which --toolchain stable rustc
if ($LASTEXITCODE -or !$compiler) {throw 'Install the stable MSVC toolchain with rustup.'}
$extraPaths=@((Split-Path $compiler))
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
  if ($LASTEXITCODE) {throw "Visual Studio toolchain setup failed"}
}
