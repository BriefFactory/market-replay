param([Parameter(ValueFromRemainingArguments=$true)][string[]]$JournalArgs)
$ErrorActionPreference='Stop'
$cargo=Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe'
Push-Location -LiteralPath $PSScriptRoot
try {
    & $cargo run --release --locked --no-default-features --features journal --bin market-journal --quiet -- @JournalArgs
    $result=$LASTEXITCODE
} finally {Pop-Location}
exit $result
