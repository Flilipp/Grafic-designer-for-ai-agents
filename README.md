# Truchan

Natywna aplikacja Windows (Rust, egui) do lokalnego generowania grafik pod gry. Steruje nią GUI albo agent AI przez MCP.
Inferencję robi gotowy `stable-diffusion.cpp` (CUDA 12 / Vulkan / CPU) w osobnym procesie.

## Architektura
- `truchan.exe`: GUI, serwer MCP (stdio i HTTP/SSE), manifest zasobów, testy.
- `truchan-worker.exe`: proces roboczy. Uruchamia `sd.exe` jako proces potomny. OOM albo crash `sd.exe` kończy się błędem w odpowiedzi, a okno i sesja MCP żyją dalej. Komunikacja: JSON lines przez stdin/stdout workera.
- Sprzęt jest wykrywany przy każdym starcie (NVML, bez CUDA Toolkit). Profil: ≤7 GB LowVram, ≤14 GB Balanced, więcej Max. Bez NVIDII: wariant CPU/Vulkan `sd`.

## Budowanie i uruchomienie
```powershell
powershell -ExecutionPolicy Bypass -File build.ps1            # składa dist\
powershell -ExecutionPolicy Bypass -File fetch-binaries.ps1   # pobiera sd.cpp do dist\bin (pyta o zgodę; -ListOnly = tylko lista)
dist\truchan.exe            # GUI (+ MCP HTTP w tle, port z config.json, domyślnie 8765)
dist\truchan.exe --run-tests
```
Modele, binarki `sd`, dane i środowisko 3D leżą w **katalogu domowym** aplikacji. Wybór: zmienna `TRUCHAN_HOME`; w przeciwnym razie folder z exe, gdy są w nim `models` albo `config.json`; w przeciwnym razie `dist\` obok `target\`. Dzięki temu działa też uruchomienie prosto z `target\release\truchan.exe` po `cargo build`. Przy błędzie „brak modeli w ...” sprawdź, jaki katalog domowy podaje komunikat. Worker (`truchan-worker.exe`) jest zawsze brany z tego samego folderu co uruchomiony exe. Zamknij aplikację przed ponownym `cargo build` lub `build.ps1`: Windows nie pozwala nadpisać działającego pliku exe.

## Modele
Wrzuć pliki do `dist\models\`:
- `checkpoints\` – `.safetensors` (SD 1.5, SDXL, SDXL-Turbo...) lub `.gguf` (Flux).
- `.gguf` (Flux) wymaga też `vae\ae.safetensors` oraz `text_encoders\clip_l*` i `t5xxl*`.
- `video\` – model wideo do animacji (Wan 2.2 TI2V 5B).
- `loras\` – LoRA, wołane w prompcie składnią `<lora:nazwa:0.8>`.
Modele destylowane (nazwa zawiera `schnell`, `turbo`, `lightning`, `lcm`, `hyper`) dostają 4 kroki i cfg 1.0.
Sprawdź licencję modelu przed użyciem komercyjnym.

Przetestowane na RTX 5070 Ti: `flux1-schnell-Q4_K_S.gguf` (city96/FLUX.1-schnell-gguf), `clip_l` i `t5xxl_fp16` (comfyanonymous/flux_text_encoders), `ae.safetensors`.
`ae.safetensors` z oficjalnego repo BFL wymaga logowania (401); działa publiczna kopia `Comfy-Org/Lumina_Image_2.0_Repackaged/split_files/vae/ae.safetensors`.
Upscale: `models\upscale\RealESRGAN_x4plus.pth` (github.com/xinntao/Real-ESRGAN, release v0.1.0).

## Serwer sd (model ładowany raz)
Generowanie idzie przez działający `sd-server` zamiast uruchamiania `sd-cli` przy każdym obrazie. Pierwszy obraz ładuje model (około 15 s), kolejne trwają 1-2 s (szkic FLUX 512 px). Wynik jest piksel w piksel taki sam jak z `sd-cli` dla tego samego seeda.
- Serwer słucha tylko na 127.0.0.1 z losowym kluczem API (plik tymczasowy, kasowany po starcie). Log: `%TEMP%\truchan-sd-server.log`.
- Zmiana modelu, kafelkowania (`tileable`) albo ControlNet restartuje serwer (ładowanie od nowa); `hires`, img2img i zwykłe zmiany promptu nie.
- Serwer trzyma w VRAM około 14 GB (FLUX Q4 + T5 fp16). Po `sd_server_idle_secs` bezczynności (domyślnie 300) zwalnia wagi (proces zostaje, VRAM wraca do ~2 GB), a następny obraz ładuje je z powrotem. `upscale_asset` i `generate_model_3d` zatrzymują serwer przed startem, żeby mieć VRAM.
- Wiele procesów aplikacji (GUI, agent przez stdio, serwer HTTP) dzieli jeden serwer, jeśli konfiguracja modelu jest ta sama, więc model nie ładuje się do VRAM dwa razy. Gdy proces chce innego modelu, bierze blokadę przełączania, czeka aż inne procesy skończą swoje zlecenia (nikomu nie zabija pracy w toku), zatrzymuje cudzy serwer i startuje własny. Zawsze działa najwyżej jeden serwer, więc VRAM się nie podwaja; płacisz tylko ponownym ładowaniem modelu (15-20 s) przy przełączeniu. Cudzy proces jest zabijany wyłącznie wtedy, gdy odpowiada kluczem z rejestru i jest to `sd-server.exe`.
- LoRA: `<lora:nazwa:waga>` w prompcie (pliki w `models\loras`) działa tak samo przez serwer i `sd-cli`. Serwer sam ignoruje znaczniki, więc worker zamienia je na pole `lora` zlecenia. Brakująca LoRA jest pomijana, a odpowiedź ma o tym ostrzeżenie w `warnings`. Parametr `cfg` w `generate_asset` zmienia guidance (np. 1.5 dla LCM-LoRA).
- Gdy serwer nie wystartuje albo zawiedzie, aplikacja wraca do `sd-cli`; odpowiedź ma wtedy `engine: "cli (serwer: powód)"`. Wyłączenie: `"use_sd_server": false` w `config.json` obok exe.
- Opcje w `config.json`: `use_sd_server` (domyślnie `true`), `sd_server_idle_secs` (domyślnie `300`).

## Obiekty bez tła
`generate_asset` z `transparent: true` (w GUI pole „bez tła (przezroczysty PNG)”) zwraca PNG RGBA z wyciętym obiektem. Do promptu dochodzi „isolated on a plain white background”, potem model segmentacji **ISNet** (Apache-2.0, ONNX Runtime na CPU, około 1 s) wycina obiekt, a kolory brzegów są „wylewane” z wnętrza, żeby na ciemnym tle nie było jasnej obwódki. Oryginał z tłem zostaje obok jako `source.png` (`source_path` w manifeście). `image.png` jest wtedy obrazem z alfą, a miniatura i `upscale_asset` zachowują przezroczystość (ESRGAN powiększa RGB, alfa jest skalowana osobno).
- Model segmentacji instaluje `setup-3d.ps1` (razem ze środowiskiem 3D). Bez niego aplikacja wycina tło kolorem i zalewaniem od krawędzi, co działa tylko dla jednolitego tła, a odpowiedź informuje o użytej metodzie (`cutout`).
- Maska jest czyszczona: oderwane, słabe fragmenty znikają, małe dziury w obiekcie są wypełniane, duże (ucho kubka) zostają.
- Jeśli wycięcie się nie uda (obiekt zajmuje poniżej 0,5% albo ponad 97% kadru), zostaje obraz z tłem i ostrzeżenie w `warnings`; generacja nie przepada.
- Nie dotyczy stylu `texture`. `process_game_asset` z `alpha` i `seamless` odmawia dla zasobów, które już są bez tła. `generate_model_3d` korzysta z tej samej maski.
- Ograniczenia: białe obiekty na białym tle model rozpoznaje gorzej (wypełnianie dziur łata większość takich przypadków); cienie i elementy sceny przy obiekcie mogą zostać w masce jako szary kształt.

## Zestawy do gry (animacje, warianty, kafelki)
Zakładka „Zestawy do gry” albo narzędzia MCP. Przykład dla tower defense: `generate_asset` (wieża lub postać, `transparent: true`), potem `generate_variants` (poziomy ulepszeń), `generate_animation` (chód wroga) i `generate_tileset` (droga na trawie).

Modele pobiera (po zgodzie) skrypt, razem około 28 GB. Kafelki działają bez nich, a obrazy, warianty i animacje z póz można też robić przez API, bez modeli na dysku (niżej).
```powershell
powershell -ExecutionPolicy Bypass -File fetch-game-models.ps1                  # -ListOnly = tylko lista
powershell -ExecutionPolicy Bypass -File fetch-game-models.ps1 -Only animation  # albo: variants, assistant
powershell -ExecutionPolicy Bypass -File fetch-game-models.ps1 -Small           # mało miejsca: animacje 8,5 GB, warianty 5,3 GB
```
Potrzebna jest aktualna wersja `stable-diffusion.cpp` (`fetch-binaries.ps1`), bo starsze nie zapisują wideo jako klatek PNG.

**Animacja (`generate_animation`).** Folder zasobu zawiera `frames\`, `sheet.png`, `sheet.json` (układ Aseprite) i `preview.gif`, a wszystkie klatki mają ten sam kadr. Są dwie metody (`method`, domyślnie `auto`):
- `poses`: FLUX.2 klein rysuje każdą klatkę jako nową pozę tej samej postaci. Najlepiej trzyma wygląd i nie wymaga modelu wideo. Chód ma gotowe 6 klatek pełnego kroku (4 nowe pozy i dwa razy obraz źródłowy), bieg 5 (3 nowe pozy), atak 4 (3 nowe pozy). Przy ataku nazwij broń w `motion`, np. `swinging a wooden club`: przy samym „weapon” model wymyślił miecz. Model nie rozumie poleceń „lewa noga” i „prawa noga”, więc sprawdź na podglądzie, czy nogi się zmieniają. Dla innych ruchów podaj listę `poses`: po angielsku, jedna poza na klatkę, z opisem rąk, nóg i tułowia (`@source` wstawia obraz źródłowy bez zmian). Gdy model zmienia szczegół (w próbie dorysował but bosemu goblinowi), wpisz go w `keep`, np. `bare feet on both legs`.
- `video`: Wan 2.2 TI2V 5B robi krótkie wideo na jednolitym tle, a aplikacja wybiera klatki i wycina tło razem z cieniem. Pasuje do płynnych ruchów i efektów. Wygląd postaci trochę się zmienia; kolory są dopasowywane do obrazu źródłowego.
- `loop` (domyślnie włączone) w metodzie `video` szuka miejsca, w którym ruch się powtarza, i tam zszywa pętlę (`video_range` w odpowiedzi). Dla ataku albo śmierci ustaw `false`.
- `auto` wybiera pozy dla chodu, biegu, ataku i własnej listy `poses`, a wideo dla reszty.

**Warianty (`generate_variants`).** FLUX.2 klein dostaje obraz z biblioteki jako wzorzec i rysuje ten sam obiekt w nowej wersji. Gotowe listy: `upgrade_levels`, `directions_4`, `directions_8`; można też podać własne opisy. To samo daje `generate_asset` z referencją `mode: "subject"`. Dodanie tego modelu nie zmienia modelu domyślnego.

**Kafelki (`generate_tileset`).** Z dwóch tekstur powstaje 16 kafelków: `path` (droga) albo `terrain` (brzeg dwóch terenów). Kształt granicy liczy program, a nie model AI, więc sąsiednie kafelki zawsze się łączą. Numer kafelka to suma: dla `path` boki z drogą (góra 1, prawo 2, dół 4, lewo 8), dla `terrain` rogi z drugim terenem (lewy górny 1, prawy górny 2, prawy dolny 4, lewy dolny 8). `sample_map.png` pokazuje przykładową mapę.

**Kontrola jakości.** Każdy obiekt bez tła, wariant i animacja jest sprawdzany po wygenerowaniu. Gdy program wykryje wadę, robi kolejną próbę z innym seedem i zostawia najlepszą (`attempts`, 1..5; domyślnie 2, a przy podanym seedzie 1). Wynik jest w `asset.quality` (`passed`, `issues`), a nieudane próby są usuwane.
- Wykrywa: obiekt ucięty przez krawędź, dwa obiekty zamiast jednego, wariant prawie taki sam jak wzorzec, widok, który nie został obrócony, postać stojącą w miejscu, prawie powtórzoną pozę, zabrudzone tło i skok w miejscu zapętlenia.
- **Zgodność z opisem** sprawdza osobny model, który ogląda obrazy: Qwen3-VL 4B na dysku (`-Only assistant`, 3 GB, działa na procesorze) albo Gemma 4 przez API Cloudflare. Program wybiera z opisu do 6 widocznych cech i pyta o każdą osobno, np. „The goblin holds a wooden club”. Brak cechy to wada, więc obraz jest robiony ponownie. Sprawdzone cechy są w `quality.checked`; własną listę podasz w `checks` (`[]` wyłącza sprawdzanie). W klatkach animacji sprawdzane jest tylko `keep`, bo w pozie broń bywa zasłonięta. Bez tego modelu program działa jak dotąd, tylko nie ocenia zgodności.
- Nie wykrywa: błędów anatomii, stylu, porównań („większy niż”) i ujęcia. To musi ocenić agent albo człowiek na podglądzie.

**Plan gry** (zakładka „Plan gry” albo `make_game_plan`, `get_game_plan`, `run_game_plan`). Z opisu gry powstaje lista: obiekty, kafelki mapy, poziomy ulepszeń i animacje, a program robi je po kolei. Listę układa ten sam model co wyżej; agent może podać własną w `items`. Przed uruchomieniem przejrzyj ją: model 4B dobrze czyta opisy po angielsku, a z polskich gubi szczegóły. Plan leży w `data\plans\` i pamięta gotowe obrazy, więc po przerwaniu, błędzie albo wyczerpaniu limitu API uruchom go ponownie: zrobi tylko to, czego brakuje. Nieudana pozycja nie zatrzymuje reszty.

**Praca w tle** (`start_job`, `get_jobs`, `cancel_job`; w oknie pasek na dole). Zadania idą po kolei, pokazują liczbę gotowych obrazów, bieżący krok i szacowany czas. Przerwanie zabija trwające liczenie, a ukończone obrazy zostają. Po przerwaniu model ładuje się od nowa. Kolejka znika po zamknięciu programu; plan gry można wtedy uruchomić ponownie.

**API Cloudflare zamiast własnej karty.** W Ustawieniach podaj numer konta i klucz z uprawnieniem Workers AI (albo zmienne `CLOUDFLARE_ACCOUNT_ID` i `CLOUDFLARE_API_TOKEN`). Na liście modeli pojawi się `cloudflare-flux-2-klein-4b`, używany, gdy nie ma modelu na dysku.
- Działają: obrazy, warianty, animacje z póz, kafelki, plan gry i zgodność z opisem. Nie działają: animacja z wideo, modele 3D, ControlNet, LoRA i `hires_scale`.
- Darmowy limit to 10 000 jednostek („neuronów”) dziennie, a obraz z jednym wzorcem kosztuje około 110-125, czyli wychodzi około 80-90 obrazów dziennie razem z powtórkami (cennik z grudnia 2026). Małe obrazy kosztują tyle co 1 megapiksel, więc program zamawia większe i zmniejsza.
- **Opłaty:** na darmowym planie Cloudflare po limicie zwraca błąd, ale na płatnym dolicza nadwyżkę do rachunku. Dlatego program sam liczy zużycie i staje na 9000 jednostkach dziennie (limit zmienisz w Ustawieniach, stan pokazuje `get_system_capabilities.cloudflare_usage`). Nie widzi zużycia innych programów na tym samym koncie.
- Filtr treści API odrzuca czasem zwykłe postacie (w próbie orka bez koszuli). Program próbuje do 3 razy z innym seedem, a potem radzi zmienić opis.
- API przyjmuje wzorce mniejsze niż 512x512 px, więc drobne szczegóły obiektu mogą się bardziej zmieniać niż lokalnie.
- Opisy i obrazy wzorcowe są wysyłane do Cloudflare. Klucz leży w `cloudflare.json` obok danych programu, poza repozytorium.

Stan zgodności z opisem i planu: Qwen3-VL 4B sprawdzono na obrazach FLUX.2 klein z próby; pytany o wszystkie cechy naraz ocenił poprawnie 37 z 38 (odrzucił m.in. miecz zamiast pałki), około 8 s na obraz na 4 rdzeniach. To mała próba: jeden goblin i jedna wieża. Cały plan (6 pozycji, z wyczerpaniem limitu i wznowieniem) przeszedł przez program z podstawionym serwerem API i gotowymi obrazami. Prawdziwe API Cloudflare sprawdzono 2026-12-28: z polskiego opisu tower defense powstało 14 z 15 pozycji (postacie, wieże z poziomami, chód, atak i kafelki), a obraz trwał kilka sekund; chodu orka nie przepuścił filtr treści. W pojedynczych klatkach zdarzał się drugi sztylet albo dorysowany ogon. Program łączył się wtedy przez lokalny przekaźnik, więc bezpośrednie połączenie z Windows nie jest sprawdzone, tak samo jak wygląd zakładki „Plan gry” i skrypt pobierania `assistant`.

Stan: kafelki są sprawdzone testami. FLUX.2 klein 4B (Q4) i FastWan 2.2 5B sprawdzono na procesorze, uruchamiając `sd-cli` osobno, a klatki wideo wycięła i złożyła aplikacja.
- Skiny i poziomy ulepszeń: styl i kształt obiektu się trzymają, ale model potrafi pominąć część opisu.
- Widoki z innych stron (`directions_*`): w próbie widok z tyłu wyszedł prawie taki sam jak z przodu, więc na razie na nich nie polegaj.
- Animacja z póz: w próbie na jednej postaci (goblin, widok z boku) wyszedł pełny krok na zmianę obiema nogami i wygląd zgodny z oryginałem. Ręce się nie ruszały. Atak pałką (`loop: false`) wyszedł dobrze. W biegu nogi się zmieniają, ale długi sus robi tylko jedna z nich. Innych postaci i widoku z góry nie sprawdzono.
- Animacja z wideo: ruch jest wyraźny, ale w próbie chodu postać nie zmieniała nogi prowadzącej.
- Niesprawdzone: czas i zużycie VRAM na karcie graficznej oraz zwykły Wan 2.2 (testy 9 i 10 w `--run-tests`).

## Modele 3D
`generate_model_3d` robi siatkę 3D (GLB + OBJ z wypaloną teksturą `texture_res`, domyślnie 1024; `0` = kolory wierzchołków) z opisu tekstowego albo z istniejącego zasobu (`asset_id`). Pod spodem: FLUX generuje obiekt na białym tle, aplikacja wycina tło (i neutralne cienie), TripoSR (licencja MIT) buduje siatkę, a potem następuje redukcja trójkątów (domyślnie 20 000).
Środowisko instaluje `setup-3d.ps1` (venv z PyTorch CUDA 12.8, klon TripoSR, wagi; około 6 GB, bez admina). Wersja `transformers` jest przypięta do 4.46.3, bo nowsze zmieniają nazwy warstw ViT i wagi się nie ładują.
Siatka ma oś Y w górę (jak glTF). Tekstura: UV z `xatlas`, kolor odpytywany z pola TripoSR w najbliższych punktach **surowej** powierzchni (kolor jest wiarygodny tylko tam; po wygładzeniu siatki dawał ciemne plamy).

### Jakość siatki
Surowy wynik TripoSR (marching cubes na zaszumionym polu gęstości) jest zmięty, więc przed zapisem siatka jest oczyszczana:
- rozdzielczość marching cubes 384 (parametr `resolution`), rozmycie gaussowskie pola gęstości (σ = 1,5 voxela), domknięcie morfologiczne pola (zamyka wąskie szczeliny, np. między pokrywą a korpusem) i wygładzanie Taubina (15 iteracji, nie kurczy bryły), dopiero potem redukcja do `faces` trójkątów;
- **GLB i OBJ zawierają gładkie normalne** (liczone na siatce scalonej po pozycji, więc bez pęknięć na szwach UV). Bez nich Blender i silniki gier cieniują płasko, per trójkąt, i nawet dobra siatka wygląda jak zbiór fasetek. Wcześniejsze eksporty miały ten błąd;
- **mapa normalnych** (`normal.png`, w GLB jako `normalTexture`, tylko gdy siatka została zredukowana): normalne gęstej siatki sprzed redukcji w przestrzeni stycznej siatki końcowej. Przywraca gładkość zgubioną przy redukcji do `faces`, ale nie doda detali, których nie ma w geometrii (deski i nity siedzą w teksturze). Wyłączenie: `--no-normal-map`;
- materiał GLB jest jawny (kolor bazowy 1.0, metaliczność 0). Wcześniej domyślny materiał trimesh dawał teksturę 60% ciemniejszą i metal = 1.0, więc modele w Blenderze wyglądały na ciemne i metaliczne;
- **próg gęstości** (`threshold`, domyślnie 25; MCP `generate_model_3d` i `--threshold`): błyszczące, nasycone obiekty (np. czerwone jabłko) potrafią wyjść wydrążone lub chude, bo pole gęstości TripoSR jest dla nich niskie. Obniż do 3-10, wtedy bryła się wypełnia (kosztem drobnych dołków i bledszego koloru; siatka bywa wtedy nieszczelna);
- oderwane fragmenty znikają, a siatka jest zorientowana Y w górę.
Parametry skryptu `tools/tripo_run.py` (`--smooth-sigma`, `--taubin`, `--close-radius`, `--open-radius`) można zmienić; czas generowania to około 20-25 s.

### Podgląd modelu 3D
- **GUI:** w Bibliotece przycisk „Podgląd 3D” przy zasobie z siatką (po wygenerowaniu modelu okno otwiera się samo). Przeciąganie myszą obraca, kółko robi zoom, „obracaj” włącza obrót automatyczny, „glina (sama geometria)” pokazuje szary model bez tekstury, tak jak tryb solid w Blenderze. U góry okna jest informacja, czy plik ma normalne.
- **MCP:** odpowiedź `generate_model_3d` zawiera obraz z czterema widokami modelu (plik `preview.png` obok GLB), więc agent widzi wynik bez otwierania pliku.
- **Linia poleceń:** `truchan.exe --preview model.glb arkusz.png [--clay]` renderuje arkusz z czterema widokami bez GUI.
- Podgląd to renderer programowy (CPU, bez GPU): wczytuje GLB (tekstura bazowa, kolory wierzchołków, normalne), z buforem głębi i antyaliasingiem, a gdy plik nie ma normalnych, cieniuje płasko, tak jak zrobi to silnik. To podgląd kontrolny, nie zamiennik silnika gry (nie ma PBR ani cieni).

### Ograniczenia
Model powstaje z jednego obrazu, więc tył obiektu jest „dopowiedziany”, a szczegóły (deski, nity) siedzą głównie w teksturze, nie w geometrii. Zdarza się szczelina albo lekko odchylona pokrywa, gdy linia pokrywy na obrazie wygląda jak szpara. Siatka potrafi nie być szczelna. Do gry zwykle wymaga to jeszcze retopologii i ewentualnie ręcznej poprawki.

## Klient MCP
stdio (np. Claude Code):
```json
{ "mcpServers": { "truchan": { "command": "D:\ścieżka\dist\truchan.exe", "args": ["--mcp-stdio"] } } }
```
HTTP: `POST http://127.0.0.1:8765/mcp`, SSE: `GET /sse` + `POST /messages`. Nasłuch tylko na 127.0.0.1. Tryb bez GUI: `truchan.exe --mcp-http`.

