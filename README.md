# RustTok 0.4 — własny natywny klient w Rust

RustTok jest klientem Windows z własnym interfejsem Direct2D / DirectWrite, kompozycją Direct3D 11, odtwarzaniem Media Foundation i komunikacją WinHTTP. Nie zawiera WebView, Chromium, Electron, Node ani renderera strony TikToka. HTML służy wyłącznie do odczytu opublikowanych danych JSON; skrypty strony nie są wykonywane.

Wersja 0.4 dodaje progresywne odtwarzanie, natywne karuzele zdjęć ze ścieżką dźwiękową, prędkość odtwarzania, publiczne wątki komentarzy oraz lokalną historię z wznawianiem. Ekran logowania QR korzysta ze wspólnej własnej sesji HTTPS i opcjonalnego zapisu DPAPI. **Pełne logowanie na koncie użytkownika i działania konta nie zostały jeszcze potwierdzone w teście rzeczywistej sesji.** Samo wyświetlenie QR, otrzymanie cookies lub HTTP 200 nie jest traktowane jako zalogowanie.

**Nowa część wersji 0.4: natywne napisy VTT/SRT.** Windows CI potwierdził tekst zsynchronizowany z zegarem Media Foundation, pauzę, nakładanie fragmentów, luki, przewijanie wstecz oraz przełączanie skrótem C. Osobne rzeczywiste interakcje sprawdziły menu jakości i czyszczenia cache oraz paginację panelu odpowiedzi. Szczegóły i granice tych prób są w raporcie poniżej.

## Pobieranie i uruchomienie

