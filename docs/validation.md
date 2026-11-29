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
