# RustTok 0.3 — natywny klient w Rust

RustTok jest klientem Windows z własnym interfejsem rysowanym przez Direct2D / DirectWrite, kompozycją Direct3D 11, odtwarzaniem Media Foundation i komunikacją HTTPS przez WinHTTP. **Nie zawiera WebView, Chromium, Electron, Node ani okna strony TikToka.**

Wersja 0.3 zastępuje architekturę hybrydową z 0.2. Czyta dane publiczne TikToka do własnych struktur Rust; HTML, jeśli jest źródłem danych JSON, nie jest renderowany, a skrypty strony nie są wykonywane.

## Potwierdzone wydanie 0.3

[Windows x64 — ZIP](https://github.com/barury11/RustTok/actions/runs/46205784681/artifacts/15287622476) · [Windows ARM64 — ZIP](https://github.com/barury11/RustTok/actions/runs/46205784681/artifacts/15287965902) · [pełny przebieg Windows CI](https://github.com/barury11/RustTok/actions/runs/46205784681)

Paczki pochodzą z kodu [`161c77d74f64`](https://github.com/barury11/RustTok/commit/161c77d74f641aa8b4e0d20bd4bed9461104fcaa). **Publiczny film został pobrany własnym WinHTTP i rzeczywiście odtworzony w natywnym oknie.** Oba kroki publicznego serwisu zakończyły się sukcesem; wynik nie opiera się wyłącznie na zielonym statusie całego workflow. Szczegółowe raporty i sumy SHA-256: [verification-0.3.json](docs/verification-0.3.json).

| Pomiar na runnerze Windows x64 | Wynik |
|---|---:|
| Rozmiar EXE x64 | 1 104 896 B |
| Rozmiar EXE ARM64 | 1 001 984 B |
| Puste okno: private bytes / working set | 21,6 / 41,5 MiB |
| Publiczny film: private bytes / working set | 90,1 / 117,1 MiB |
| Pierwsza klatka publicznego filmu od startu | 1,68 s |
| Procesy potomne aplikacji / wykryte moduły przeglądarki | 0 / 0 |

To pojedyncza obserwacja CI, obejmująca sieć i pobranie całego skompresowanego filmu. ARM64 jest skompilowany i ma sprawdzony format PE; nie był uruchamiany na fizycznym urządzeniu ARM64. Testy: **42 testy przenośne, 64 testy Windows oraz osobny test rzeczywistego Media Foundation**. Funkcje konta i sprzętowe dekodowanie nie są oznaczane jako zweryfikowane.

![Rzeczywiste natywne odtwarzanie TikToka na Windows](docs/screenshots/native-tiktok.png)

## Co obsługuje

| Funkcja | Zakres 0.3 |
|---|---|
| Publiczne filmy TikToka | Dane filmu, opublikowane adresy CDN, własny odtwarzacz i kontrolki |
| Odkrywaj | Początkowy publiczny zestaw z `/foryou`; sesja gościa, bez obietnicy nieskończonej paginacji |
| Profile | Dane publicznego profilu i częściowa lista filmów udostępniona przez `/embed/@użytkownik` |
| Komentarze | Odczyt publicznych komentarzy oraz kolejnych stron z kursorem serwera |
| Opis i statystyki | Rzeczywiste liczniki, jeśli występują w odpowiedzi; brak danych pozostaje brakiem danych |
| Zapisane | Lokalne zakładki, zachowywane przy odświeżeniu wygasającego adresu filmu |
| Udostępnienie | Kopiowanie oryginalnego linku do schowka |
| Pliki i playlisty | Lokalne filmy, bezpośrednie adresy HTTPS i playlisty JSON |
| Wyszukiwanie | Adapter publicznego endpointu; podczas prób serwis zwracał pustą odpowiedź, więc nie oznaczamy funkcji jako działającej |
| Konto i działania społeczne | Logowanie, spersonalizowany feed, polubienia, obserwowanie, pisanie komentarzy, DM, publikacja i LIVE nie są jeszcze zaimplementowane |
| Zdjęcia i zaawansowana edycja | Brak obsługi karuzel zdjęć, Duet/Stitch, efektów i mobilnego edytora |

**To działający kierunek natywnego klienta publicznego, nie deklaracja pełnej zgodności ze wszystkimi funkcjami konta TikTok.** Aktualny zakres pokazuje również panel „Możliwości źródła” w aplikacji. Dane serwisu i dostępność endpointów mogą się różnić między sesjami i regionami.

## Uruchomienie

Paczki x64 i ARM64 powstają w [GitHub Actions](https://github.com/barury11/RustTok/actions). Pobierz artefakt odpowiedniej architektury, rozpakuj go i uruchom `RustTok.exe`. Windows 10/11 musi mieć dostępne składniki Media Foundation; edycja Windows N wymaga Media Feature Pack. Aplikacja nie wymaga instalowania silnika przeglądarki.

Domyślnie otwiera się własny widok Odkrywaj. Bibliotekę bez połączenia z serwisem można uruchomić tak:

```powershell
.\RustTok.exe --library
.\RustTok.exe --profile tiktok
.\RustTok.exe "C:\Filmy\przyklad.mp4"
.\RustTok.exe "https://www.tiktok.com/@scout2015/video/6718335390845095173"
```

Najważniejsze skróty: `Ctrl+T` — Odkrywaj, `Ctrl+F` — wyszukiwanie, `Ctrl+O` — pliki, `Ctrl+L` — link, `Ctrl+V` — link ze schowka, `F5` — odświeżenie, `↑/↓` — poprzedni/następny film, `Spacja/K` — pauza, `←/→` — przewijanie, `M` — wyciszenie, `B` — lokalna zakładka. Kontrolki obsługują Tab, Enter i Windows UI Automation. Dane szczegółów i komentarzy można przewijać niezależnie.

## Architektura i wydajność

- Jeden proces aplikacji i jeden ograniczony worker I/O. Interfejs nie czeka synchronicznie na sieć.
- Własny renderer, bez drzewa DOM, CSS, JavaScript ani procesów przeglądarki.
- Media Foundation przekazuje klatki do tekstury D3D11; produkcyjna ścieżka nie kopiuje każdej klatki przez RAM CPU.
- Zatrzymany lub zminimalizowany odtwarzacz wyłącza timer odtwarzania. Normalny pusty widok nie ma pętli ciągłego rysowania.
- Pobierany jest wybrany film, a następnie najwyżej jeden kolejny. Pamięć bufora transmisji jest ograniczona; skompresowane media trafiają do cache dyskowego.
- Cache ma budżet 512 MiB i limit 128 MiB na film. Plik pojawia się w cache dopiero po pełnym pobraniu i sprawdzeniu kontenera; anulowane pliki tymczasowe są usuwane.
- Sesja HTTP jest własną anonimową sesją RustTok. Jej cookies pozostają w pamięci procesu, a WinHTTP dobiera je do domeny i ścieżki. Aplikacja nie importuje sesji innej przeglądarki.

Dla filmów TikToka odtwarzanie zaczyna się po pobraniu wybranego skompresowanego pliku. To umożliwia zachowanie poprawnego kontekstu sesji i natywne dekodowanie, lecz opóźnienie pierwszego filmu zależy od długości pliku i sieci. Rozmiar EXE i pojedynczy pomiar CI nie są dowodem „najszybszego klienta na świecie”. Szczegóły: [wydajność](docs/performance.md).

## Budowanie i testy

Przypięty toolchain: Rust 1.100.1, MSVC. Nie potrzeba Node ani menedżera pakietów JavaScript.

```powershell
cargo test --locked --all-targets
cargo clippy --locked --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo build --locked --release --target x86_64-pc-windows-msvc
.\scripts\smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
.\scripts\native-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
cargo run --locked --release --target x86_64-pc-windows-msvc --example service_probe -- .\test-output\native-provider.json
```

Przenośne testy modelu, cache, parserów i layoutu działają również na Linux. Testy rzeczywistego COM, WinHTTP, odtwarzania i UIA wymagają Windows. Raporty publicznego serwisu są oceniane oddzielnie od testów deterministycznych; zielony workflow bez raportu publicznego odtwarzania nie dowodzi działania TikToka.

W repozytorium nie ma cookies, tokenów konta, rzeczywistych podpisanych adresów CDN ani pobranych filmów TikToka. Fixture MP4 służący do testów lokalnych jest syntetyczny. Preferencje i lokalna lista są zapisywane w `%LOCALAPPDATA%\RustTok` z użyciem DPAPI.

## Dokumentacja

- [Scenariusze i decyzja architektoniczna](docs/scenarios.md)
- [Integracja publicznych danych](docs/integration.md)
- [Macierz funkcji i kolejność rozwoju](docs/features.md)
- [Pomiary wydajności](docs/performance.md)
- [Plan weryfikacji i dowody](docs/validation.md)
- [Natywny tor mediów](docs/media.md)
