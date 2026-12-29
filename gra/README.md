# Zielona Horda

Przeglądarkowa gra tower defense: 4 mapy i losowa trasa, 6 wież, 10 rodzajów wrogów, 25 fal i tryb bez końca. Czysty JavaScript i Canvas, bez zależności i bez kompilacji.

- `public/`: gotowa gra. To jedyny folder, który idzie na serwer (patrz [INSTRUKCJA.md](INSTRUKCJA.md)).
  - `js/data.js`: cały balans (ceny, obrażenia, wrogowie, fale, poziomy trudności)
  - `js/engine.js`, `js/maps.js`: logika bez grafiki, wspólna dla gry i symulacji
  - `js/render.js`, `js/audio.js`, `js/main.js`: rysowanie, dźwięki Web Audio, interfejs
- `sim/`: symulacja balansu. `node sim/symulacja.mjs 20 all sim/raport-po.md` (partii na komórkę, poziom, plik raportu). `raport-przed.md` to stan sprzed poprawek.
- `narzedzia/zbuduj-grafiki.py`: wycina tło i pakuje grafiki do atlasu WebP.

Uruchomienie u siebie: `npm start` i `http://localhost:8080`. Adres z `?debug` udostępnia stan gry w konsoli jako `zh`.

Grafiki: część z zestawu z Truchana, reszta z FLUX.2 klein przez Cloudflare Workers AI. Krój pisma: Baloo 2 (SIL OFL, licencja w `public/assets/`).
