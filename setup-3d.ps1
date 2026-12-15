# Środowisko 3D i wycinania tła: venv z PyTorch CUDA 12.8 (obsługuje Blackwell), klon TripoSR (MIT), wagi,
# ONNX Runtime i model segmentacji ISNet (Apache-2.0). Nie wymaga admina. Pobiera ok. 6,5 GB.
# Wymaga Pythona 3.10-3.12 w PATH i gita.
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot 'dist\3d'
New-Item -ItemType Directory -Force $root | Out-Null
Set-Location $root
if (-not (Test-Path TripoSR)) { git clone --depth 1 https://github.com/VAST-AI-Research/TripoSR.git }
if (-not (Test-Path venv)) { python -m venv venv }
$py = Join-Path $root 'venv\Scripts\python.exe'
& $py -m pip install --upgrade pip -q
& $py -m pip install torch==2.11.0 --index-url https://download.pytorch.org/whl/cu128 -q
& $py -m pip install omegaconf einops "transformers==4.46.3" trimesh huggingface_hub pillow numpy scikit-image imageio fast-simplification scipy xatlas onnxruntime -q
Copy-Item (Join-Path $PSScriptRoot 'tools\tripo_run.py'), (Join-Path $PSScriptRoot 'tools\cutout.py') $root -Force

# Model segmentacji do wycinania tła (ISNet general use, ok. 170 MB); suma kontrolna przypięta
$onnx = Join-Path $root 'models\isnet-general-use.onnx'
New-Item -ItemType Directory -Force (Split-Path $onnx) | Out-Null
if (-not (Test-Path $onnx)) { Invoke-WebRequest 'https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx' -OutFile $onnx }
$want = '60920E99C45464F2BA57BEE2AD08C919A52BBF852739E96947FBB4358C0D964A'
if ((Get-FileHash $onnx -Algorithm SHA256).Hash -ne $want) { Remove-Item $onnx; throw 'Suma SHA-256 modelu isnet-general-use.onnx nie zgadza się' }

$env:HF_HOME = Join-Path $root 'hf'
& $py -c "from huggingface_hub import hf_hub_download as d; [d('stabilityai/TripoSR', f) for f in ('config.yaml','model.ckpt')]; from transformers import ViTModel; ViTModel.from_pretrained('facebook/dino-vitb16')"
& $py -c "import torch, onnxruntime; print('torch', torch.__version__, 'cuda', torch.cuda.is_available(), '| onnxruntime', onnxruntime.__version__)"
