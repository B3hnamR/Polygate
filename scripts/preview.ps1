# Local, unpacked Windows preview. Never uploads, tags or publishes.
param([switch]$IncludeLegacyWorker)
$ErrorActionPreference='Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$root=(Get-Location).Path
$env:CARGO_TARGET_DIR=Join-Path $root 'native/target'
$env:PATH=(Split-Path (rustup which --toolchain stable rustc))+';'+$root+'\runtime;'+$env:PATH
if((git status --porcelain --untracked-files=no)){throw 'Commit changes before producing a reproducible preview.'}
$revision=git rev-parse --short HEAD
if ($LASTEXITCODE){throw 'Cannot determine revision'}
$output=Join-Path $root ("build\preview-"+$revision+"-"+(Get-Date -Format 'yyyyMMdd-HHmmss'))
if(Test-Path -LiteralPath $output){throw 'Output already exists'}
if (!(Test-Path node_modules/.bin/vite.cmd)){npm.cmd ci --ignore-scripts; if($LASTEXITCODE){exit $LASTEXITCODE}}
if (!$IncludeLegacyWorker -and $env:POLYGATE_NATIVE_ONLY -in @('0','false')) {
  throw 'Use -IncludeLegacyWorker for a legacy preview or unset POLYGATE_NATIVE_ONLY.'
}
$runtime=Join-Path $root 'runtime/bun.exe'
if ($IncludeLegacyWorker -and (Get-FileHash $runtime).Hash -ne 'CB1D8E6564E655E49D30CEAD359750A1CBBD12F42651CAA4B62244D7BD93C244'){throw 'Unexpected Bun runtime'}
npm.cmd run build:ui
if ($LASTEXITCODE){throw 'UI build failed'}
$targets=@('--bin','polygate-v2')
if ($IncludeLegacyWorker) {$targets+=@('--lib','--features','legacy-worker')}
cargo build --manifest-path native/Cargo.toml --release --locked -j 6 @targets
if ($LASTEXITCODE){throw 'Native build failed'}
New-Item -ItemType Directory -Path $output | Out-Null
$archive=Join-Path $output 'files.tar'
$files=@('resources','vendor/licenses','vendor/bridge/LICENSE','vendor/protocols/LICENSE','LICENSE','THIRD_PARTY_NOTICES.md')
if ($IncludeLegacyWorker) {
  $files+=@('backend','shared','vendor','relays','desktop/releases.cjs','package.json','tests/setup.ts','tests/qwenwork-fixture.ts','tests/buddy-fixture.ts')
}
git archive -o $archive HEAD -- @files
if ($LASTEXITCODE){throw 'Resource selection failed'}
tar -xf $archive -C $output
if ($LASTEXITCODE){throw 'Resource extraction failed'}
Remove-Item -LiteralPath $archive
# wireproxy is intentionally not tracked. Verify against the archived manifest.
$wire='wireproxy-windows-amd64.exe'
$wireDir=Join-Path $output 'resources/surfshark'
$expected=Get-Content (Join-Path $wireDir 'sha256.txt') | Where-Object { $_ -match '^[a-f0-9]{64}  wireproxy-windows-amd64\.exe$' }
if (!$expected) { throw 'Missing Surfshark checksum' }
Copy-Item -LiteralPath (Join-Path 'resources/surfshark' $wire) -Destination $wireDir
if ((Get-FileHash (Join-Path $wireDir $wire)).Hash -ne $expected.Substring(0,64)) { throw 'Unexpected wireproxy build' }
if ($IncludeLegacyWorker) {
  New-Item -ItemType Directory -Path "$output\runtime","$output\node_modules" | Out-Null
  Copy-Item -LiteralPath $runtime -Destination "$output\runtime\bun.exe"
  Copy-Item -LiteralPath node_modules/playwright-core -Destination "$output\node_modules\playwright-core" -Recurse
  Push-Location -LiteralPath "$output\vendor\captcha-mint"
  try {
    & $runtime install --frozen-lockfile --ignore-scripts
    if ($LASTEXITCODE){throw 'Compatibility dependency restore failed'}
  } finally { Pop-Location }
}
$exe=Join-Path $output 'PolyGate-v2.exe'
Copy-Item -LiteralPath native/target/release/polygate-v2.exe -Destination $exe
if ($IncludeLegacyWorker) {
  Copy-Item -LiteralPath native/target/release/polygate_vault.dll -Destination $output
  & $runtime scripts/check-vault-library.ts (Join-Path $output 'polygate_vault.dll')
  if ($LASTEXITCODE){throw 'Preview settings library check failed'}
}
$test=Start-Process -FilePath $exe -ArgumentList '--smoke' -WorkingDirectory $env:TEMP -Wait -PassThru -WindowStyle Hidden
if ($test.ExitCode -ne 0){throw "Preview smoke failed ($($test.ExitCode))"}
Get-FileHash -LiteralPath $exe | Select-Object -ExpandProperty Hash | Set-Content -LiteralPath "$exe.sha256" -Encoding ASCII
Write-Output "Verified local preview: $exe"
