# RustTok

Natywny klient wideo dla Windows, napisany w Ruście, z własnym interfejsem Direct2D i importerem publicznych linków TikToka.

![Rzeczywisty interfejs RustTok uruchomiony na Windows](docs/screenshots/ui.png)

Zrzut pochodzi z uruchomionej aplikacji i jej renderera Direct3D/Direct2D.

**Stan wersji 0.1:** aplikacja obsługuje lokalne filmy, playlisty JSON, bezpośrednie źródła HTTPS oraz odczyt publicznych stron TikToka. Nie obsługuje logowania do konta, spersonalizowanego „Dla Ciebie”, obserwowania, komentarzy ani publikowania. Oficjalne Display API nie udostępnia tych funkcji ani bezpośrednich plików wideo. Dostępność publicznego filmu zależy także od odpowiedzi TikTok CDN — poprawny import metadanych nie gwarantuje odtwarzania.

## Uruchomienie

W [GitHub Actions](https://github.com/barury11/RustTok/actions/workflows/ci.yml) otwórz ostatni **udany** przebieg „Build and verify”, pobierz artefakt `RustTok-windows-x64` lub `RustTok-windows-arm64`, rozpakuj go i uruchom `RustTok.exe`. Artefakty są przechowywane przez 30 dni; repozytorium zawiera kompletny kod do ponownej kompilacji. Każda paczka zawiera sumę SHA-256 i rzeczywisty rozmiar EXE.

Wymagania: Windows 10/11 x64 lub ARM64, działający Direct3D 11 oraz systemowe komponenty Media Foundation. Edycje Windows N wymagają Media Feature Pack. Dekodery HEVC/AV1/WebM zależą od zainstalowanych składników Windows; H.264/AAC jest bazowym formatem testowym. Aplikacja nie wymaga Electrona, Node.js, WebView2, dodatkowego runtime'u .NET ani FFmpeg.

**Pierwszy test:** przeciągnij film do okna lub naciśnij `Ctrl+O`. W repozytorium jest `fixtures/playlist.json` z syntetycznym filmem testowym. `Ctrl+L` otwiera okno importu adresu, a `Ctrl+V` importuje link ze schowka. Zamknięcie aplikacji zapisuje listę, zakładki i głośność. Przy kolejnym uruchomieniu odtwarzanie rozpoczynasz samodzielnie.

## Co działa

- Własny ciemny interfejs, wektorowe ikony, skalowanie DPI, lista filmów i filtr zakładek.
- Odtwarzanie, pauza, przewijanie, wyciszenie, regulacja głośności i zapętlanie krótkiego filmu.
- Obsługa klawiatury, natywne okna wyboru plików/importu, przeciąganie plików i UI Automation dla przycisków, listy oraz suwaków.
- D3D11 i DXGI flip model z ograniczeniem kolejki prezentacji; Direct2D/DirectWrite na tym samym urządzeniu.
- Media Foundation Media Engine pracujący w trybie frame-server. Klatki trafiają do tekstury GPU bez celowego odczytu do pamięci CPU podczas zwykłego odtwarzania. Audio obsługuje Windows.
- Sprzętowe urządzenie graficzne, z jawnym awaryjnym trybem WARP. Faktyczny wybór dekodera sprzętowego zależy od kodeka, sterownika i systemu — sam D3D11 tego nie dowodzi.
- Jeden wątek I/O, anulowanie nieaktualnych zadań, bufor transportu 64 KiB, pobieranie kolejnego filmu do ograniczonego cache.
- Cache skompresowanych plików: domyślnie 512 MiB, maksymalnie 128 MiB na film. Aktywny plik jest chroniony przed usunięciem; niekompletne pobranie nie jest publikowane.
- Brak ciągłego renderowania podczas pauzy/spoczynku; minimalizacja zatrzymuje odtwarzanie, przywrócenie wznawia je, jeśli było zamierzone.
- Ustawienia w `%LOCALAPPDATA%\RustTok`, chronione przez DPAPI bieżącego użytkownika Windows. Jedna instancja na użytkownika chroni zapis i cache przed równoległymi modyfikacjami.

## Skróty

| Klawisz | Działanie |
|---|---|
| `Ctrl+O` | Pliki wideo lub playlista JSON |
| `Ctrl+L` | Okno importu adresu |
| `Ctrl+V` | Import adresu ze schowka |
| `Spacja`, `K` | Odtwarzanie / pauza |
| `↑`, `↓`, kółko nad filmem | Poprzedni / następny film |
| `←`, `→` | Przewijanie o 5 sekund |
| `M` | Wyciszenie |
| `B` | Dodanie / usunięcie zakładki |
| `+`, `−` | Głośność |
| `Tab`, `Shift+Tab`, `Enter` | Nawigacja po kontrolkach i aktywacja |
| `Esc` | Anulowanie importu / pobierania |
| `F1` | Pomoc |

## Kompilacja

Zainstaluj [Rust](https://www.rust-lang.org/tools/install) i Visual Studio Build Tools z komponentem „Desktop development with C++” oraz Windows SDK. Plik `rust-toolchain.toml` wybiera przypięty toolchain; `Cargo.lock` przypina zależności.

```powershell
git clone https://github.com/barury11/RustTok.git
cd RustTok
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\rusttok.exe
```

ARM64: zamień target na `aarch64-pc-windows-msvc` i doinstaluj narzędzia C++ ARM64 w Visual Studio. Plik wykonywalny ma manifest DPI Per-Monitor V2 i nie żąda uprawnień administratora. Pliki EXE w artefaktach CI nie są podpisane Authenticode.

## Sprawdzanie

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
./scripts/smoke.ps1 -Executable ./target/x86_64-pc-windows-msvc/release/rusttok.exe
$env:RUSTTOK_TEST_VIDEO = (Resolve-Path ./fixtures/smoke.mp4).Path
cargo test --locked --lib native_media_smoke -- --ignored --nocapture
```

Testy niezależne od Windows można uruchomić także na Linuksie. CI kompiluje wersje MSVC x64/ARM64; testy natywne i uruchomienie wykonuje na Windows x64. Samo sprawdzenie ARM64 nie oznacza testu na fizycznym urządzeniu ARM64.

Tryby `--smoke-ui` i `--smoke-test <plik>` kończą proces po sprawdzeniu, zapisują raport przez `--report <plik.json>` i mogą zapisać rzeczywiście wyrenderowaną klatkę przez `--screenshot <plik.bmp>`. Zrzut jest jedyną ścieżką świadomie odczytującą render target do CPU. Katalog docelowy musi istnieć.

## Architektura i ograniczenia

Kod dzieli się na `app` (stan), `platform` (Win32, okna dialogowe, DPAPI, I/O worker, UIA), `ui` (model i hit testing), `renderer` (D3D11/D2D/DirectWrite), `media` (Media Foundation), `network` (WinHTTP), `tiktok` (import i oficjalny adapter metadanych) oraz `cache`.

WinHTTP obsługuje import i prefetch. Strumieniowe odtwarzanie HTTPS korzysta z transportu Media Foundation. Aplikacja nie przenosi sesji przeglądarki, cookies ani danych logowania TikToka. Gdy serwis odrzuca dostęp, pokazuje błąd; nie używa zewnętrznych serwisów do podpisywania żądań ani obchodzenia CAPTCHA. Ponowny import tego samego publicznego linku odświeża jego adres wideo bez utraty zakładki.

Szczegóły: [integracja TikToka i format playlisty](docs/integration.md), [silnik wideo](docs/media.md), [pomiary wydajności](docs/performance.md), [weryfikacja i ograniczenia](docs/validation.md).

Wstępne cele typu „2–8 MB EXE” albo „50–200 ms startu” nie są gwarancją ani wynikiem pomiaru. Stanowisko CI, software WARP i rzeczywista karta graficzna mierzą inne warunki. RustTok nie jest oficjalną aplikacją TikToka.
