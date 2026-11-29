# Weryfikacja wersji 0.4

Bieżące dowody dotyczą kodu `186859b` i [przebiegu 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151); pełny zapis zawiera [raport napisów i interakcji](verification-0.4-native-captions.json). Wyniki `475f3b1`, `1f8511c` i 0.3 pozostają niżej jako oddzielna historia.

## Obowiązkowe bramki deterministyczne

1. `cargo fmt --check`, Clippy z `-D warnings`, testy przenośne.
2. Kompilacja i Clippy Windows x64 oraz ARM64.
3. Wykonanie Windows unit tests na x64: m.in. COM/UIA, granice cookies/Referer, odrzucanie obcych redirectów i tokeny oficjalnego API.
4. Rzeczywiste okno z własnym rendererem, zrzut GPU BMP i weryfikacja pikseli sidebara.
5. Rzeczywiste dekodowanie syntetycznego H.264/AAC, przynajmniej osiem przekazanych klatek i dodatni postęp czasu.
6. Zewnętrzny proces UI Automation sprawdza root RustTok i natywne przyciski; brak providerów Chrome/WebView.
7. Odczyt pamięci i CPU rzeczywistego procesu klienta oraz wymagany brak jego procesów potomnych.
8. IMFByteStream: niepełny odczyt, callback COM, seek/cancellation, close, ucięty transfer, limity i lifetime. Osobny jawny test rzeczywistego dekodera musi rozpocząć klatki przed końcem transferu i zapisać `native-progressive.json`.
9. WIC: syntetyczne JPEG/PNG, EXIF, downscale i limity. Sesja: własny RFC6265 jar, scope/expiry, odrzucenie starego Set-Cookie po logout, DPAPI round-trip i parser stanów QR z testowymi danymi.
10. Audio-only MP3 przez rzeczywisty Media Foundation: cache, wykrycie toru audio, postęp zegara, pauza, zakończony seek, wznowienie i zatrzymanie. Osobne testy QR wymagają zatrzymania po odmowie, wygaśnięciu lub nieznanym stanie nawet przy sprzecznym potwierdzeniu.
11. Prędkość 1,5× dla filmu i muzyki: rzeczywisty postęp czasu mediów względem zegara monotonicznego, zgodny getter oraz przywrócenie 1×. Ustawienie samego pola w interfejsie nie zalicza testu.
12. Historia i wznowienie: faktyczna prezentacja klatki, asynchroniczny zapis przez worker i DPAPI, odczyt tego pliku, ponowne wybranie źródła, zakończony seek i nowe klatki z postępem zegara. Osobno migracja starszej sesji, limity MRU, stabilna kolejność widoku historii, zachowanie biblioteki przy czyszczeniu oraz błąd końcowego zapisu.
13. Granice transportu: HTTP 401/403, rozpoznana weryfikacja, limit oraz nieprawidłowy typ mediów kończą bieżącą operację bez próby kolejnego kandydata i bez odświeżenia metadanych. Testy audio sprawdzają też fragmentację nagłówka, ucięty plik i błędy częściowego zapisu.
14. Warianty jakości: rzeczywiście opublikowane deskryptory, grupy lustrzanych adresów, wiązanie z ID posta, odświeżenie signed URL, brak cichego Auto po utracie wyboru oraz wspólny limit adresów. Nieprawidłowe opcjonalne deskryptory nie mogą odebrać wcześniejszej możliwości odtwarzania w Auto.
15. Czyszczenie cache: ochrona aktywnego pliku i wyniku przygotowanego po kliknięciu, osobna kolejka, Busy, timeout, anulowanie, shutdown, częściowy wynik, obce pliki i zablokowany plik Windows. Testy guardu UI i helpera nie są pełną próbą kliknięcia menu.
16. Pełny ekran podczas lokalnego wznowienia: wejście i wyjście dla zwykłego i zmaksymalizowanego okna, nowe klatki oraz postęp zegara, zgodne przywrócenie geometrii i niezmieniona liczba ładowań źródła. Zmiana monitora i DPI pozostaje osobną próbą.
17. Pakowanie: generator notices z obu grafów Cargo, zablokowany lockfile i przypięty Rust, kontrola SHA-256 dokumentów, rzeczywiste nagłówki MZ/PE/PE32+ i architektura EXE, zgodność commita oraz dokładnie sześć deklarowanych plików przed uploadem.
18. Napisy: parser VTT/SRT, limity, nakładanie i luki, przewijanie wstecz, odrzucanie wyników starego posta lub żądania, ochrona transportu i osobna ograniczona kolejka istniejącego workera.
19. `caption-smoke.ps1`: dwa osobne procesy z lokalnymi syntetycznymi napisami i rzeczywistym 45-sekundowym MP4. Zewnętrzny klient UIA zatrzymuje film i przewija suwak, odczytuje właściwy tekst oraz brak tekstu w luce, używa skrótu C, wznawia i wymaga nowych klatek, postępu zegara MF i końcowego zrzutu GPU. Test nie wysyła żądań TikTok.

