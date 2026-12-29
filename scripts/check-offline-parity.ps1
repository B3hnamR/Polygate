# Test fixtures and loopback servers only. Never select live ignored tests.
$ErrorActionPreference='Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
. (Join-Path $PSScriptRoot 'windows-toolchain.ps1')
$common=@('test','--offline','--locked','--manifest-path','native/Cargo.toml')
cargo @common --test native_contracts --quiet
if ($LASTEXITCODE) {throw 'Native contracts failed'}
$cases=@(
  'analytics::parity::offline_metrics_parity',
  'storage::vault_parity::vault_parity',
  'storage::vault_parity::offline_provider_snapshot',
  'gateway::input_loopback::input_loopback',
  'gateway::input_loopback::compatible_redirect_drops_credentials_and_refuses_chat_replay',
  'gateway::model_loopback::model_loopback',
  'gateway::freebuff_parity::offline_freebuff_shapes'
)
$report=cargo @common --bin polygate-v2 -- --exact @cases
$report
if ($LASTEXITCODE -ne 0 -or !($report -match '^test result: ok\. 7 passed; 0 failed;')) {
  throw 'Expected seven native offline comparisons.'
}

$interop = cargo @common --bin polygate-v2 emit_synthetic_backup_for_node_interop -- --show-output
if ($LASTEXITCODE) {throw 'Failed to emit the synthetic backup'}
$interop | node scripts/check-backup-interop.mjs
if ($LASTEXITCODE) {throw 'Node backup interoperability failed'}

node scripts/check-relay-templates.mjs
if ($LASTEXITCODE) {throw 'Relay template checks failed'}
