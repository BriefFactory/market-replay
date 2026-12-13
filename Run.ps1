param([Parameter(ValueFromRemainingArguments=$true)][string[]]$ReplayArgs)
$ErrorActionPreference = 'Stop'
if ($ReplayArgs.Count -gt 0 -and $ReplayArgs[0] -eq 'verify-backup-file') {
    $verifyArgs = @($ReplayArgs | Select-Object -Skip 1)
    & python (Join-Path $PSScriptRoot 'scripts/verify_backup_file.py') @verifyArgs
    exit $LASTEXITCODE
}
if ($ReplayArgs.Count -eq 1 -and $ReplayArgs[0] -eq 'review') {
    Invoke-Item -LiteralPath (Join-Path $PSScriptRoot 'web/index.html')
    return
}
if ($ReplayArgs.Count -gt 0 -and $ReplayArgs[0] -eq 'archive-release') {
    $archiveArgs = @($ReplayArgs | Select-Object -Skip 1)
    & python (Join-Path $PSScriptRoot 'scripts/archive_release.py') @archiveArgs --binary (Join-Path $PSScriptRoot 'target/release/restore-verify.exe')
    exit $LASTEXITCODE
}
$cargo = Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'
if (-not (Test-Path -LiteralPath $cargo)) { throw 'Install Rust with rustup first; see README.md.' }
Push-Location -LiteralPath $PSScriptRoot
try {
    & $cargo run --release --locked --quiet -- @ReplayArgs
    $result = $LASTEXITCODE
} finally { Pop-Location }
exit $result
