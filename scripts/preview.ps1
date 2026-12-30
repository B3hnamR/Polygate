# Local, unpacked Windows preview. Never uploads, tags or publishes.
[CmdletBinding()]
param([switch]$OfflineHelpers)
$ErrorActionPreference='Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$root=(Get-Location).Path
. (Join-Path $PSScriptRoot 'windows-toolchain.ps1')
if((git status --porcelain --untracked-files=no)){throw 'Commit changes before producing a reproducible preview.'}
$revision=git rev-parse --short HEAD
if ($LASTEXITCODE){throw 'Cannot determine revision'}
$output=Join-Path $root ("build\preview-"+$revision+"-"+(Get-Date -Format 'yyyyMMdd-HHmmss'))
if(Test-Path -LiteralPath $output){throw 'Output already exists'}
$helperArgs=@('scripts/fetch-wireproxy.py','windows-amd64')
if ($OfflineHelpers) { $helperArgs+='--offline' }
& python @helperArgs
if ($LASTEXITCODE) {throw 'Could not verify the Windows wireproxy helper'}
if (!(Test-Path node_modules/.bin/vite.cmd)){npm.cmd ci --ignore-scripts; if($LASTEXITCODE){exit $LASTEXITCODE}}
& (Join-Path $PSScriptRoot 'check-preview-inputs.ps1')
npm.cmd run build:ui
if ($LASTEXITCODE){throw 'UI build failed'}
cargo build --manifest-path native/Cargo.toml --release --locked -j 6 --bin polygate-v2
if ($LASTEXITCODE){throw 'Native build failed'}
New-Item -ItemType Directory -Path $output | Out-Null
$archive=Join-Path $output 'files.tar'
$files=@('resources','vendor/licenses','vendor/bridge/LICENSE','vendor/protocols/LICENSE','LICENSE','THIRD_PARTY_NOTICES.md')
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
$exe=Join-Path $output 'Polygate.exe'
Copy-Item -LiteralPath native/target/release/polygate-v2.exe -Destination $exe
$test=Start-Process -FilePath $exe -ArgumentList '--smoke' -WorkingDirectory $env:TEMP -Wait -PassThru -WindowStyle Hidden
if ($test.ExitCode -ne 0){throw "Preview smoke failed ($($test.ExitCode))"}
Get-FileHash -LiteralPath $exe | Select-Object -ExpandProperty Hash | Set-Content -LiteralPath "$exe.sha256" -Encoding ASCII
Write-Output "Verified local preview: $exe"
