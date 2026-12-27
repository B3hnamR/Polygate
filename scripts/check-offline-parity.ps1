# Run only the synthetic cross-runtime checks. Never include the live diagnostics.
$ErrorActionPreference='Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
. (Join-Path $PSScriptRoot 'windows-toolchain.ps1')
$runtime=Join-Path (Get-Location).Path 'runtime'
if ((Get-FileHash -LiteralPath (Join-Path $runtime 'bun.exe')).Hash -ne 'CB1D8E6564E655E49D30CEAD359750A1CBBD12F42651CAA4B62244D7BD93C244') {
  throw 'Expected the pinned Bun 1.4.4 for parity tests.'
}
$env:PATH="$runtime;$env:PATH"
$cases=@(
  'analytics::parity::worker_parity',
  'storage::vault_parity::vault_parity',
  'gateway::input_loopback::input_loopback',
  'gateway::model_loopback::model_loopback',
  'gateway::freebuff_parity::freebuff_transport_parity'
)
$testArgs=@('test','--offline','--locked','--manifest-path','native/Cargo.toml','--bin','polygate-v2','--','--ignored','--exact') + $cases
$lines=cargo @testArgs | Tee-Object -Variable report
$lines
if ($LASTEXITCODE -ne 0 -or !($report -match '^test result: ok\. 5 passed; 0 failed;')) {
  throw 'Expected all five offline compatibility checks to pass.'
}
