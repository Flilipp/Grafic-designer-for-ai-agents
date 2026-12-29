# Zielona Horda: jak wrzucić grę na serwer

Gra to zwykłe pliki (ok. 1 MB). Serwer tylko je wysyła, a wszystko liczy przeglądarka gracza. Nie trzeba PHP, Node ani bazy danych, więc wystarczy najsłabszy VPS.

W przykładach zamień `gra.twojadomena.pl` na swoją domenę, a `uzytkownik@ADRES_IP` na dane logowania do serwera.

## 1. Domena
U dostawcy domeny dodaj rekord **A**: nazwa `gra`, wartość to adres IP serwera.

## 2. Pliki
Na swoim komputerze, w folderze z paczką:
```bash
scp zielona-horda.zip uzytkownik@ADRES_IP:/tmp/
```
Na serwerze (Debian lub Ubuntu):
```bash
sudo apt install -y nginx unzip
sudo unzip -o /tmp/zielona-horda.zip -d /var/www/
```
Pliki gry trafią do `/var/www/zielona-horda/`.

## 3. Nginx
Utwórz plik `/etc/nginx/sites-available/zielona-horda`:
```nginx
server {
    listen 80;
    listen [::]:80;
    server_name gra.twojadomena.pl;
    root /var/www/zielona-horda;
    index index.html;

    gzip on;
    gzip_types text/css application/javascript text/javascript;

    # kod: przeglądarka pyta, czy jest nowsza wersja
    location / { try_files $uri $uri/ =404; add_header Cache-Control "no-cache"; }
    # grafiki: trzymane w przeglądarce przez tydzień
    location /assets/ { add_header Cache-Control "public, max-age=604800"; }
}
```
Włącz stronę:
```bash
sudo ln -s /etc/nginx/sites-available/zielona-horda /etc/nginx/sites-enabled/
sudo nginx -t && sudo systemctl reload nginx
```

## 4. HTTPS
```bash
sudo apt install -y certbot python3-certbot-nginx
sudo certbot --nginx -d gra.twojadomena.pl
```
Otwórz `https://gra.twojadomena.pl` i zagraj.

## Dobrze wiedzieć
- **Masz już stronę na serwerze?** Skopiuj folder `zielona-horda` do jej katalogu. Gra zadziała pod `twojadomena.pl/zielona-horda/` bez zmian w konfiguracji.
- **Aktualizacja:** wrzuć nową paczkę i powtórz `unzip` z kroku 2.
- **Nie otwieraj `index.html` dwuklikiem.** Przeglądarki blokują wtedy moduły JavaScript. Do próby na komputerze uruchom w folderze gry `python3 -m http.server 8080` i wejdź na `http://localhost:8080`.
- **Rekordy** zapisują się w przeglądarce każdego gracza, osobno dla mapy i poziomu trudności. Nie ma wspólnej tabeli wyników.