Narzędzia: `generate_asset`, `search_existing_assets`, `upscale_asset`, `process_game_asset`, `generate_model_3d`, `generate_animation`, `generate_variants`, `generate_tileset`, `make_game_plan`, `get_game_plan`, `run_game_plan`, `start_job`, `get_jobs`, `cancel_job`, `save_style_preset`, `get_system_capabilities`, `list_models`.
`generate_asset` z `mode=auto` zwraca szybki szkic 512 px i podpowiedź kolejnego kroku. Zatwierdzony szkic powiększasz bez zmiany kompozycji: `upscale_asset` (ESRGAN 4x) albo `generate_asset` z tym samym promptem i seedem, `mode=final`, rozmiarem szkicu i `hires_scale=2` (siła dopracowania `hires_strength`, domyślnie 0.4). Sam `mode=final` w innym rozmiarze daje inną scenę; `final` generuje w pełnej rozdzielczości, a jawne `width`/`height`/`mode` zawsze wygrywają.

## Bezpieczeństwo i niezawodność
- Serwer HTTP nasłuchuje tylko na 127.0.0.1 i odrzuca żądania z obcym nagłówkiem `Host` lub `Origin` (ochrona przed DNS rebinding i stronami WWW). Nie ma uwierzytelniania, więc nie wystawiaj portu na zewnątrz.
- Worker i jego procesy potomne (`sd`, `python`) żyją w obiekcie zadania Windows: ubicie albo awaria aplikacji zabija całe drzewo i zwalnia GPU.
- Manifest jest bezpieczny dla wielu procesów naraz (GUI, `--mcp-stdio`, `--mcp-http`): blokada pliku, odczyt przed zapisem. Uszkodzony `manifest.json` jest kopiowany do `manifest.json.corrupt-*`, a nie nadpisywany.
- GUI używa renderera wgpu (DirectX 12). Renderer OpenGL dawał puste okno na hybrydowej grafice AMD iGPU + NVIDIA.
- `fetch-binaries.ps1` weryfikuje sumy SHA-256 z API GitHuba.
- Modele z dyfuzją destylowaną (FLUX schnell) pracują z cfg 1.0, więc negatywny prompt nie ma wpływu na wynik; aplikacja ostrzega o tym w `warnings`.
- **Opisuj obrazy po angielsku.** FLUX i SD rozumieją praktycznie tylko angielski: ten sam seed z opisem „Drewniana skrzynka mała” dał przypadkowy zimowy pejzaż, a z „a small wooden box” dokładnie małą drewnianą skrzynkę. Aplikacja wykrywa polski opis i ostrzega, ale go nie tłumaczy (agent AI przez MCP powinien tłumaczyć sam).

## Stan i ograniczenia
- Jest: wykrywanie sprzętu, worker, generacja (text2img, img2img), manifest, MCP, GUI, upscale ESRGAN, PBR/seamless/alfa, presety stylu. Testy 1-4 przechodzą na RTX 5070 Ti z FLUX schnell.
- ControlNet działa (SD 1.5 + `control_v11p_sd15_canny`, test: kontury z mapy krawędzi zachowane); obraz sterujący musi być gotową mapą krawędzi/głębi (sd-cli nie ma preprocessingu), a FLUX nie jest wspierany.
- Tekstury: `style=texture` włącza `--circular` (natywnie bezszwowe, parametr `tileable`; 1024 px trwa ok. 2 min). `process_game_asset seamless` to awaryjne mieszanie krawędzi, które zostawia lekkie "duchy" na obrazach ze strukturą.
- Alfa działa dla jednolitego tła (flood fill), nie dla złożonych scen.
- IP-Adapter nie jest wspierany przez sd.cpp: tryb `style` to img2img o niskiej sile. Używany jest tylko pierwszy obraz referencyjny.
- GUI zamyka konsolę przy starcie, więc przy dwukliku okno konsoli mignie.
