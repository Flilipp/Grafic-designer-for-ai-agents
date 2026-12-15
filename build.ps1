# Buduje release i składa folder dist\ (exe + worker). Modele i binarki sd trafiają do dist\models i dist\bin.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
cargo build --release
if ($LASTEXITCODE) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force dist, dist\models\checkpoints, dist\models\loras, dist\models\vae, dist\models\text_encoders, dist\models\upscale | Out-Null
Copy-Item target\release\truchan.exe, target\release\truchan-worker.exe dist\ -Force
if (Test-Path distd) { Copy-Item tools	ripo_run.py distd -Force }
Write-Host "Gotowe: $PSScriptRoot\dist\truchan.exe"