Przed testami audio CI sprawdza usługi i urządzenia Windows. Gdy tymczasowy runner nie ma wyjścia, skrypt CI instaluje przypięty oficjalny VB-CABLE po sprawdzeniu SHA-256 oraz ważnych podpisów instalatora i katalogu sterownika. Raport `audio-environment.json` dokumentuje tę konfigurację. Nie jest to zależność aplikacji na komputerze użytkownika; nie zmienia się egzekwowania podpisów sterowników. Osobny raport `native-audio.json` nadal musi potwierdzić rzeczywiste odtwarzanie.

## Niezależne próby publicznego serwisu

- `controls-smoke.ps1`: zewnętrzny klient UIA otwiera rzeczywiste menu Ustawienia, rozwija jakość i wybiera opublikowany wariant. Gdy standardowy popup Windows jest widoczny w UIA wyłącznie jako pusty Pane, test może użyć MSAA po ponownym sprawdzeniu właściciela, nazwy, roli, stanu i granic pozycji. Raport podaje rzeczywisty mechanizm każdej akcji. Sprawdza faktyczne źródło, wymiary, przywrócenie pozycji i nowe klatki. Następnie uruchamia czyszczenie, wymaga usunięcia testowego nieużywanego pliku, zachowania plików chronionych i dalszego odtwarzania.
- `thread-smoke.ps1`: UIA otwiera komentarze i rzeczywisty wątek rodzica, ładuje następną stronę odpowiedzi i wraca. Raport porównuje tożsamość wątku, kursory, nowe ID oraz niezerowy scroll i zawartość przywróconego panelu.
- `caption_probe`: jedno wejście na stały publiczny post, a następnie najwyżej jedno pobranie jawnie opublikowanej ścieżki VTT/SRT. Brak obsługiwanej ścieżki, puste dane i odmowa pozostają `passed=false`; kod wyjścia 0 oznacza zapisanie raportu opcjonalnej dostępności, a nie zaliczenie funkcji. Próba nie testuje UI i nie potwierdza wszystkich formatów napisów TikToka.
- `native-smoke.ps1`: stały publiczny post `@scout2015/video/6718335390845095173` przez WinHTTP, parser Rust, progresywne źródło lub cache, Media Foundation i własny UI. Próba wymaga rzeczywistego przełączenia do innego opublikowanego wariantu H.264 tego samego posta, nowego źródła, przywróconej pozycji, nowych klatek i postępu zegara. Mniej niż dwa odpowiednie warianty nie zalicza tego testu. Początkowe `/foryou` jest osobno sprawdzane przez `service_probe`; licznik pierwszej klatki nie zakłada, że CDN będzie wolniejszy od dekodera.
- `service_probe`: rzeczywiste odczyty feedu, profilu, pierwszej i kolejnej strony komentarzy. Wyszukiwanie jest zapisywane jako osobna obserwacja, również gdy serwis nie zwróci danych. Odpowiedzi komentarza są próbą najwyżej dwóch stron rzeczywistego rodzica; druga wymaga udanej pierwszej i prawdziwego kursora. Odmowa nie powoduje ponowienia ani zaliczenia funkcji.
- `photo_probe` i `photo-smoke.ps1`: publiczna karuzela, WinHTTP/WIC, dwie odmienne bitmapy Direct2D i przejście przez normalną akcję UI. Próba UI wymaga audio-only MF, postępu zegara i zachowania jednej ścieżki muzyki przez zmianę zdjęcia; niezależny probe WIC sprawdza tylko obrazy. Odtwarzanie jest wyciszone — test nie potwierdza dźwięku usłyszanego z fizycznych głośników.

