# Read-only validation. No packaging, installation, profile access or executable launches.
param([switch]$IncludeLegacyWorker)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$required=@('LICENSE','THIRD_PARTY_NOTICES.md','vendor/licenses','vendor/bridge/LICENSE',
  'vendor/protocols/LICENSE','resources/generator/main.py','resources/generator/qwenwork_signup.py')
if ($IncludeLegacyWorker) {
  $required+=@('backend/v2-worker.ts','shared/storage/provider-layout.json','vendor/captcha-mint/bun.lock',
    'desktop/releases.cjs','package.json','tests/setup.ts','tests/qwenwork-fixture.ts','tests/buddy-fixture.ts')
  $bun=Join-Path $root 'runtime/bun.exe'
  if ((Get-FileHash -LiteralPath $bun).Hash -ne 'CB1D8E6564E655E49D30CEAD359750A1CBBD12F42651CAA4B62244D7BD93C244') {throw 'Unexpected Bun runtime'}
  if (!(Test-Path -LiteralPath (Join-Path $root 'node_modules/playwright-core/package.json'))) {throw 'Restore npm dependencies first'}
}
$helpers=@{
  surfshark=@('wireproxy-windows-amd64.exe')
  warp=@('usque-windows-amd64.exe')
  psiphon=@('psiphon-tunnel-core-windows-i686.exe','psiphon.json','server-list.dat')
}
foreach ($area in $helpers.Keys) {
  $folder=Join-Path $root "resources/$area"
  $required+="resources/$area/sha256.txt"
  $manifest=Get-Content -LiteralPath (Join-Path $folder 'sha256.txt')
  foreach ($name in $helpers[$area]) {
    $pattern='^[a-f0-9]{64} [ *]'+[regex]::Escape($name)+'$'
    $entry=@($manifest | Where-Object {$_ -match $pattern})
    if ($entry.Count -ne 1 -or (Get-FileHash -LiteralPath (Join-Path $folder $name)).Hash -ne $entry[0].Substring(0,64)) {
      throw "Invalid checksum or manifest entry for $name"
    }
    if ($area -ne 'surfshark') {$required+="resources/$area/$name"}
  }
}
foreach ($file in $required) {
  git -C $root cat-file -e "HEAD:$file"
  if ($LASTEXITCODE) { throw "Preview input missing from HEAD: $file" }
}
Write-Output "Verified $($required.Count) tracked preview inputs and five helper checksums."
