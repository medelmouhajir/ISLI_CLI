$ErrorActionPreference = "Stop"
Write-Host "Installing my-isli..." -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "Rust/Cargo not found. Install from https://rustup.rs first."
}
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
cargo install --path (Join-Path $root "crates\isli-cli") --force
Write-Host "`nLaunching setup wizard..." -ForegroundColor Green
my-isli setup
