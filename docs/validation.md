# Weryfikacja wersji 0.4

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

Przed testami audio CI sprawdza usługi i urządzenia Windows. Gdy tymczasowy runner nie ma wyjścia, skrypt CI instaluje przypięty oficjalny VB-CABLE po sprawdzeniu SHA-256 oraz ważnych podpisów instalatora i katalogu sterownika. Raport `audio-environment.json` dokumentuje tę konfigurację. Nie jest to zależność aplikacji na komputerze użytkownika; nie zmienia się egzekwowania podpisów sterowników. Osobny raport `native-audio.json` nadal musi potwierdzić rzeczywiste odtwarzanie.

## Niezależne próby publicznego serwisu

- `native-smoke.ps1`: rzeczywiste `/foryou` przez WinHTTP, parser Rust, progresywne źródło lub cache, ponad dwie sekundy Media Foundation, zrzut własnego UI i obserwacja procesu. Licznik pierwszej klatki nie zakłada, że CDN będzie wolniejszy od dekodera.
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

## Zweryfikowana obserwacja 0.4 — kod 1f8511c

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
