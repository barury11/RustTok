# RustTok

Klient wideo dla Windows napisany w Ruście: własny interfejs Direct2D,
natywny odtwarzacz i oficjalny TikTok otwierany na żądanie przez WebView2.

**Wersja 0.2 rozszerza natywny odtwarzacz o tryb online.** Pasek nawigacji,
obsługa okna i odtwarzacz lokalny są własnym UI RustTok. Zalogowane funkcje
TikToka korzystają z jego oficjalnej strony wewnątrz aplikacji. Silnik
przeglądarki uruchamia się dopiero po otwarciu tego trybu; możesz też otworzyć
bieżącą stronę w systemowej przeglądarce.

**Zakres weryfikacji:** testy programu, odtwarzacza i hosta WebView2 nie oznaczają
przetestowania konta TikTok. Logowanie, polubienia, komentarze, wiadomości i
publikacja wymagają osobnego sprawdzenia na rzeczywistym koncie. Ich bieżąca
dostępność zależy od TikToka, konta i regionu. Dokładny status podają
[wyniki weryfikacji](docs/validation.md) i [macierz funkcji](docs/features.md).
RustTok nie deklaruje pełnej zgodności z funkcjami aplikacji mobilnej.

![Natywny interfejs RustTok uruchomiony na Windows](docs/screenshots/ui.png)

