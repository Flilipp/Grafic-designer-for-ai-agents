# Buduje release i składa folder dist\ (exe + worker + skrypty Pythona). Modele i binarki sd trafiają do dist\models i dist\bin.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
cargo build --release
if ($LASTEXITCODE) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force dist, dist\models\checkpoints, dist\models\loras, dist\models\vae, dist\models\text_encoders, dist\models\upscale, dist\models\video | Out-Null
Copy-Item target\release\truchan.exe, target\release\truchan-worker.exe dist\ -Force
# skrypty środowiska 3D (model 3D i wycinanie tła); sam venv tworzy setup-3d.ps1
if (Test-Path dist\3d) { Copy-Item tools\tripo_run.py, tools\cutout.py dist\3d -Force }
Write-Host "Gotowe: $PSScriptRoot\dist\truchan.exe"
