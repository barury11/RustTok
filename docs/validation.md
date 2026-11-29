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

## Zweryfikowana obserwacja 0.4 — baza d63c197

[Przebieg 46209906023](https://github.com/barury11/RustTok/actions/runs/46209906023) dla kodu [`d63c19750a47d2e99778952c7aa8e38867adb567`](https://github.com/barury11/RustTok/commit/d63c19750a47d2e99778952c7aa8e38867adb567) zakończył się sukcesem. Poniższe wyniki dotyczą dokładnie tej rewizji, przed późniejszymi zmianami odtwarzania muzyki karuzeli i obsługi terminalnych stanów QR. Nie potwierdzają wykonania późniejszego kodu.

Sprawdzono nie tylko wynik całego workflow, ale też wszystkie trzy zadania i osobne kroki publicznego wideo, danych oraz zdjęć. Pełny zapis, powiązania SHA, raporty procesu i wyniki kontroli paczek znajdują się w [verification-0.4.json](verification-0.4.json).

| Zakres | Zaobserwowany wynik |
|---|---|
| Przenośne testy | 65 zaliczonych, 0 błędów; formatowanie i Clippy zaliczone |
| Windows x64 | 103 testy zaliczone; dwa pominięte w zwykłej serii testy Media Foundation uruchomiono następnie osobno i oba zaliczono |
| Windows ARM64 | Kompilacja, Clippy i pakowanie zaliczone; wykonanie testów oraz aplikacji na ARM64 nie było sprawdzane |
| Własne okno i UIA | Rzeczywisty renderer i natywne kontrolki; brak procesów potomnych i modułów przeglądarki |
| Publiczne wideo | 2,031083 s odtwarzania, 76 przekazanych klatek, źródło `progressive_stream`, bez pełnego pobrania awaryjnego |
| Progresywny dekoder z kontrolowanym źródłem | Pierwsza klatka przy 589 824 z 9 432 387 bajtów; seek, anulowanie i usunięcie pliku zaliczone |
| Publiczne dane | 2 wpisy Odkrywaj, 9 dostępnych wpisów profilu, 20 komentarzy i kolejnych 20 nowych ID; kursory 0 → 20 → 40 |
| Wyszukiwanie | `passed=false`, `status=unavailable`; poprawne zarejestrowanie odmowy/braku obsługi nie oznacza działających wyników |
| Publiczna karuzela | Post zawierał 16 zdjęć; dwa pierwsze zdekodowano przez WIC i pokazano w natywnym UI po normalnej akcji nawigacji 0 → 1; odciski pikseli i zrzuty są różne |
| Audio karuzeli i konto | `photo_audio_verified=false`, `account_features_verified=false`; inicjalizacja QR i testy parsera nie są zalogowaniem użytkownika |

W publicznej próbie pierwsza klatka pojawiła się po 966,3635 ms, ale w tej chwili pobrano już całe 1 068 196 bajtów. Jej `first_frame_before_download_complete=false` nie jest zastępowane wynikiem osobnego testu. W kontrolowanym teście rzeczywistego Media Foundation pierwsza klatka pojawiła się po 351 ms, gdy źródło nadal było niepełne; są to dwa różne rodzaje dowodu.

Pobrano trzy ZIP-y — x64, ARM64 oraz smoke — i sprawdzono ich rozmiary oraz SHA-256 względem metadanych artefaktów tego przebiegu. EXE zgadzają się z `build-info.json`, `SHA256SUMS.txt` i architekturą PE; paczki nie mają podpisu Authenticode. Odtwarzanie, dekodowanie i UI potwierdzono tylko na x64.

Zrzuty z tego samego przebiegu: [puste okno](screenshots/native-ui-0.4.png), [publiczne wideo](screenshots/native-tiktok-0.4.png), [pierwsze zdjęcie](screenshots/native-photo-first-0.4.png) i [drugie zdjęcie](screenshots/native-photo-0.4.png). Konwersja BMP do PNG zachowała wszystkie widoczne piksele, bez retuszu, skalowania ani składania. Po automatycznym złożeniu raportu wykonano również osobny przegląd wizualny czterech obrazów: spójny własny interfejs, film oraz licznik zdjęć 1/16 i 2/16. Pole `capture_checks.manual_visual_review_performed=false` w JSON opisuje wcześniejszy etap automatyczny; raportu nie zmieniano wstecz.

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
