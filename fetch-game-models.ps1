# Pobiera modele do zestawów gier: Wan 2.2 TI2V 5B (animacje), FLUX.2 klein 4B (warianty obiektu)
# i Qwen3-VL 4B z llama-server (plan gry i zgodność obrazu z opisem). Pyta o zgodę.
# -Small: mocniej skompresowane modele (animacje ok. 8,5 GB, warianty ok. 5,3 GB), trochę niższa jakość.
# -Only animation | variants | assistant: tylko jedna część. -ListOnly: tylko pokazuje, co by pobrał.
param([ValidateSet('all', 'animation', 'variants', 'assistant')][string]$Only = 'all', [switch]$Small, [switch]$ListOnly, [switch]$Yes)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # pasek postępu wielokrotnie spowalnia duże pobierania w PowerShell 5
$models = Join-Path $PSScriptRoot 'dist\models'
$hf = 'https://huggingface.co'
$files = @(
  @{ Part = 'animation'; Dir = 'video';         GB = 5.4;  Url = "$hf/QuantStack/Wan2.2-TI2V-5B-GGUF/resolve/main/Wan2.2-TI2V-5B-Q8_0.gguf" },
  @{ Part = 'animation'; Dir = 'vae';           GB = 1.4;  Url = "$hf/Comfy-Org/Wan_2.2_ComfyUI_Repackaged/resolve/main/split_files/vae/wan2.2_vae.safetensors" },
  @{ Part = 'animation'; Dir = 'text_encoders'; GB = 6.0;  Url = "$hf/city96/umt5-xxl-encoder-gguf/resolve/main/umt5-xxl-encoder-Q8_0.gguf" },
  @{ Part = 'variants';  Dir = 'checkpoints';   GB = 4.3;  Url = "$hf/leejet/FLUX.2-klein-4B-GGUF/resolve/main/flux-2-klein-4b-Q8_0.gguf" },
  @{ Part = 'variants';  Dir = 'vae';           GB = 0.34; Url = "$hf/Comfy-Org/flux2-klein-4B/resolve/main/split_files/vae/flux2-vae.safetensors" },
  @{ Part = 'variants';  Dir = 'text_encoders'; GB = 8.0;  Url = "$hf/Comfy-Org/flux2-klein-4B/resolve/main/split_files/text_encoders/qwen_3_4b.safetensors" },
  @{ Part = 'assistant'; Dir = 'assistant';     GB = 2.5;  Url = "$hf/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/Qwen3VL-4B-Instruct-Q4_K_M.gguf" },
  @{ Part = 'assistant'; Dir = 'assistant';     GB = 0.45; Url = "$hf/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/mmproj-Qwen3VL-4B-Instruct-Q8_0.gguf" }
)
if ($Small) {
  # mniejsze odpowiedniki największych plików; oba VAE zostają te same
  $files[0].GB = 3.43; $files[0].Url = "$hf/QuantStack/Wan2.2-TI2V-5B-GGUF/resolve/main/Wan2.2-TI2V-5B-Q4_K_M.gguf"
  $files[2].GB = 3.66; $files[2].Url = "$hf/city96/umt5-xxl-encoder-gguf/resolve/main/umt5-xxl-encoder-Q4_K_M.gguf"
  $files[3].GB = 2.46; $files[3].Url = "$hf/leejet/FLUX.2-klein-4B-GGUF/resolve/main/flux-2-klein-4b-Q4_0.gguf"
  $files[5].GB = 2.5;  $files[5].Url = "$hf/unsloth/Qwen3-4B-GGUF/resolve/main/Qwen3-4B-Q4_K_M.gguf"
}
$files = $files | Where-Object { $Only -eq 'all' -or $_.Part -eq $Only }

$todo = @()
foreach ($f in $files) {
  $f.Path = Join-Path (Join-Path $models $f.Dir) (Split-Path $f.Url -Leaf)
  $have = Test-Path $f.Path
  Write-Host ("{0,-10} {1,5} GB  {2}{3}" -f $f.Part, $f.GB, $f.Path, $(if ($have) { '  (już jest)' } else { '' }))
  if (-not $have) { $todo += $f }
}
# program, który uruchamia Qwen3-VL (na procesorze, więc nie zajmuje pamięci karty)
$llama = Join-Path $PSScriptRoot 'dist\bin\llama'
$needLlama = ($Only -in 'all', 'assistant') -and -not (Test-Path (Join-Path $llama 'llama-server.exe'))
if ($needLlama) { Write-Host 'assistant   llama-server (kilkadziesiąt MB) z github.com/ggml-org/llama.cpp' }
if (-not $todo.Count -and -not $needLlama) { Write-Host 'Wszystkie pliki są na miejscu.'; return }
$sum = ($todo | ForEach-Object { $_.GB } | Measure-Object -Sum).Sum
Write-Host ("Do pobrania: ok. {0:N1} GB z huggingface.co" -f $sum)
if ($ListOnly) { return }
if (-not $Yes -and (Read-Host 'Pobrać? (t/N)') -ne 't') { return }
foreach ($f in $todo) {
  New-Item -ItemType Directory -Force (Split-Path $f.Path) | Out-Null
  Write-Host "Pobieram $(Split-Path $f.Path -Leaf)..."
  # .part: przerwane pobieranie nie zostawia pliku, który aplikacja wzięłaby za gotowy model; -C - wznawia
  & curl.exe -L --fail --retry 3 -C - -o "$($f.Path).part" $f.Url
  if ($LASTEXITCODE) { throw "Nie udało się pobrać $($f.Url) (kod $LASTEXITCODE)" }
  Move-Item "$($f.Path).part" $f.Path -Force
}
if ($needLlama) {
  $rel = Invoke-RestMethod 'https://api.github.com/repos/ggml-org/llama.cpp/releases/latest' -Headers @{ 'User-Agent' = 'truchan-setup' }
  $a = $rel.assets | Where-Object { $_.name -match 'bin-win-cpu-x64\.zip$' } | Select-Object -First 1
  if (-not $a) { throw 'W najnowszym wydaniu llama.cpp nie ma pliku bin-win-cpu-x64.zip' }
  $zip = Join-Path $env:TEMP $a.name
  Invoke-WebRequest $a.browser_download_url -OutFile $zip
  $want = "$($a.digest)" -replace '^sha256:', ''
  if ($want -and (Get-FileHash $zip -Algorithm SHA256).Hash -ne $want.ToUpper()) { Remove-Item $zip; throw "Suma SHA-256 nie zgadza się dla $($a.name)" }
  Expand-Archive $zip $llama -Force
  Remove-Item $zip
}
Write-Host 'Gotowe.'
