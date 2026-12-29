#!/usr/bin/env pwsh
# Pre-commit hook for Ferrous Studio
# Runs all gates before allowing a commit

Write-Host "Running pre-commit checks..." -ForegroundColor Cyan

$failed = $false

# 1. Check formatting
Write-Host "1. Checking formatting..." -ForegroundColor Yellow
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ Formatting check failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ Formatting OK" -ForegroundColor Green
}

# 2. Check clippy
Write-Host "2. Running clippy..." -ForegroundColor Yellow
cargo clippy --workspace --all-targets --locked -- -D warnings
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ Clippy check failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ Clippy OK" -ForegroundColor Green
}

# 3. Check doc claims
Write-Host "3. Checking doc claims..." -ForegroundColor Yellow
pwsh -File tools/check-doc-claims.ps1
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ Doc claims check failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ Doc claims OK" -ForegroundColor Green
}

# 4. Check links
Write-Host "4. Checking links..." -ForegroundColor Yellow
python tools/check_links.py
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ Links check failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ Links OK" -ForegroundColor Green
}

# 5. Check file sizes
Write-Host "5. Checking file sizes..." -ForegroundColor Yellow
pwsh -File tools/check-file-size.ps1
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ File size check failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ File sizes OK" -ForegroundColor Green
}

# 6. Update CODE-MAP
Write-Host "6. Updating CODE-MAP..." -ForegroundColor Yellow
python tools/generate-code-map.py
if ($LASTEXITCODE -ne 0) {
    Write-Host "   ❌ CODE-MAP generation failed" -ForegroundColor Red
    $failed = $true
} else {
    Write-Host "   ✅ CODE-MAP updated" -ForegroundColor Green
}

# Summary
if ($failed) {
    Write-Host "`n❌ Pre-commit checks failed. Please fix the issues above." -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n✅ All pre-commit checks passed!" -ForegroundColor Green
    exit 0
}