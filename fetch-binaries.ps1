# Pobiera gotowe binarki stable-diffusion.cpp (CUDA 12, Vulkan, CPU) do dist\bin. Pyta o zgodę przed pobraniem.
# -ListOnly: tylko pokazuje, co by pobrał.
param([switch]$ListOnly)
$ErrorActionPreference = 'Stop'
$rel = Invoke-RestMethod 'https://api.github.com/repos/leejet/stable-diffusion.cpp/releases/latest' -Headers @{ 'User-Agent' = 'truchan-setup' }
Write-Host "Wydanie: $($rel.tag_name)"
$want = @{
  'sd-cuda'   = 'win.*cuda12.*x64|cuda12.*win.*x64'
  'sd-vulkan' = 'win.*vulkan.*x64'
  'sd-cpu'    = 'win.*cpu.*x64'
}
$pick = @{}
foreach ($k in $want.Keys) {
  $a = $rel.assets | Where-Object { $_.name -match $want[$k] -and $_.name -notmatch 'cudart' } | Select-Object -First 1
  if ($a) { $pick[$k] = $a; Write-Host ("{0,-10} {1} ({2:N0} MB)" -f $k, $a.name, ($a.size/1MB)) } else { Write-Host "$k : brak pasującego pliku" }
}
$cudart = $rel.assets | Where-Object { $_.name -match 'cudart.*(cu12|cuda12)' } | Select-Object -First 1
if ($cudart) { Write-Host "cudart     $($cudart.name)" }
Write-Host "`nWszystkie pliki wydania:"; $rel.assets.name
if ($ListOnly -or -not $pick.Count) { return }
if ((Read-Host "Pobrać powyższe pliki z github.com do dist\bin? (t/N)") -ne 't') { return }
$bin = Join-Path $PSScriptRoot 'dist\bin'
foreach ($k in $pick.Keys) {
  $zip = Join-Path $env:TEMP $pick[$k].name
  Invoke-WebRequest $pick[$k].browser_download_url -OutFile $zip
  Expand-Archive $zip (Join-Path $bin $k) -Force
}
if ($cudart -and $pick['sd-cuda']) {
  $zip = Join-Path $env:TEMP $cudart.name
  Invoke-WebRequest $cudart.browser_download_url -OutFile $zip
  Expand-Archive $zip (Join-Path $bin 'sd-cuda') -Force
}
Write-Host "Gotowe. Sprawdź: dist\bin\sd-cuda\sd.exe --help"
