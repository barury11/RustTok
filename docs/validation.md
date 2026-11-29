# Weryfikacja wersji 0.3

## Obowiązkowe bramki deterministyczne

1. `cargo fmt --check`, Clippy z `-D warnings`, testy przenośne.
2. Kompilacja i Clippy Windows x64 oraz ARM64.
3. Wykonanie Windows unit tests na x64: m.in. COM/UIA, granice cookies/Referer, odrzucanie obcych redirectów i tokeny oficjalnego API.
4. Rzeczywiste okno z własnym rendererem, zrzut GPU BMP i weryfikacja pikseli sidebara.
5. Rzeczywiste dekodowanie syntetycznego H.264/AAC, przynajmniej osiem przekazanych klatek i dodatni postęp czasu.
6. Zewnętrzny proces UI Automation sprawdza root RustTok i natywne przyciski; brak providerów Chrome/WebView.
7. Odczyt pamięci i CPU rzeczywistego procesu klienta oraz wymagany brak jego procesów potomnych.

## Niezależne próby publicznego serwisu

- `native-smoke.ps1`: rzeczywiste `/foryou` przez WinHTTP, parser Rust, pobranie MP4 w tej samej własnej sesji, cache, odtworzenie ponad dwóch sekund w Media Foundation, zrzut własnego UI i obserwacja procesu.
- `service_probe`: rzeczywiste odczyty feedu, profilu, pierwszej i kolejnej strony komentarzy. Wyszukiwanie jest zapisywane jako osobna obserwacja, również gdy serwis nie zwróci danych.

Te kroki nie są deterministyczne: serwis, sieć i region mogą odmówić dostępu. Dlatego wynik każdej próby znajduje się w jej raporcie. Flaga `continue-on-error` w workflow nie zamienia niepowodzenia publicznego testu w potwierdzone działanie.

## Interpretacja dowodów

- BMP jest obrazem rzeczywistego backbuffera D3D11; nie makietą ani składanym obrazem.
- Raport odtwarzania sprawdza przekazane klatki i zegar odtwarzacza, a nie sam HTTP 200.
- Publiczne MP4 i cookies nie są publikowane w artefaktach. Raporty zawierają statusy, liczniki, publiczne ID i parametry, bez podpisanych URL-i.
- Profile mogą zawierać wpisy bez adresu odtwarzania. Liczba dostępnych filmów nie jest całkowitą liczbą postów konta.
- ARM64 jest kompilowany i pakowany; jego rzeczywiste wykonanie na urządzeniu ARM64 nie jest potwierdzone przez runner x64.
- Funkcje zalogowanego konta, wysyłanie wiadomości i publikacja nie są testowane ani oznaczane jako działające.

Wcześniejszy `verification-0.2.json` opisuje historyczny wariant hybrydowy i nie stanowi weryfikacji obecnej architektury. Bieżące dowody należy wiązać z dokładnym SHA nowego kodu i jego uruchomieniem GitHub Actions.

## Zweryfikowany kod i artefakty

[Przebieg 46205784681](https://github.com/barury11/RustTok/actions/runs/46205784681) dla kodu [`161c77d74f641aa8b4e0d20bd4bed9461104fcaa`](https://github.com/barury11/RustTok/commit/161c77d74f641aa8b4e0d20bd4bed9461104fcaa) zakończył wszystkie trzy zadania sukcesem. Osobno sprawdzono, że kroki publicznego odtwarzania i publicznych danych również mają `success`.

- Testy przenośne: 42 zaliczone; formatowanie i Clippy bez ostrzeżeń.
- Testy Windows: 64 zaliczone. Test Media Foundation pominięty przez zwykłe `cargo test` uruchomiono następnie jawnie z fixture H.264/AAC i zaliczono.
- Rzeczywiste okno, transfer klatek, zrzut D3D11 i kontrola UIA zaliczone; brak potomnych procesów oraz providerów przeglądarki.
- Rzeczywisty publiczny film odtworzony przez 2,03 s, 78 przekazanych klatek.
- Publiczne profile oraz dwie strony komentarzy przeszły krytyczne próby. Wyszukiwanie ma `passed=false`, `status=unavailable`; nie jest przedstawiane jako ukończona funkcja.
- Oba ZIP-y pobrano i sprawdzono względem digestów GitHub; EXE sprawdzono względem `build-info.json` i `SHA256SUMS.txt`, a nagłówek PE względem zadeklarowanej architektury. Pliki nie mają podpisu Authenticode.

Kompletny zapis: [verification-0.3.json](verification-0.3.json). [Puste natywne okno](screenshots/native-ui.png) i [rzeczywisty publiczny film](screenshots/native-tiktok.png) są bezstratnymi konwersjami BMP z tego samego przebiegu. Obrazy nie były retuszowane ani składane.

Końcowa aktualizacja raportów i zrzutów w repozytorium nie zmienia kodu źródłowego paczek wskazanych powyżej. Historyczne obrazy wariantu 0.2 usunięto z bieżącej dokumentacji; pozostają dostępne w historii Git.
