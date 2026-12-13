param([Parameter(ValueFromRemainingArguments=$true)][string[]]$LabArgs)
$ErrorActionPreference='Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    & "$env:USERPROFILE/.cargo/bin/cargo.exe" run --release --locked --no-default-features --features lab --bin market-lab --quiet -- @LabArgs
    $result=$LASTEXITCODE
} finally {Pop-Location}
exit $result