Te kroki nie są deterministyczne: serwis, sieć i region mogą odmówić dostępu. Dlatego wynik każdej próby znajduje się w jej raporcie. Błąd wymaganego odtwarzania, odczytu lub karuzeli kończy job niepowodzeniem; kolejne niezależne próby nadal zapisują diagnostykę. Zbudowane pliki mogą pozostać artefaktem nieudanego przebiegu do analizy, ale taki przebieg nie potwierdza wydania. Wyszukiwanie oraz dodatkowe integracje oznaczone w raporcie jako opcjonalne mają osobny status, który nie jest zastępowany statusem całego joba.

## Interpretacja dowodów

- BMP jest obrazem rzeczywistego backbuffera D3D11; nie makietą ani składanym obrazem.
- Raport odtwarzania sprawdza przekazane klatki i zegar odtwarzacza, a nie sam HTTP 200.
- Publiczne MP4 i cookies nie są publikowane w artefaktach. Raporty zawierają statusy, liczniki, publiczne ID i parametry, bez podpisanych URL-i.
- Profile mogą zawierać wpisy bez adresu odtwarzania. Liczba dostępnych filmów nie jest całkowitą liczbą postów konta.
- ARM64 jest kompilowany i pakowany; jego rzeczywiste wykonanie na urządzeniu ARM64 nie jest potwierdzone przez runner x64.
- Funkcje zalogowanego konta, wysyłanie wiadomości i publikacja nie są testowane ani oznaczane jako działające.

Wcześniejszy `verification-0.2.json` opisuje historyczny wariant hybrydowy i nie stanowi weryfikacji obecnej architektury. Bieżące dowody należy wiązać z dokładnym SHA nowego kodu i jego uruchomieniem GitHub Actions.

## Bieżąca zweryfikowana obserwacja 0.4 — kod 186859b

