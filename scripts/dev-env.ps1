# Puts the portable Rust toolchain and the MinGW-w64 linker on PATH for this shell.
# Usage:  . .\scripts\dev-env.ps1
$cargo = Join-Path $env:USERPROFILE ".cargo\bin"
$mingw = Join-Path $env:USERPROFILE ".local\mingw64\bin"

foreach ($p in @($cargo, $mingw)) {
    if (-not (Test-Path $p)) {
        Write-Warning "missing toolchain path: $p"
        continue
    }
    if ($env:PATH -notlike "*$p*") {
        $env:PATH = "$p;$env:PATH"
    }
}

Write-Host "cargo: $((Get-Command cargo -ErrorAction SilentlyContinue).Source)"
Write-Host "gcc:   $((Get-Command gcc   -ErrorAction SilentlyContinue).Source)"
