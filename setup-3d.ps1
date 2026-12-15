# Środowisko 3D (TripoSR, licencja MIT): venv z PyTorch CUDA 12.8 (obsługuje Blackwell), klon TripoSR, wagi.
# Nie wymaga admina. Pobiera ok. 6 GB (torch, wagi, dino). Wymaga Pythona 3.10-3.12 w PATH i gita.
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot 'dist\3d'
New-Item -ItemType Directory -Force $root | Out-Null
Set-Location $root
if (-not (Test-Path TripoSR)) { git clone --depth 1 https://github.com/VAST-AI-Research/TripoSR.git }
if (-not (Test-Path venv)) { python -m venv venv }
$py = Join-Path $root 'venv\Scripts\python.exe'
& $py -m pip install --upgrade pip -q
& $py -m pip install torch==2.11.0 --index-url https://download.pytorch.org/whl/cu128 -q
& $py -m pip install omegaconf einops "transformers==4.46.3" trimesh huggingface_hub pillow numpy scikit-image imageio fast-simplification scipy xatlas -q
Copy-Item (Join-Path $PSScriptRoot 'tools\tripo_run.py') $root -Force
$env:HF_HOME = Join-Path $root 'hf'
& $py -c "from huggingface_hub import hf_hub_download as d; [d('stabilityai/TripoSR', f) for f in ('config.yaml','model.ckpt')]; from transformers import ViTModel; ViTModel.from_pretrained('facebook/dino-vitb16')"
& $py -c "import torch; print('torch', torch.__version__, 'cuda', torch.cuda.is_available())"
