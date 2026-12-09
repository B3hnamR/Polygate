param([Parameter(Mandatory=$true)][string]$ConfigPath, [switch]$NoLaunch, [switch]$Launch)
$ErrorActionPreference = 'Stop'
$config = $null
$replaced = $false
$incoming = $null
$backup = $null
$final = $null
$oldClosed = $false
function Get-UpdateHash([string]$File) {
  $stream = [IO.File]::OpenRead($File)
  $algorithm = [Security.Cryptography.SHA256]::Create()
  try { return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
  finally { $stream.Dispose(); $algorithm.Dispose() }
}
# The old app quits as soon as the helper reports it is ready, so it can be gone before, or while, this waits. A process that is already
# gone counts as closed; only one that is still running after the wait is a failure.
function Wait-ForOldApp([int]$ProcessId, [int]$TimeoutSeconds) {
  if ($ProcessId -le 0) { return }
  try { $oldApp = [Diagnostics.Process]::GetProcessById($ProcessId) }
  catch [ArgumentException] { return } # Already gone before the lookup.
  try {
    # Use the wait result, not a second PID lookup that could find a different process.
    if (!$oldApp.WaitForExit($TimeoutSeconds * 1000)) { throw 'The old app did not close in time.' }
  } finally { $oldApp.Dispose() }
}
try {
  $configFile = [IO.Path]::GetFullPath($ConfigPath)
  $stageDir = [IO.Path]::GetDirectoryName($configFile)
  $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
  if ([IO.Path]::GetDirectoryName($stageDir).TrimEnd('\') -ne $tempRoot -or ![IO.Path]::GetFileName($stageDir).StartsWith('polygate-update-')) { throw 'Invalid update staging folder.' }
  if ($Launch) {
    # Start-Process creates an independent Windows process. DETACHED_PROCESS can make Windows PowerShell exit before loading its script.
    $arguments = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', ('"' + $PSCommandPath + '"'), '-ConfigPath', ('"' + $configFile + '"'))
    Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList $arguments -WorkingDirectory $tempRoot -WindowStyle Hidden
    exit 0
  }
  # The config is UTF-8; Windows PowerShell 5.1 would read it as ANSI and garble a user name with non-English letters.
  $config = Get-Content -LiteralPath $configFile -Raw -Encoding UTF8 | ConvertFrom-Json
  $target = [IO.Path]::GetFullPath($config.target)
  $staged = [IO.Path]::GetFullPath($config.staged)
  $targetDir = [IO.Path]::GetDirectoryName($target)
  if ($staged -ne (Join-Path $stageDir 'update.exe') -or !$target.EndsWith('.exe', [StringComparison]::OrdinalIgnoreCase) -or $target.StartsWith($stageDir + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Invalid update executable path.' }
  if (!(Test-Path -LiteralPath $target -PathType Leaf) -or $config.expectedHash -notmatch '^[a-f0-9]{64}$') { throw 'The current executable or checksum is missing.' }
  if ((Get-UpdateHash $staged) -ne $config.expectedHash) { throw 'The downloaded update failed its checksum check.' }
  [IO.File]::WriteAllText((Join-Path $stageDir 'ready'), 'ready')
  if ($config.handshake) {
    for ($wait = 0; $wait -lt 150 -and !(Test-Path -LiteralPath (Join-Path $stageDir 'accepted')); $wait++) {
      if (Test-Path -LiteralPath (Join-Path $stageDir 'cancelled')) { throw 'Update handover was cancelled.' }
      Start-Sleep -Milliseconds 100
    }
    if ((Test-Path -LiteralPath (Join-Path $stageDir 'cancelled')) -or !(Test-Path -LiteralPath (Join-Path $stageDir 'accepted'))) { throw 'Update handover was not accepted.' }
  }
  Wait-ForOldApp $config.parentPid 45
  $oldClosed = $true
  $suffix = [guid]::NewGuid().ToString('N')
  $incoming = Join-Path $targetDir ('.polygate-incoming-' + $suffix + '.exe')
  # File.Replace can preserve timestamps from the old executable. Record when the backup was allocated, independently of file metadata.
  $backup = Join-Path $targetDir ('.polygate-backup-' + [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() + '-' + $suffix + '.exe')
  # Both resolved paths stay beside the exact portable executable selected by the main process.
  if ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($incoming)) -ne $targetDir -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($backup)) -ne $targetDir) { throw 'Invalid replacement paths.' }
  Copy-Item -LiteralPath $staged -Destination $incoming
  if ((Get-UpdateHash $incoming) -ne $config.expectedHash) { throw 'The copied update failed its checksum check.' }
  # The portable launcher can briefly hold the original file after Electron exits. Never kill another process.
  for ($attempt = 0; $attempt -lt 60; $attempt++) {
    try { [IO.File]::Replace($incoming, $target, $backup, $true); $replaced = $true; break }
    catch { if ($attempt -eq 59) { throw }; Start-Sleep -Milliseconds 500 }
  }
  # A portable build is named after its version (Polygate-0.5.1-Windows-x64.exe). After an update the file carries the new version, so its name does not
  # claim an old one. Any other name is left alone, and so is a file that already has the new name; a failed rename keeps the old name.
  $final = $target
  $named = [regex]::Match([IO.Path]::GetFileName($target), '^(Polygate-)\d+\.\d+\.\d+(-Windows-x64(?:-Full)?\.exe)$', [Text.RegularExpressions.RegexOptions]::IgnoreCase)
  if ($named.Success -and $config.version -match '^\d+\.\d+\.\d+$') {
    $renamed = Join-Path $targetDir ($named.Groups[1].Value + $config.version + $named.Groups[2].Value)
    if ($renamed -ne $target -and !(Test-Path -LiteralPath $renamed)) { try { Move-Item -LiteralPath $target -Destination $renamed; $final = $renamed } catch { $final = $target } }
  }
  try { [IO.File]::WriteAllText($config.resultPath, (@{ ok=$true; version=$config.version; path=$final } | ConvertTo-Json -Compress)) } catch { [Console]::Error.WriteLine('The update was installed but its result could not be written: ' + $_.Exception.Message) }
  # The update is already in place; a launch that fails must not roll it back.
  # The previous executable is kept until the new version confirms that its gateway and dashboard are up (it writes update-started.json
  # beside the result file). Only the helper that made this backup removes it on confirmation.
  $confirmed = $false
  if (!$NoLaunch) {
    $canConfirm = $false; $launched = $false
    try {
      $ack = Join-Path ([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($config.resultPath))) 'update-started.json'
      [IO.File]::Delete($ack)
      $canConfirm = $true
    } catch { [Console]::Error.WriteLine('The startup acknowledgement could not be cleared; the previous executable is kept.') }
    try { Remove-Item Env:POLYGATE_RELOCATED -ErrorAction SilentlyContinue; Start-Process -FilePath $final -WorkingDirectory $targetDir; $launched = $true } catch { [Console]::Error.WriteLine('The update was installed but the app could not be started: ' + $_.Exception.Message) }
    for ($wait = 0; $launched -and $canConfirm -and $wait -lt 360 -and !$confirmed; $wait++) {
      Start-Sleep -Milliseconds 500
      try { $started = Get-Content -LiteralPath $ack -Raw -Encoding UTF8 -ErrorAction Stop | ConvertFrom-Json; if ($started.version -eq $config.version -and $started.exe -and ([IO.Path]::GetFullPath([string]$started.exe) -eq [IO.Path]::GetFullPath($final))) { $confirmed = $true } } catch {}
    }
    if (!$confirmed) { [Console]::Error.WriteLine('The new version did not confirm that it started. The previous executable is kept at ' + $backup) }
  }
  if ($confirmed) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }
  foreach ($file in @($staged, $configFile, (Join-Path $stageDir 'ready'), (Join-Path $stageDir 'accepted'), (Join-Path $stageDir 'cancelled'), (Join-Path $stageDir 'launcher-error.log'), $PSCommandPath)) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
  Remove-Item -LiteralPath $stageDir -ErrorAction SilentlyContinue
} catch {
  $message = $_.Exception.Message
  [Console]::Error.WriteLine($message)
  # A failure after the rename: put the new name back first, so the rollback below finds the file where it replaced it.
  if ($replaced -and $final -and $final -ne $target -and (Test-Path -LiteralPath $final) -and !(Test-Path -LiteralPath $target)) { try { Move-Item -LiteralPath $final -Destination $target } catch {} }
  if ($replaced -and $backup -and (Test-Path -LiteralPath $backup)) {
    try { [IO.File]::Replace($backup, $target, $null, $true) } catch { $message += ' The previous executable is saved at ' + $backup }
  }
  if ($incoming -and (Test-Path -LiteralPath $incoming)) { Remove-Item -LiteralPath $incoming -Force -ErrorAction SilentlyContinue }
  if ($config -and $config.resultPath) {
    try { [IO.File]::WriteAllText($config.resultPath, (@{ ok=$false; error=('The update could not finish: ' + $message); version=$config.version } | ConvertTo-Json -Compress)) } catch {}
  }
  if (!$NoLaunch -and $oldClosed -and $config -and (Test-Path -LiteralPath $config.target)) { Remove-Item Env:POLYGATE_RELOCATED -ErrorAction SilentlyContinue; Start-Process -FilePath $config.target -WorkingDirectory ([IO.Path]::GetDirectoryName($config.target)) }
  exit 1
}