[Przebieg 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151) dla kodu [`186859b3a0708677c2d7a07c0f2dbb046cdbf86a`](https://github.com/barury11/RustTok/commit/186859b3a0708677c2d7a07c0f2dbb046cdbf86a) zakończył trzy zadania sukcesem. Źródło sprawdzono w logach checkoutu każdego zadania; wymagane kroki zweryfikowano osobno. [Pełny raport](verification-0.4-native-captions.json) zawiera oryginalne obserwacje, 108 wymaganych niezależnych kontroli nowych scenariuszy, sumy plików i granice interpretacji. Wcześniejsze nieudane próby testu menu zachowano w historii raportu; nie są traktowane jako zaliczone wydania.

| Zakres | Wynik tego przebiegu |
|---|---|
| Przenośne testy | 134 zaliczone; formatowanie i strict Clippy zaliczone |
| Windows x64 | 213 testów zaliczonych; trzy pominięte w tej serii testy Media Foundation uruchomiono jawnie i zaliczono |
| Windows ARM64 | Clippy, kompilacja, PE i pakowanie zaliczone; bez wykonania na urządzeniu ARM64 |
| Lokalne VTT i SRT | CLI + C, rzeczywiste UIA pauzy/seek, tekst, overlap, luka, przewinięcie wstecz, wyłączenie/włączenie, postęp zegara, nowe klatki i końcowe zrzuty GPU |
| Publiczna ścieżka napisów | Rzeczywisty odczyt jednej ścieżki `eng-US` WebVTT: 691 bajtów, 12 fragmentów, ostatni koniec 21,309 s; bez testu zdalnej nakładki UI |
| Wybór jakości przez menu | UIA: rzeczywista pozycja menu i inne opublikowane źródło tego samego posta; właściwe wymiary dekodera, przywrócenie czasu i 19 nowych klatek |
| Czyszczenie cache przez menu | Usunięto nieużywany plik testowy, zachowano plik aktywny oraz obce i częściowe pliki, zwolniono blokadę źródła i potwierdzono dalsze odtwarzanie |
| Panel odpowiedzi | UIA otworzyło rzeczywisty wątek; 20 → 40 odpowiedzi, 20 nowych ID, rzeczywiste kursory i przywrócenie przewinięcia panelu do 3 |
| Wyszukiwanie serwisu | HTTP 403 / `access_denied`, `passed=false`, bez potwierdzonych wyników |
| Regresje mediów | Własne UI, publiczne wideo, pełny ekran, historia/wznowienie, progresywne źródło, zdjęcia i muzyka przeszły wymagane kroki |
| Paczki | Oryginalne ZIP-y x64/ARM64, smoke i notices pobrano i niezależnie sprawdzono względem digestów GitHub oraz tego samego run/source |

### Napisy i zakres interakcji

Lokalne próby używają jawnie syntetycznego filmu i plików. VTT: postęp zegara po wznowieniu 1,060 s i 32 nowe klatki. SRT: 1,060 s i 31 nowych klatek. Każdy proces zachował jedno ładowanie źródła i zweryfikował cztery fragmenty. Nie jest to próba dialogu plików, submenu Napisy ani wyboru zdalnego języka.

Publiczny `caption_probe` ma oddzielny wynik dostępności zapisany w `native-captions-provider.json`; udane pobranie i parser nie potwierdzają zdalnej nakładki w UI. Próba lokalna nie wymaga danych TikToka. Oba rodzaje dowodu pozostają rozdzielone w raporcie.

Próba jakości/cache korzysta z normalnych interfejsów dostępności, bez prywatnych komunikatów lub wywoływania handlerów. Otwieranie Ustawień i zamknięcie okna wymagają UIA. Raport jawnie podaje użycie MSAA, jeśli wystąpiło. Test rzeczywistego czyszczenia obejmuje pomyślny przebieg; anulowanie w UI pozostaje poza tą próbą, a osobne testy backendu obejmują anulowanie, timeout i ochronę plików.

### Pliki, obrazy i granice wyniku

Sprawdzono dokładny rozmiar i SHA-256 każdego pobranego ZIP-u, bezpieczną zawartość, sześć plików paczki, sumę EXE, `build-info.json`, architekturę PE i notices. JSON-y niezależnego verifiera są ponownie porównywane z dokładnymi bajtami zweryfikowanego artefaktu smoke. Paczki nie mają podpisu Authenticode.

Obejrzano bezpośrednio bieżące PNG VTT, SRT, końcowego stanu testu jakości/cache i panelu po powrocie z odpowiedzi. Wszystkie eksportowane pary PNG/BMP porównano piksel po pikselu. Raport wymienia dokładne obejrzane pliki oraz pozostałe obrazy bez bezpośredniego oglądu. Manifest powstały w CI zachowuje `manual_visual_review_performed=false`; późniejszy ogląd jest opisany osobno.

**Pełny klient TikToka pozostaje nieukończony.** Wyszukiwanie usługi, pełny feed i profil, logowanie użytkownika E2E, mutacje konta, DM, powiadomienia, publikacja, LIVE i edytor/Duet/Stitch nie są potwierdzone jako kompletne. Nie potwierdzono też uruchomienia ARM64, sprzętowego dekodowania kodeka, fizycznego odsłuchu ani przewagi wydajnościowej nad innymi klientami. Późniejszy commit dokumentacji i obrazu nie zmienia kodu przetestowanych paczek.

## Historyczna zweryfikowana obserwacja 0.4 — kod 475f3b1

[Przebieg 46223787006](https://github.com/barury11/RustTok/actions/runs/46223787006) dla kodu [`475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f`](https://github.com/barury11/RustTok/commit/475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f) zakończył się sukcesem. Sprawdzono SHA źródła w logach wszystkich trzech zadań, ich wyniki oraz każdy wymagany krok osobno. [verification-0.4-native-controls.json](verification-0.4-native-controls.json) zawiera raporty, 76 kontroli dowodów, związki źródło–run–artefakt i ograniczenia interpretacji. Późniejszy commit dodający samą dokumentację i obrazy nie zmienia kodu tych paczek.

| Zakres | Wynik tego przebiegu |
|---|---|
| Przenośne testy | 111 zaliczonych, 0 błędów; formatowanie i strict Clippy zaliczone |
| Windows x64 | 182 zwykłe testy zaliczone; trzy pominięte w tej serii testy Media Foundation uruchomiono następnie jawnie i wszystkie zaliczono |
| Windows ARM64 | Clippy, kompilacja, kontrola architektury PE i pakowanie zaliczone; bez wykonania na urządzeniu ARM64 |
| Własne okno i UIA | Rzeczywisty renderer, natywne kontrolki i brak providerów przeglądarki; brak procesów potomnych, a w próbie publicznego wideo także brak modułów przeglądarki |
| Publiczny film | Post `6718335390845095173`, 96 przekazanych klatek, źródło `progressive_stream`, bez fallbacku |
| Rzeczywista zmiana jakości | Opublikowany H.264 576×1024 przy 1 376 802 bit/s; to samo ID posta, inny adres z wybranej grupy, 1 → 2 ładowania, zakończony seek i 16 nowych klatek |
| Pełny ekran | Sześć faz podczas lokalnego odtwarzania; przywrócono zwykłe i zmaksymalizowane okno, 24 nowe klatki, postęp zegara i stałe 2 → 2 ładowania |
| Początkowe rozmiary okna | Zewnętrzny prostokąt [0, 0, 1024, 728] mieści się w monitorze [0, 0, 1024, 768]; DPI 96. Nie wykonano przejścia między różnymi monitorami/DPI |
| Cache | Regresje plików, świeżych przypięć, kolejki, Busy, timeoutu, anulowania i zamknięcia zaliczone na Windows; osobny pełny test interakcji z akcją menu nadal niewykonany |
| Kontrolowany strumień przed EOF | Pierwsza klatka przy 262 144 z 9 433 690 bajtów; seek, anulowanie i usunięcie pliku zaliczone |
| Odkrywaj i profil | 2 początkowe posty Odkrywaj i 9 dostępnych wpisów profilu; brak potwierdzenia pełnej paginacji |
| Komentarze | 20 + 20 rekordów; 18 nowych ID na drugiej stronie; zgodny post i kursory 0 → 20 → 40 |
| Odpowiedzi na komentarz | 20 + 20 rekordów; 20 nowych ID na drugiej stronie; poprawny post i rodzic `6718335906996502534`, kursory 0 → 20 → 40 |
| Panel wątku | Testy stanu i tożsamości UIA; pełnej interakcji z panelem na żywym wątku nie wykonano |
| Wyszukiwanie serwisu | `unavailable_or_unsupported_response`, 101 ms, `parsed=false`, `passed=false`. Raport nie podaje HTTP 403 ani innego kodu HTTP; nie potwierdza wyników ani przyczyny braku danych |
| Karuzela i muzyka | 16 zdjęć, odmienne obrazy 0 i 1, rzeczywista nawigacja; audio-only Media Foundation, jedno ładowanie i ciągłość zegara, timer 250 ms, bez transferu klatek wideo |
| Lokalne audio i tempo | MP3: cache, HasAudio/HasVideo, pauza, seek, wznowienie i stop; rzeczywisty zegar 1,5× dla filmu oraz muzyki i przywrócenie 1× |
| Historia i wznowienie | DPAPI round-trip, zakończony seek, 59 nowych klatek po wznowieniu i dalszy postęp zegara |
| Konto i pozostałe ograniczenia | Brak potwierdzonego logowania użytkownika, mutacji konta, fizycznego odsłuchu audio, sprzętowego dekodowania kodeka i wykonania ARM64 |

### Co dokładnie potwierdziło odtwarzanie

Pierwsza klatka publicznego filmu pojawiła się po 964,9645 ms, gdy pobrano już wszystkie 1 307 586 bajtów. `first_frame_before_download_complete=false` jest rzeczywistym wynikiem tej próby. Osobny kontrolowany producent pokazał klatkę po 156 ms przy częściowym źródle; nie jest to pomiar CDN TikToka.

Zmiana jakości zachowała post `6718335390845095173` i użyła źródła z wybranego wariantu. Zegar przed wyborem wskazywał 2,018771 s, cel przywrócenia wyniósł 2,0188335 s, pierwsza nowa prezentacja 2,0372918 s, a końcowa 2,5520211 s. Dekoder potwierdził rozmiar 576×1024. Próba korzysta z normalnego handlera wyboru jakości i rzeczywistego dekodera; nie jest deklaracją osobnego testu wszystkich interakcji z natywnym popupem.

Test lokalnego wznowienia zapisał i odczytał przez DPAPI 1,0399985 s. Pierwsza nowa prezentacja miała czas 1,0582902 s, a końcowy zegar 2,374684 s. Pełny ekran był sprawdzany w tej samej próbie: przywrócenie obu stanów okna nie przeładowało źródła. Czasy mediów nie są pomiarem opóźnienia sieci ani benchmarkiem porównawczym.

Publiczna karuzela zachowała jedno źródło muzyki. Zegar przeszedł z 0,6867501 s przed nawigacją do 0,6867709 s po akcji i 0,9375418 s po pokazaniu drugiego zdjęcia. Próby były wyciszone; `photo_audio_audibility_verified=false` pozostaje niezmienione. Oddzielny `photo_probe` potwierdza WIC i dane zdjęć, a jego `audio_playback_verified=false` nie zastępuje niezależnego udanego testu UI z dźwiękiem.

### Paczki, informacje licencyjne i sposób sprawdzenia

Skrypt pakowania wykonany na Windows sprawdził MZ, zakres nagłówków PE, Machine 0x8664 dla x64 lub 0xAA64 dla ARM64, Magic PE32+, wersję Rust, `Cargo.lock`, notices i tożsamość źródłowego commita. Obliczył SHA-256 EXE i wymusił sześć plików: `RustTok.exe`, `README.md`, `build-info.json`, `SHA256SUMS.txt`, `THIRD_PARTY_NOTICES.txt` i `RUST-STANDARD-LIBRARY-NOTICES.html`. Manifesty budowania i sumy wypisał także do logów.

Metadane GitHub powiązano z tym samym commitem i przebiegiem; digesty ZIP porównano z logami uploadu. **W tym końcowym przeglądzie nie pobrano ponownie ZIP-ów do lokalnego przeliczenia SHA-256 i przeglądu ich zawartości.** Sposób sprawdzenia jest więc inny niż opisany niżej dla historycznego kodu `1f8511c`. Nie przenosi się mocniejszych twierdzeń ze starej paczki na nowe archiwa.

| Artefakt tego przebiegu | Rozmiar ZIP według GitHub | Ważność według metadanych UTC |
|---|---:|---|
| [Windows x64](https://github.com/barury11/RustTok/actions/runs/46223787006/artifacts/15295142114) | 965 225 bajtów | 2026-12-29 04:18:06 |
| [Windows ARM64](https://github.com/barury11/RustTok/actions/runs/46223787006/artifacts/15294987967) | 915 973 bajty | 2026-12-29 04:16:49 |
| [Raporty i zrzuty smoke](https://github.com/barury11/RustTok/actions/runs/46223787006/artifacts/15295381435) | 1 344 762 bajty | 2026-12-29 04:18:07 |
| [Informacje licencyjne](https://github.com/barury11/RustTok/actions/runs/46223787006/artifacts/15294803189) | 58 647 bajtów | 2026-12-29 04:13:19 |
| [Syntetyczne materiały testowe](https://github.com/barury11/RustTok/actions/runs/46223787006/artifacts/15295121614) | 9 412 477 bajtów | 2026-12-04 04:13:39 |

EXE x64 ma 1 839 104 bajty i SHA-256 `f64b81b5e199a17500a8c8c6592db9f115eb29cede4858a9e36aa9bce23705bc`. EXE ARM64 ma 1 647 104 bajty i SHA-256 `d46f0222d06a0045d7b2b32df5409df1f88bcffb496464f771187e87dc6b504c`. To wartości skryptu pakowania Windows, a nie niezależnego ponownego odczytu lokalnie pobranych archiwów. Pakiety nie mają podpisu Authenticode.

CI wygenerował informacje dla 65 zależności rejestrowych z grafów x64 i ARM64. `THIRD_PARTY_NOTICES.txt` ma 152 352 bajty; dokument biblioteki standardowej Rust 1.100.1 ma 1 512 515 bajtów. Ich hashe zgadzają się w obu paczkach. Oryginalne bajty notices są zachowane, duże pliki powstają jako artefakt i nie są przechowywane jako wygenerowany kod w Git. Szczegóły hashy zawiera nowy raport.

### Przegląd obrazów i niezaliczone funkcje

Bezpośrednio obejrzano dokładne PNG [pustego okna](screenshots/native-ui-0.4-controls.png) i [wznowionego filmu lokalnego](screenshots/native-resume-0.4-controls.png), oba 1008×689 pikseli. Powstały z rzeczywistych BMP D3D11 bez skalowania, rysowania lub składania i zostały przekazane ograniczonym eksportem do logu. Ich SHA-256 i zakres przeglądu znajdują się w `capture_review` raportu. Automatyczny manifest eksportu zachowuje własne `manual_visual_review_performed=false`; późniejszy odczyt obrazów jest zapisany osobno.

Aktualny PNG publicznego filmu ma 301 162 bajty i nie został objęty tym bezpośrednim przeglądem. Zrzuty publicznej karuzeli również nie były w tym przebiegu obejrzane; testy sprawdziły ich istnienie, odmienne odciski pikseli, nawigację i ciągłość audio. Oryginalne obrazy pozostają w artefakcie smoke. Starsze obrazy poniżej nie są prezentowane jako zrzuty nowego kodu.

**Pełny klient wszystkich funkcji TikToka pozostaje nieukończony.** Publiczne wyszukiwanie, pełna paginacja feedu i profilu, autoryzacja E2E użytkownika, prywatne feedy i listy konta, reakcje i inne mutacje, DM, powiadomienia, publikacja, LIVE oraz edytor/Duet/Stitch nie są zaliczone jako kompletne. Zielony workflow ani udane publiczne odtwarzanie nie dowodzą tych funkcji.

## Historyczna zweryfikowana obserwacja 0.4 — kod 1f8511c

[Przebieg 46215165343](https://github.com/barury11/RustTok/actions/runs/46215165343) dla kodu [`1f8511c2aae9397e1c52d815f2e0caaf76d2f731`](https://github.com/barury11/RustTok/commit/1f8511c2aae9397e1c52d815f2e0caaf76d2f731) zakończył się sukcesem. Sprawdzono wszystkie trzy zadania oraz osobno wymagane kroki publicznego wideo, danych i zdjęć. Pełne powiązanie źródła, raporty, wyniki i sumy paczek znajdują się w [verification-0.4.json](verification-0.4.json). Późniejsze zmiany kodu wymagają osobnego przebiegu; zmiany samej dokumentacji nie zmieniają przetestowanego EXE.

| Zakres | Zaobserwowany wynik |
|---|---|
| Przenośne testy | 101 zaliczonych, 0 błędów; formatowanie i Clippy zaliczone |
| Windows x64 | 161 zwykłych testów zaliczonych; trzy testy Media Foundation pominięte w tej serii uruchomiono następnie jawnie i wszystkie zaliczono |
| Windows ARM64 | Kompilacja, Clippy i pakowanie zaliczone; wykonania na ARM64 nie sprawdzano |
| Własne okno i UIA | Rzeczywisty renderer oraz natywne kontrolki; brak procesów potomnych i modułów przeglądarki |
| Publiczne wideo | 2,0113331 s odtwarzania, 75 przekazanych klatek, źródło `progressive_stream`, bez pełnego pobrania awaryjnego |
| Dekoder z kontrolowanym niepełnym źródłem | Pierwsza klatka przy 327 680 z 9 435 725 bajtów; seek, anulowanie i sprzątanie zaliczone |
| Publiczne dane | 2 wpisy Odkrywaj, 9 dostępnych wpisów profilu, 20 komentarzy i kolejnych 20 rekordów (19 nowych ID); kursory 0 → 20 → 40 |
| Odpowiedzi na komentarz | 20 + 20 rekordów, 20 nowych ID na drugiej stronie; poprawne powiązanie z postem i rodzicem, kursory 0 → 20 → 40 |
| Panel wątku | Zaimplementowany i objęty testami stanu oraz tożsamości UIA; osobna interakcja z pełnym panelem na żywych danych nie była testowana |
| Wyszukiwanie serwisu | HTTP 403 / `access_denied`, `passed=false`, `status=unavailable`; nie jest zaliczone jako działające |
| Publiczna karuzela | 16 zdjęć; dwie różne bitmapy WIC/Direct2D i rzeczywista akcja przejścia 0 → 1 |
| Muzyka karuzeli | `HasAudio=true`, `HasVideo=false`, jedno ładowanie, postęp zegara i ciągłość po zmianie slajdu potwierdzone; timer 250 ms, bez transferu klatek wideo |
| Audio i prędkość | Rzeczywisty MP3: pauza, seek, wznowienie i stop; rzeczywisty zegar 1,5× dla filmu i muzyki oraz powrót do 1× |
| Historia i wznowienie | DPAPI round-trip, zakończony seek, 20 nowych klatek po przywróceniu pozycji oraz dalszy postęp zegara |
| Trwałość historii | Migracja starej sesji, ograniczenia i kolejność MRU, czyszczenie bez usuwania biblioteki, scalanie zapisów i raportowanie błędu końcowego zapisu zaliczone |
| Konto i fizyczne audio | `account_features_verified=false`, `photo_audio_audibility_verified=false`; inicjalizacja QR i wyciszony zegar nie potwierdzają odpowiednio logowania ani odsłuchu głośników |

W publicznej próbie pierwsza klatka pojawiła się po 1 224,7818 ms, przy 1 068 196 z 1 068 196 pobranych bajtów. Pole `first_frame_before_download_complete=false` pozostaje rzeczywistą obserwacją tej próby. Osobny kontrolowany test Media Foundation pokazał klatkę po 163 ms, przed końcem źródła. To dwa różne dowody.

Test wznowienia zapisał 1,0399985 s, odczytał tę pozycję przez DPAPI i ponownie wybrał normalne źródło. Pierwsza prezentacja po seek miała czas 1,0567068 s; następnie zegar osiągnął 1,6042269 s. Test weryfikuje faktyczne nowe klatki, nie tylko wartość zapisaną w pliku.

Pobrano trzy oryginalne ZIP-y — x64, ARM64 i smoke — oraz sprawdzono rozmiary i SHA-256 względem metadanych dokładnie tego przebiegu. EXE zgadzają się z `build-info.json`, `SHA256SUMS.txt` i architekturami PE. Paczki nie mają podpisu Authenticode, dodatkowych EXE, bibliotek DLL ani sterowników. Odtwarzanie, dekodowanie, DPAPI i UI potwierdzono tylko na x64.

Zrzuty tego samego przebiegu: [puste okno](screenshots/native-ui-0.4.png), [publiczne wideo](screenshots/native-tiktok-0.4.png), [pierwsze zdjęcie](screenshots/native-photo-first-0.4.png), [drugie zdjęcie](screenshots/native-photo-0.4.png) i [wznowiony film lokalny](screenshots/native-resume-0.4.png). BMP przekonwertowano bezstratnie do PNG, bez retuszu, skalowania i składania. Stan osobnego przeglądu wizualnego jest zapisany w `capture_checks` raportu.

Pojedynczą niezależną próbę alternatywnego publicznego wyszukiwania i jej transport opisuje [integracja](integration.md). HTTP 200 z zerowym ciałem nie jest potwierdzoną pustą listą wyników. Pełny FYP, pełny profil, operacje konta, DM, publikacja i LIVE pozostają poza zaliczonym zakresem.

## Historyczny zweryfikowany kod i artefakty 0.3

[Przebieg 46205784681](https://github.com/barury11/RustTok/actions/runs/46205784681) dla kodu [`161c77d74f641aa8b4e0d20bd4bed9461104fcaa`](https://github.com/barury11/RustTok/commit/161c77d74f641aa8b4e0d20bd4bed9461104fcaa) zakończył wszystkie trzy zadania sukcesem. Osobno sprawdzono, że kroki publicznego odtwarzania i publicznych danych również mają `success`.

- Testy przenośne: 42 zaliczone; formatowanie i Clippy bez ostrzeżeń.
- Testy Windows: 64 zaliczone. Test Media Foundation pominięty przez zwykłe `cargo test` uruchomiono następnie jawnie z fixture H.264/AAC i zaliczono.
- Rzeczywiste okno, transfer klatek, zrzut D3D11 i kontrola UIA zaliczone; brak potomnych procesów oraz providerów przeglądarki.
- Rzeczywisty publiczny film odtworzony przez 2,03 s, 78 przekazanych klatek.
- Publiczne profile oraz dwie strony komentarzy przeszły krytyczne próby. Wyszukiwanie ma `passed=false`, `status=unavailable`; nie jest przedstawiane jako ukończona funkcja.
- Oba ZIP-y pobrano i sprawdzono względem digestów GitHub; EXE sprawdzono względem `build-info.json` i `SHA256SUMS.txt`, a nagłówek PE względem zadeklarowanej architektury. Pliki nie mają podpisu Authenticode.

Kompletny zapis: [verification-0.3.json](verification-0.3.json). [Puste natywne okno](screenshots/native-ui.png) i [rzeczywisty publiczny film](screenshots/native-tiktok.png) są bezstratnymi konwersjami BMP z tego samego przebiegu. Obrazy nie były retuszowane ani składane.

Końcowa aktualizacja raportów i zrzutów w repozytorium nie zmienia kodu źródłowego paczek wskazanych powyżej. Historyczne obrazy wariantu 0.2 usunięto z bieżącej dokumentacji; pozostają dostępne w historii Git.