Zrzut pokazuje odtwarzacz lokalny 0.2 z rzeczywistego renderera Direct3D/Direct2D.
[Przebieg weryfikacji](https://github.com/barury11/RustTok/actions/runs/46201630899)
potwierdził również WebView2, jego dostępność przez UI Automation oraz odtwarzanie
publicznego filmu TikToka. Serwis wyświetlił następnie własne okno logowania;
funkcje zalogowanego konta pozostają do osobnej akceptacji.

![Oficjalny TikTok w panelu WebView2 podczas próby bez konta](docs/screenshots/online-tiktok-public.png)

Drugi obraz to osobny zrzut rzeczywistego obszaru przeglądarki, bez natywnego
obramowania aplikacji. Nie jest makietą ani zrzutem zalogowanego konta.

## Uruchomienie

W [GitHub Actions](https://github.com/barury11/RustTok/actions/workflows/ci.yml)
otwórz **udany** przebieg „Build and verify” dla wybranego commita, pobierz
artefakt `RustTok-windows-x64` lub `RustTok-windows-arm64`, rozpakuj go i uruchom
`RustTok.exe`. Paczka zawiera sumę SHA-256, rzeczywisty rozmiar EXE i
dokumentację. Artefakty CI są przechowywane przez 30 dni; kod w repozytorium
pozwala ponownie zbudować aplikację. Pliki EXE nie są podpisane Authenticode.

Dostępne są także paczki `RustTok-native-windows-x64` i
`RustTok-native-windows-arm64`: zawierają mniejszy odtwarzacz bez osadzonego
WebView2. W tych wariantach TikToka otwierasz w systemowej przeglądarce.

Wymagania: Windows 10/11 x64 lub ARM64, działający Direct3D 11 oraz systemowe
komponenty Media Foundation. Edycje Windows N wymagają Media Feature Pack.
Dekodery HEVC/AV1/WebM zależą od zainstalowanych składników Windows;
H.264/AAC jest bazowym formatem testowym. RustTok nie wymaga Electrona,
Node.js, runtime'u .NET ani FFmpeg.

**Tryb online dodatkowo wymaga WebView2 Evergreen Runtime.** Oficjalny
instalator jest na [stronie Microsoft WebView2](https://developer.microsoft.com/microsoft-edge/webview2/)
w sekcji „Download the WebView2 Runtime”. Wybierz Evergreen Bootstrapper lub
Standalone Installer dla swojego systemu. Gdy Runtime jest niedostępny,
RustTok pokazuje ścieżkę naprawy i możliwość użycia zwykłej przeglądarki;
odtwarzacz lokalny nadal pozostaje dostępny. Aplikacja nie instaluje Runtime'u
samodzielnie. [Zasady dystrybucji Microsoft](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution).

### Pierwsze użycie

1. **Film lokalny:** przeciągnij plik do okna albo naciśnij `Ctrl+O`.
   `fixtures/playlist.json` zawiera syntetyczny materiał testowy. `Ctrl+L`
   otwiera import adresu w trybie lokalnym; `Ctrl+V` importuje link ze schowka.
2. **TikTok:** wybierz wejście TikToka w bocznym panelu lub naciśnij `Ctrl+T`.
   Możesz również uruchomić `RustTok.exe --online`. Domyślny start bez tego
   argumentu otwiera odtwarzacz lokalny.
3. **Konto:** użyj „Zaloguj się” i zwykłego formularza TikToka w stronie.
   Hasła ani kodu 2FA nie wpisujesz do natywnego okna RustTok. Nie trzeba
   dostarczać aplikacji klucza API, tokena ani pliku cookies.
4. **Dalsza nawigacja:** użyj skrótów do Dla Ciebie, Obserwowani, Odkrywaj,
   LIVE, Wiadomości i Publikuj / Studio. Gdy fokus jest w natywnej nawigacji,
   `Ctrl+F` lub `Ctrl+L` otwiera wyszukiwanie. Ze strony wrócisz do niej przez
   `F6`. Własny profil, powiadomienia, ulubione i ustawienia znajdziesz
   w oficjalnej nawigacji TikToka.
5. **Gdy strona lub logowanie nie działa:** ponów otwarcie albo użyj przycisku
   przejścia do systemowej przeglądarki. Dla strony TikToka zachowany zostaje
   jej adres. Gdy panel jest u zewnętrznego dostawcy logowania, przeglądarka
   rozpoczyna od wybranej sekcji TikToka. Ma własną sesję; logowanie w niej
   nie zaloguje automatycznie panelu RustTok. Powrót do odtwarzacza lokalnego
   jest dostępny w bocznym panelu; przy fokusie w nawigacji `Ctrl+O` wraca
   do niego i wybiera plik.

Zamknięcie aplikacji zapisuje lokalną listę, zakładki i głośność. Przy następnym
starcie odtwarzanie lokalne rozpoczynasz samodzielnie. WebView2 utrzymuje osobny
profil strony w `%LOCALAPPDATA%\RustTok\WebView2`; zwykłe logowanie i wylogowanie
obsługuje TikTok. Aplikacja nie przenosi sesji z Chrome, Edge ani innych
przeglądarek. Powrót do lokalnego odtwarzacza zamyka panel web, zachowując jego
profil na dysku; nie jest wylogowaniem z TikToka.

## Funkcje i ich granice

| Obszar | Co zapewnia RustTok |
|---|---|
| Natywny odtwarzacz | Pliki lokalne, playlisty JSON, dostępne źródła HTTPS, pauza, przewijanie, głośność, wyciszenie, pętla i lokalne zakładki |
| Własny UI | Natywna nawigacja, ciemny wygląd, wektorowe ikony, skalowanie DPI, klawiatura i UI Automation dla kontrolek aplikacji |
| Feed i odkrywanie | Wejścia do oficjalnych stron Dla Ciebie, Obserwowani, Odkrywaj i wyszukiwania |
| Konto i interakcje | Oficjalne UI TikToka dla profili, obserwowania, polubień, komentarzy, odpowiedzi, ulubionych i funkcji oferowanych w danej sesji |
| Wiadomości i powiadomienia | Oficjalna strona wiadomości i nawigacja TikToka; brak własnego API wiadomości lub deklarowanej integracji z powiadomieniami Windows |
| Publikacja i LIVE | Wejście do TikTok Studio oraz strony LIVE; rzeczywisty upload, publikację i interakcje wykonuje użytkownik w oficjalnym UI |
| Awaria trybu online | Jawny błąd, ponowienie oraz otwarcie strony w systemowej przeglądarce |
| Publiczny import TikToka | Odczyt publicznych metadanych i próba natywnego odtwarzania udostępnionego adresu, jeśli serwis na to pozwala |

**Lokalna zakładka nie jest polubieniem ani dodaniem do ulubionych na koncie.**
Przycisk wejścia do funkcji nie oznacza własnej implementacji jej API. Friends,
reposty, rodzaje wyszukiwania i inne szczegóły desktopowej strony mogą różnić
się między kontami. Efekty aparatu, mobilny montaż, tworzenie Duet/Stitch,
nadawanie LIVE i funkcje płatnicze nie stają się natywnymi funkcjami RustTok
przez otwarcie strony. Pełna [macierz funkcji i akceptacji](docs/features.md)
oddziela te przypadki.

Publiczny importer może odczytać metadane filmu, którego plik CDN odrzuci
kodem 403. Taki wynik został rzeczywiście zaobserwowany; aplikacja pokazuje
błąd, a materiał można otworzyć przez oficjalną stronę. Nie korzysta z serwisów
do podpisywania żądań, przenoszenia cookies ani obchodzenia CAPTCHA.
[Szczegóły integracji i próby](docs/integration.md).

## Skróty

Skróty RustTok działają, gdy fokus znajduje się w jego natywnych kontrolkach.
W osadzonej stronie klawiaturą zarządza strona i WebView2; `F6` przenosi fokus
do nawigacji RustTok. Zwykłe pisanie i wklejanie w formularzach pozostaje
sterowaniem strony.

| Klawisz | Działanie |
|---|---|
| `F6` | Przenieś fokus ze strony do nawigacji RustTok |
| `Ctrl+T` | Otwórz tryb TikTok / Dla Ciebie |
| `Ctrl+O` | Odtwarzacz lokalny i wybór filmu lub playlisty JSON |
| `Ctrl+L` | Import adresu w trybie lokalnym; wyszukiwanie w trybie online |
| `Ctrl+F` | Wyszukiwanie w trybie online |
| `F5` | Odśwież stronę w trybie online |
| `Ctrl+V` | Import linku w trybie lokalnym; w formularzu strony zwykłe wklejanie |
| `Spacja`, `K` | Odtwarzanie / pauza w natywnym odtwarzaczu |
| `↑`, `↓`, kółko nad filmem | Poprzedni / następny film lokalnej listy |
| `←`, `→` | Przewijanie lokalnego filmu o 5 sekund |
| `M`, `B`, `+`, `−` | Wyciszenie, lokalna zakładka, głośność w trybie lokalnym |
| `Tab`, `Shift+Tab`, `Enter` | Nawigacja i aktywacja kontrolek; formularze strony zachowują normalne sterowanie |
| `Esc` | Anulowanie lokalnego importu / pobierania |
| `F1` | Pomoc |

## Kompilacja na Windows

Zainstaluj [Rust](https://www.rust-lang.org/tools/install) i Visual Studio Build
Tools z komponentem „Desktop development with C++” oraz Windows SDK.
`rust-toolchain.toml` wybiera toolchain, a `Cargo.lock` przypina zależności.

```powershell
git clone https://github.com/barury11/RustTok.git
cd RustTok
cargo run --locked --release
```

Bezpośredni start trybu TikTok:

```powershell
cargo run --locked --release -- --online
```

Standardowa kompilacja z opcjonalnym trybem online:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\rusttok.exe
```

Wariant pomijający zależność WebView2 i osadzony host:

```powershell
cargo build --locked --release --no-default-features --target x86_64-pc-windows-msvc
```

Taki build zachowuje natywny odtwarzacz; nie zawiera osadzonej przeglądarki.
W domyślnym buildzie zależność jest skompilowana, ale procesy Runtime'u
powstają dopiero przy użyciu trybu online. Oba warianty mogą korzystać z
przeglądarki systemowej jako zewnętrznej aplikacji.

Dla ARM64 zamień target na `aarch64-pc-windows-msvc` i doinstaluj narzędzia C++
ARM64 w Visual Studio. Manifest ma DPI Per-Monitor V2 i nie żąda uprawnień
administratora.

## Sprawdzanie

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --all-targets --no-default-features
./scripts/smoke.ps1 -Executable ./target/x86_64-pc-windows-msvc/release/rusttok.exe
$env:RUSTTOK_TEST_VIDEO = (Resolve-Path ./fixtures/smoke.mp4).Path
cargo test --locked --lib native_media_smoke -- --ignored --nocapture
```

Testy niezależne od Windows uruchamiają się także na Linuksie. CI kompiluje
MSVC x64/ARM64; testy natywne i uruchomienie wykonuje na Windows x64. Kompilacja
ARM64 nie oznacza sprawdzenia na fizycznym urządzeniu ARM64. Wynik konkretnego
commita, zakres prób WebView2 i ograniczenia opisuje
[dokumentacja weryfikacji](docs/validation.md).

Tryby `--smoke-ui` i `--smoke-test <plik>` kończą proces po sprawdzeniu,
zapisują raport przez `--report <plik.json>` i mogą zapisać rzeczywistą klatkę
przez `--screenshot <plik.bmp>`. Zrzut jest diagnostyczną ścieżką odczytu
render targetu do CPU. Katalog docelowy musi istnieć. Testy konta wymagają
oddzielnego wykonania — samo otwarcie strony wiadomości lub Studio ich nie
zastępuje.

## Architektura i wydajność

Tryb lokalny wykorzystuje D3D11, Direct2D/DirectWrite i Media Foundation.
Ma jeden aktywny odtwarzacz, jeden wątek I/O, strumieniowy bufor transportu
64 KiB oraz cache skompresowanych plików: domyślnie 512 MiB, maksymalnie
128 MiB na film. Kolejny materiał można pobierać z wyprzedzeniem bez
utrzymywania drugiego dekodera. Spoczynek i pauza nie wymuszają ciągłego
renderowania. Faktyczne dekodowanie sprzętowe zależy od systemu, kodeka
i sterownika; sam D3D11 go nie dowodzi.

Tryb online używa procesów WebView2 i sieci oficjalnej strony. Jego cache,
pamięć i aktywność sieciowa są oddzielne od powyższych limitów odtwarzacza.
Należy mierzyć całą grupę procesów, nie sam `RustTok.exe`. Nie opublikowano
jeszcze porównywalnego benchmarku 0.2 ani gwarancji „najszybszego klienta”.
Historyczne wyniki natywnej wersji 0.1 nie opisują trybu online.

Minimalizacja ukrywa widok web, lecz nie wymusza pauzy jego dźwięku ani
uśpienia Runtime'u. Wstrzymaj film w stronie albo wybierz „Odtwarzacz lokalny”,
aby zamknąć panel web. Przejście do trybu online pauzuje odtwarzacz lokalny;
po powrocie wznawiasz go samodzielnie.

Moduły: `app` (stan lokalny), `platform` (Win32, WebView2, DPAPI, I/O i UIA),
`ui`/`renderer` (interfejs), `media` (Media Foundation), `online` (nawigacja
i walidacja adresów), `network` (WinHTTP), `tiktok` (import i adapter oficjalnych
metadanych) oraz `cache`.

Więcej: [wybór scenariusza](docs/scenarios.md),
[integracja i format playlisty](docs/integration.md),
[silnik wideo](docs/media.md), [pomiary wydajności](docs/performance.md),
[weryfikacja](docs/validation.md).

RustTok nie jest oficjalną aplikacją TikToka.