Paczki dla przetestowanego kodu [`186859b`](https://github.com/barury11/RustTok/commit/186859b3a0708677c2d7a07c0f2dbb046cdbf86a) pochodzą z [przebiegu 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151):

| Paczka | Rozmiar EXE | Rozmiar ZIP | Weryfikacja |
|---|---:|---:|---|
| [Windows x64](https://github.com/barury11/RustTok/actions/runs/46254981151/artifacts/15307907743) | 1 923 584 bajty, około 1,83 MiB | 1 008 289 bajtów | Kompilacja oraz rzeczywiste wykonanie na Windows x64 |
| [Windows ARM64](https://github.com/barury11/RustTok/actions/runs/46254981151/artifacts/15307836440) | 1 720 832 bajty, około 1,64 MiB | 954 852 bajtów | Kompilacja, kontrola PE i pakowanie; bez wykonania na ARM64 |

Rozpakuj odpowiedni ZIP i uruchom `RustTok.exe`. Windows 10/11 potrzebuje składników Media Foundation; Windows N wymaga Media Feature Pack. Artefakty tego przebiegu mają retencję do 2026-12-29; źródło i raport pozostają w repozytorium. Kolejne paczki powstają w [GitHub Actions](https://github.com/barury11/RustTok/actions).

```powershell
.\RustTok.exe
.\RustTok.exe --library
.\RustTok.exe --profile tiktok
.\RustTok.exe "C:\Filmy\przyklad.mp4"
.\RustTok.exe "C:\Filmy\przyklad.mp4" --captions "C:\Filmy\przyklad.vtt"
.\RustTok.exe "https://www.tiktok.com/@scout2015/video/6718335390845095173"
.\RustTok.exe "https://www.tiktok.com/@chillezy/photo/7240568259186019630"
```

Dokładny stan testów i dowody opisuje [dokumentacja weryfikacji](https://github.com/barury11/RustTok/blob/main/docs/validation.md). ARM64 jest kompilowany i pakowany; wykonanie na fizycznym urządzeniu ARM64 pozostaje osobną bramką. Pakiety nie mają podpisu Authenticode.

Przebieg potwierdził **134 testy przenośne, 213 testów Windows i trzy dodatkowe jawne testy Media Foundation**. [Bieżący raport](docs/verification-0.4-native-captions.json) wiąże wyniki z dokładnym kodem, zawiera 108 wymaganych niezależnych kontroli nowych scenariuszy i zachowuje ograniczenia każdej próby. Pobrano oryginalne ZIP-y x64, ARM64, smoke i notices; niezależnie przeliczono SHA-256, sprawdzono zawartość paczek, architekturę PE i zgodność informacji licencyjnych. Publiczne wyszukiwanie nadal nie dostarczyło potwierdzonych wyników. **Pełna zgodność ze wszystkimi funkcjami TikToka nie jest ukończona.**

![Rzeczywisty RustTok z natywnymi napisami nad syntetycznym filmem testowym](docs/screenshots/native-captions-0.4.png)

Zrzut pochodzi z tego samego przebiegu i przedstawia **syntetyczny film oraz lokalny plik VTT**. To nie jest obraz napisów pobranych z TikToka. Obejrzano także SRT, końcowy stan próby menu oraz panel po powrocie z odpowiedzi; dokładny zakres oglądu i sumy obrazów są zapisane w raporcie. PNG zachowują piksele oryginalnych zrzutów GPU.

## Obecny zakres

| Funkcja | Zachowanie 0.4 |
|---|---|
| Publiczne wideo | Dane posta, niezmienione adresy CDN, własny odtwarzacz, pauza, głośność, przewijanie, zapętlenie i prędkość 0,5× / 1× / 1,5× / 2× |
| Pełny ekran | Przycisk lub F11; powrót przez F11 albo Esc. Rzeczywisty test potwierdził przywrócenie zwykłego i zmaksymalizowanego okna, nowe klatki i brak ponownego ładowania materiału |
| Ustawienia i jakość | Natywne menu pod przyciskiem Ustawienia i Ctrl+,; Auto oraz opublikowane warianty H.264. Zewnętrzny test UIA potwierdził wybór rzeczywistej pozycji menu, inne źródło tego samego posta, przywrócenie pozycji i 19 nowych klatek |
| Czyszczenie cache | Rzeczywista akcja menu usunęła nieużywany plik testowy, zachowała aktywny materiał i pliki chronione, zwolniła blokadę zmiany źródła i pozwoliła dalej odtwarzać film. Anulowanie i błędy mają oddzielne testy backendu |
| Napisy | Własna nakładka DirectWrite, lokalne VTT/SRT oraz obsługiwane ścieżki z metadanych filmu. Lokalny test użył CLI + C; osobny publiczny probe potwierdził pobranie i parser jednej ścieżki. Menu Napisy, dialog plików i zdalna nakładka nie mają jeszcze osobnej próby UI E2E |
| Odtwarzanie w trakcie pobierania | Własny IMFByteStream nad ograniczonym plikiem; zgodny MP4 z metadanymi na początku i znaną długością |
| Plan B odtwarzania | Pełne pobranie do cache dla pozostałych kontenerów; pojedynczy fallback, gdy Media Foundation odrzuci źródło progresywne |
| Karuzele zdjęć | imagePost, WIC, Direct2D, poprzednie/następne zdjęcie, licznik, EXIF i klawiatura; Media Foundation odtwarza opublikowaną ścieżkę dźwiękową bez restartu przy zmianie zdjęcia |
| Odkrywaj | Początkowy publiczny zestaw /foryou; bez deklaracji pełnego spersonalizowanego feedu i nieskończonej paginacji |
| Profile | Publiczne dane i częściowa lista postów z /embed/@użytkownik |
| Komentarze i odpowiedzi | Publiczny odczyt z kursorami serwera. Rzeczywisty test UIA otworzył wątek, zwiększył liczbę odpowiedzi 20 → 40 (20 nowych ID) i przywrócił poprzedni panel wraz z pozycją przewinięcia |
| Opisy i statystyki | Rzeczywiste wartości, jeśli są w odpowiedzi; brak pola pozostaje brakiem danych |
| Zapisane i udostępnianie | Lokalne zakładki oraz kopiowanie oryginalnego linku |
| Historia na tym komputerze | Do 1000 rzeczywiście pokazanych materiałów, kolejność ostatniego oglądania, wznowienie filmu i zdjęcia; osobne czyszczenie historii zachowuje bibliotekę i zakładki |
| Szukaj w bibliotece | Lokalny filtr autora i opisu w bibliotece, zapisanych lub historii; nie wysyła zapytania do TikToka |
| Zarządzanie biblioteką | Jawny komunikat limitu i usuwanie wpisów; oryginalny plik pozostaje na dysku |
| Pliki i playlisty | Lokalne wideo, bezpośredni HTTPS i playlisty JSON |
| Konto | Natywny QR, anulowanie, wygaśnięcie, odmowa, nonce, sprawdzanie sesji, logout i opcjonalny DPAPI; pełna autoryzacja wymaga potwierdzonej sesji użytkownika |
| Wyszukiwanie | Adapter i UI; dotychczasowe publiczne próby bez danych, więc funkcja nie jest oznaczana jako działająca |
| Funkcje społeczne i tworzenie | Pełny FYP/Following, like/follow, wysyłanie komentarzy, DM, powiadomienia, publikacja, LIVE, Duet/Stitch i efekty nie mają jeszcze kompletnej zweryfikowanej implementacji |

[Macierz funkcji](docs/features.md) odróżnia implementację, pomiar i ograniczenia usługi. Dostępność danych może różnić się między sesjami i regionami.

## Konto i sesja

Przycisk **Konto** otwiera natywne okno i sprawdza bieżącą sesję. Wybierz **Utwórz kod QR**, zeskanuj kod w TikToku na telefonie i potwierdź logowanie. Klient dopiero po zgodności jednorazowego sekretu oraz poprawnej odpowiedzi account/info może pokazać potwierdzoną tożsamość. Nie zapisuje haseł i nie importuje sesji przeglądarki.

Zapamiętanie sesji jest opcjonalne. Cookies pochodzą wyłącznie z odpowiedzi otrzymanych przez RustTok, są dobierane do domeny i ścieżki, a ich trwały zapis chroni DPAPI bieżącego użytkownika Windows. Odtworzenie pliku nie jest dowodem ważnego logowania. Wylogowanie usuwa lokalny zapis nawet przy odmowie serwera; brak zdalnego potwierdzenia jest pokazywany wprost. Stare odpowiedzi HTTP nie mogą odtworzyć sesji po wylogowaniu.

W badanej sesji serwis zwrócił limit prób QR (error_code=7). Klient zatrzymuje takie próby; nie rotuje hostów, urządzeń ani proxy po odmowie. Szczegóły: [integracja](docs/integration.md).

## Sterowanie

Ctrl+T — Odkrywaj; Ctrl+F — szukaj w bibliotece; Ctrl+Shift+F — szukaj w TikToku; Ctrl+H — historia; Ctrl+O — pliki; Ctrl+L — link; Ctrl+V — link ze schowka; F5 — odświeżenie; ↑/↓ — poprzedni/następny post; Spacja/K — pauza; M — wyciszenie; R — prędkość filmu lub muzyki; C — napisy; B — lokalna zakładka. ←/→ przewija film lub zmienia zdjęcie. F11 przełącza pełny ekran, a Ctrl+, otwiera **Ustawienia**. Kontrolki mają obsługę Tab, Enter i Windows UI Automation.

**Ustawienia → Napisy** pozwala otworzyć plik VTT/SRT w UTF-8 albo wybrać obsługiwaną ścieżkę z metadanych bieżącego filmu. Skrót **C** wyłącza napisy, ponownie włącza wczytane lub wybiera pierwszą dostępną opublikowaną ścieżkę. Tekst podąża za zegarem odtwarzacza, także po pauzie i przewinięciu; nakładające się fragmenty są wyświetlane razem. Wczytane napisy pozostają przy zmianie jakości tego samego posta. Wybranie innego materiału usuwa poprzednią ścieżkę. Aplikacja obsługuje zwykły tekst z czasami: nie generuje transkrypcji, nie wykonuje stylów VTT i nie zapisuje wyboru ścieżki na kolejne uruchomienie.

**Ustawienia** zawierają wybór jakości i **Wyczyść nieużywany cache**. Dostępne warianty zależą od konkretnego posta; Auto wybiera dostępne źródło, bez adaptacyjnego przełączania jakości w trakcie odtwarzania. Gdy wybrany wariant przestaje być dostępny, aplikacja prosi o inny wybór. Czyszczenie nie przeładowuje odtwarzanego materiału; podczas usuwania chwilowo blokuje jego zmianę, pozostawiając pauzę, przewijanie i głośność. Jeżeli trwa przygotowanie innego źródła, operacja może zakończyć się komunikatem bez usunięcia plików i bez automatycznego ponowienia. Esc najpierw opuszcza pełny ekran; w zwykłym oknie anuluje oczekujące lub trwające czyszczenie. Anulowanie po rozpoczęciu usuwania może dać częściowy wynik.

Historia powstaje po faktycznym pokazaniu klatki lub zdjęcia. Sam import, zaznaczenie lub nieudane pobranie nie oznacza obejrzenia. „Wyczyść historię” usuwa lokalne wpisy oglądania; „Usuń z biblioteki” usuwa wybraną pozycję i jej lokalną zakładkę oraz historię, zachowując oryginalny plik użytkownika. Wyszukiwanie lokalne jest odrębne od niepotwierdzonego wyszukiwania serwisu.

## Wydajność i zasoby

- Jeden proces. Dwa ograniczone workery rozdzielają żądania danych i transfer filmu; komentarze nie anulują odtwarzanego strumienia. Krótkotrwały worker konta działa przy operacjach logowania.
- Stan lokalny zapisuje osobny, śpiący między zmianami worker. Ma jedną aktywną i jedną oczekującą migawkę; najnowszy stan zastępuje starszy oczekujący. DPAPI i zapis dyskowy nie pracują w pętli renderowania, a zamknięcie aplikacji potwierdza ostatni zapis.
- UI nie wykonuje synchronicznych żądań sieciowych. Pauza i minimalizacja wyłączają ciągłe odświeżanie. Dla muzyki zdjęć wystarcza aktualizacja kontrolek co 250 ms, bez odpytywania klatek wideo; nieruchome zdjęcie bez audio nie potrzebuje tego timera.
- Transfer używa bufora 64 KiB. Skompresowany film trafia na dysk, a Media Foundation przekazuje klatki do współdzielonego D3D11.
- Cache i pliki progresywne mieszczą się w 512 MiB; pojedynczy film ma limit 128 MiB. Seek do niepobranego fragmentu czeka na pobranie prefiksu — nie jest to transport HTTP Range.
- Ręczne czyszczenie cache korzysta z istniejącego workera transferu, z limitem 4096 odwiedzonych wpisów na operację; nie dodaje wątku ani timera odpytywania. Pełny ekran zachowuje ten sam odtwarzacz. Nowy przebieg obejmuje pełny ekran, interakcję menu jakości i czyszczenie cache, ale nie wyznacza osobnego kosztu tych funkcji ani przewagi nad innymi klientami.
- Zdjęcie: do 12 MiB wejścia, 16 megapikseli przed skalowaniem i bok do 2048 pikseli w teksturze. WIC działa poza UI.
- Napisy: do 512 KiB pliku, 4096 fragmentów, 4 KiB na fragment i 8 KiB tekstu nakładki. Odczyt korzysta z istniejącego workera danych; tekst jest przeliczany na granicy fragmentu lub po przewinięciu, a DirectWrite przechowuje ostatni układ. Napisy nie dodają wątku, timera ani skanowania sąsiednich plików.
- Audio zdjęć: pełne pobranie do 16 MiB w tym samym cache, przez własny WinHTTP i kontekst posta. Pauza, przewijanie, wyciszenie i głośność używają tego samego silnika co filmy. CI sprawdza zegar i stany odtwarzania z wyciszonym wyjściem; nie jest odsłuchem fizycznych głośników.
- Nie ma zewnętrznego proxy pobierającego treści ani ukrytej przeglądarki. Podpisane adresy mediów pozostają niezmienione.

Szybki start zależy także od kontenera, kodeka, sieci i serwera. Rozmiar EXE nie jest pomiarem RAM ani dowodem najszybszego klienta. Test progresywny sprawdza start przed końcem transferu; nie jest benchmarkiem innych aplikacji. Zobacz [wydajność](docs/performance.md).

## Budowanie i testy

Przypięty toolchain: Rust 1.100.1, MSVC. Bez Node i pakietów JavaScript. Skrypty testowe uruchamiaj w PowerShell 7 (`pwsh`); sama aplikacja go nie wymaga. FFmpeg służy wyłącznie do generowania syntetycznej próbki testowej; nie jest częścią klienta.

```powershell
cargo test --locked --all-targets
cargo clippy --locked --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo build --locked --release --target x86_64-pc-windows-msvc
.\scripts\smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
.\scripts\native-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
.\scripts\photo-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
.\scripts\resume-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe -Video .\.test-fixtures\progressive.mp4
.\scripts\caption-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe -Video .\.test-fixtures\progressive.mp4
.\scripts\controls-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
.\scripts\thread-smoke.ps1 -Executable .\target\x86_64-pc-windows-msvc\release\rusttok.exe
cargo run --locked --release --target x86_64-pc-windows-msvc --example caption_probe -- .\test-output\native-captions-provider.json
cargo run --locked --release --target x86_64-pc-windows-msvc --example service_probe -- .\test-output\native-provider.json
cargo run --locked --release --target x86_64-pc-windows-msvc --example photo_probe -- .\test-output\native-photo-provider.json
```

Testy modelu, parserów, cookie jar i layoutu działają na Linux. Rzeczywiste COM, WIC, WinHTTP, DPAPI, Media Foundation i UIA wymagają Windows. Publiczne próby są raportowane osobno: zielony workflow bez udanego raportu usługi nie dowodzi dostępności TikToka.

Próbkę `.test-fixtures/progressive.mp4` tworzy `scripts/make-stream-fixture.sh` w CI. Test wznowienia odtwarza ją, zapisuje faktycznie obejrzaną pozycję przez worker i DPAPI, ponownie otwiera źródło oraz wymaga nowych klatek i postępu zegara po seek. Nie jest testem samego odczytu zapisanego numeru.

Paczka przenośna zawiera sześć plików: EXE, krótką instrukcję, dane kompilacji z dokładnym commitem, sumę SHA-256 oraz dwa pliki informacji licencyjnych. Zrzuty, pełna dokumentacja i filmy testowe pozostają w repozytorium lub osobnym artefakcie smoke. CI generuje informacje zależności po testach przenośnych i przekazuje je obu kompilacjom Windows jako artefakt `RustTok-dependency-notices`; duże pliki wynikowe nie są przechowywane w Git. Pakowanie sprawdza zgodność `Cargo.lock`, wersji kompilatora i sum obu plików, a ich skróty zapisuje także w `build-info.json`.

Do lokalnego pakowania najpierw uruchom `cargo fetch --locked`, `rustup component add rust-docs --toolchain 1.100.1` i `python scripts/generate-notices.py` (Python 3.11+). Generator odczytuje rozwiązany graf obu docelowych architektur przez `cargo metadata --locked --offline`, zachowuje oryginalne bajty licencji zależności i kopiuje informacje biblioteki standardowej przypiętego Rust. Powstają `THIRD_PARTY_NOTICES.txt`, `RUST-STANDARD-LIBRARY-NOTICES.html` oraz `docs/dependency-notices.json`, ignorowane przez Git. Generator i Python nie są potrzebne do uruchomienia aplikacji.

Repozytorium i artefakty nie zawierają cookies konta, tokenów QR, podpisanych URL-i CDN ani pobranych filmów. Preferencje i opcjonalna sesja znajdują się w `%LOCALAPPDATA%\RustTok`, w osobnych plikach DPAPI.

## Dokumentacja

- [Scenariusze architektury](docs/scenarios.md)
- [Transport i granice integracji](docs/integration.md)
- [Macierz funkcji](docs/features.md)
- [Wydajność](docs/performance.md)
- [Weryfikacja i dowody](docs/validation.md)
- [Bieżący raport 0.4 — napisy, interakcje, wyniki i paczki](docs/verification-0.4-native-captions.json)
- [Historyczny raport 0.4 — kod 475f3b1](docs/verification-0.4-native-controls.json)
- [Historyczny raport 0.4 — kod 1f8511c](docs/verification-0.4.json)
- [Natywny tor mediów](docs/media.md)
- [Historyczny pomiar 0.3](docs/verification-0.3.json)
