# Wydajność 0.4

## Ograniczenie kosztów

RustTok nie zawiera ani nie uruchamia silnika przeglądarki. Interfejs i tekst są renderowane natywnie, a Media Foundation korzysta z urządzenia D3D11 klienta. Callbacki i worker przesyłają zdarzenia do głównej pętli; sieć i zapis cache nie blokują wątku UI.

- Jeden proces, dwa ograniczone workery danych i transferu, krótkotrwały worker konta; bez runtime Tokio.
- Jeden osobny worker zapisu sesji śpi między zmianami. Przechowuje jedną aktywną i jedną najnowszą oczekującą migawkę, a DPAPI i zapis dyskowy wykonuje poza UI. Postęp odtwarzania trafia do migawki najwyżej co 10 sekund istniejącego timera i przy opuszczaniu źródła; brak dodatkowego timera zapisu w bezczynności.
- Zablokowana pętla GetMessage, gdy nie ma pracy. Timer odtwarzania jest wyłączany dla pauzy i minimalizacji.
- Wirtualizowana lista filmów i szczegółów; renderer otrzymuje widoczne wiersze.
- Szczegóły są łamane według pomiarów DirectWrite, z cache ostatniego zestawu i rozmiaru panelu. Limit 128 KiB wejścia oraz 2048 fragmentów ogranicza koszt układania tekstu; pominięcie dalszej części jest jawnie sygnalizowane.
- Przesyłanie skompresowanego strumienia buforem 64 KiB, bez trzymania całego MP4 w RAM.
- Jeden bieżący film i najwyżej jeden prefetch. Nowy wybór anuluje nieaktualną pracę; stare wyniki nie mogą zmienić bieżącego filmu.
- Cache dyskowy 512 MiB, pojedynczy plik do 128 MiB; wybrany plik jest przypięty podczas czyszczenia.
- Ręczne czyszczenie ma jedno osobne oczekujące żądanie w istniejącym workerze transferu. Przed usuwaniem uzgadnia z UI bieżące przypięcia i blokuje zmianę źródła; nie tworzy kolejnego workera ani aktywnej pętli oczekiwania. Enumeracja jest ograniczona do 4096 wpisów, a pliki progresywne i obce nazwy pozostają poza usuwaniem. Zajętość, przekroczenie czasu uzgodnienia lub anulowanie nie uruchamiają automatycznej kolejnej próby.
- Pełny ekran zmienia styl i rozmiar tego samego okna; zachowuje silnik Media Foundation oraz źródło. Menu Ustawienia korzysta z natywnych kontrolek Windows, bez dodatkowego renderera ani timera.
- Lista jakości powstaje z opublikowanych wariantów H.264 i współdzieli limit 64 adresów mediów. Wybór jest związany z postem i jedną grupą lustrzanych adresów; nie generuje URL-i ani nowych wersji pliku.
- Napisy mają jedną ograniczoną kolejkę w istniejącym workerze danych, bez nowego wątku lub timera. Wejście ma limit 512 KiB i 4096 fragmentów; indeks przedziałów pomija nieaktywne fragmenty. Gotowy tekst jest używany ponownie do najbliższej granicy czasowej, a renderer zachowuje jeden układ DirectWrite. Przewinięcie wstecz unieważnia cache tekstu. Maksymalnie 8 KiB tekstu trafia do nakładki; fizyczny obszar ma ograniczoną wysokość z wielokropkiem.
- Release: opt-level 3, fat LTO, jedna jednostka codegen, panic abort, usunięte symbole, statyczny CRT.

## Istotny kompromis

MP4 faststart ze znaną długością korzysta z własnego IMFByteStream nad rosnącym plikiem. Brak kolejnych bajtów oznacza oczekiwanie, nigdy fałszywe EOF. Odczyt asynchroniczny działa na prywatnej kolejce MF; seek i anulowanie mają generacje operacji. Spool mieści się we wspólnym budżecie dyskowym. Inny kontener, nieznana długość lub odrzucenie streamu przez MF mają ograniczoną drogę pełnego pobrania. Seek do niepobranego fragmentu czeka na pobranie prefiksu; nie jest to HTTP Range.

Statyczna karuzela nie uruchamia timera wideo. WIC dekoduje wybrane zdjęcie, nakłada EXIF i skaluje do boku 2048; Direct2D otrzymuje gotowe PBGRA8. Limit wynosi 12 MiB wejścia, 16 MP źródła i 16 MiB gotowych pikseli. Ścieżka dźwiękowa korzysta z tego samego silnika MF i pliku do 16 MiB w istniejącym cache; kontrolki odświeżają się co 250 ms, bez sprawdzania klatek wideo. Pauza i minimalizacja wyłączają ten timer.

Ręczna zmiana jakości otwiera właściwe źródło ponownie i przywraca bieżącą pozycję przez seek. Może wymagać nowego transferu; nie jest bezszwowym adaptacyjnym przełączaniem bitrate. Auto zachowuje zwykły dobór opublikowanych źródeł i dostępnego cache. Brak wybranego wariantu po odświeżeniu danych kończy się jawnym błędem, bez pobierania innej jakości pod tą samą etykietą.

Bieżący przebieg kodu `186859b` obejmuje napisy oraz rzeczywiste interakcje menu jakości/cache i panelu odpowiedzi. Nie mierzy osobnego kosztu każdej funkcji. Wszystkie obserwacje poniżej są związane ze swoim kodem i przebiegiem; różnic między pojedynczymi pomiarami nie traktujemy jako benchmarku wersji.

Początkowy publiczny feed obecnie zawiera mało filmów i nie daje potwierdzonego kursora następnej strony. Nie jest to ograniczenie szybkości renderera ani dowód wydajnego pełnego feedu konta.

## Co mierzy CI

`ui-process.json` dotyczy rzeczywistego PID RustTok w gotowym pustym oknie. Zawiera private bytes, working set, peak working set, wątki, przyrost czasu CPU i długość próbki około jednej sekundy. Równolegle działa odczyt UIA; raport jawnie opisuje ten kontekst. PID procesu obserwującego nie jest doliczany.

`native-tiktok-process.json` mierzy ten sam zestaw pamięci podczas prawdziwego odtwarzania publicznego filmu. Sprawdza też brak procesów potomnych oraz modułów przeglądarki.

`ui.json`, `playback.json` i `native-tiktok.json` zapisują czas do pierwszego Present, liczbę klatek przekazanych do D3D11, czas odtwarzania i wybrany typ urządzenia grafiki. Urządzenie D3D11 hardware nie jest samo w sobie dowodem sprzętowego dekodowania kodeka — raport nie oznacza tego jako potwierdzone.

Są to pojedyncze obserwacje współdzielonego runnera, nie benchmark porównawczy. Cel „najlżejszy i najszybszy” wymaga serii cold/warm startów na konkretnym Windows, pomiaru pierwszej klatki i percentyli przewijania, różnych DPI/rozdzielczości oraz porównania identycznych klipów przy tej samej sieci.

`native-progressive.json` pochodzi z rzeczywistego Media Foundation i syntetycznego 45-sekundowego MP4. Producent podaje 64 KiB co 40 ms i wstrzymuje dopływ ponad 2 MiB do pierwszego skutecznego TransferVideoFrame. Test wymaga `bytes_at_first_frame < bytes_total`, następnie sprawdza seek, anulowanie i usunięcie pliku. To dowód działania niepełnego źródła, nie pomiar sieci TikToka.

`native-photo.json` wymaga dwóch odmiennych zdjęć publicznego posta, rzeczywistej akcji UI i dwóch zrzutów. Test audio wymaga rzeczywistego `HasAudio`, braku wideo, postępu zegara i jednego ładowania muzyki podczas zmiany slajdu. `native-audio.json` oddzielnie sprawdza pauzę, seek, wznowienie i zatrzymanie z syntetycznym MP3. Testy są wyciszone i nie potwierdzają odsłuchu głośników. Funkcje konta pozostają niezweryfikowane; sekcje wyników poniżej są przypisane do konkretnych rewizji.

## Bieżąca obserwacja 0.4 — napisy i interakcje, kod 186859b

Źródło: [przebieg 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151), kod [`186859b`](https://github.com/barury11/RustTok/commit/186859b3a0708677c2d7a07c0f2dbb046cdbf86a), [dokładny raport](verification-0.4-native-captions.json). To pojedyncze próbki współdzielonego Windows x64, bez porównania z innymi klientami lub wcześniejszymi wersjami.

| Sytuacja | Private bytes | Working set | Peak working set | Wątki |
|---|---:|---:|---:|---:|
| Gotowe puste okno | 19,49 MiB | 40,09 MiB | 41,45 MiB | 15 |
| Publiczne wideo | 142,56 MiB | 163,98 MiB | 165,89 MiB | 31 |

Surowe wartości dla pustego okna: 20 439 040, 42 037 248 i 43 466 752 bajtów; dla wideo: 149 487 616, 171 950 080 i 173 953 024 bajtów. Proces obserwujący jest wyłączony z pomiaru. Nie odnotowano procesów potomnych ani modułów przeglądarki w próbie publicznego filmu.

Próbka gotowego okna trwała 1091,353 ms i objęła 0,000 ms czasu CPU, czyli 0,000% jednego rdzenia. Równolegle działał odczyt UIA. To nie jest pomiar długotrwałej bezczynności ani obciążenia podczas dekodowania.

Kontrolowany producent syntetycznego MP4 pozwolił pokazać pierwszą klatkę przy 327 680 z 9 431 969 bajtów, po 162 ms. Zaliczono rzeczywisty seek, anulowanie i usunięcie pliku. Wynik potwierdza dekodowanie przed EOF; nie opisuje opóźnienia CDN TikToka.

Próba napisów VTT wznowiła rzeczywisty zegar o 1,060 s i pokazała 32 nowe klatki; SRT o 1,060 s i 31 klatek. Każda użyła jednego źródła. To kontrola poprawności odtwarzania, nie osobny benchmark kosztu napisów.

Menu jakości i cache wykonano przez UIA. Po wyborze opublikowanego wariantu zarejestrowano 19 nowych klatek i przywrócenie pozycji; czyszczenie zakończyło się z zachowaniem aktywnego źródła. Nie wyznaczono osobnego porównawczego kosztu menu ani czyszczenia.

EXE x64 ma 1 923 584 bajty, a ARM64 1 720 832 bajty. Rozmiar ZIP-u x64 wynosi 1 008 289 bajtów, a ARM64 — 954 852 bajty. Archiwa pobrano ponownie i lokalnie sprawdzono SHA-256, sześć plików paczki, PE i notices. Rozmiar EXE nie jest pomiarem RAM. ARM64 ma potwierdzoną kompilację; wykonanie na ARM64, sprzętowe dekodowanie kodeka i odsłuch fizycznego audio pozostają poza tymi wynikami.

## Historyczna obserwacja 0.4 — natywne sterowanie, kod 475f3b1

Źródło: [przebieg 46223787006](https://github.com/barury11/RustTok/actions/runs/46223787006), kod [`475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f`](https://github.com/barury11/RustTok/commit/475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f), [pełny raport natywnych kontrolek](verification-0.4-native-controls.json). To jedna obserwacja współdzielonego Windows x64, bez porównania z wcześniejszymi wersjami lub innymi klientami. Wszystkie liczby w tej sekcji pochodzą z tego przebiegu.

| Sytuacja | Private bytes | Working set | Peak working set | Wątki |
|---|---:|---:|---:|---:|
| Gotowe puste okno | 20,89 MiB | 43,91 MiB | 43,91 MiB | 15 |
| Odtwarzanie publicznego TikToka | 129,14 MiB | 154,02 MiB | 165,58 MiB | 34 |

Surowe wartości pamięci dla pustego okna to 21 905 408, 46 047 232 i 46 047 232 bajty; dla publicznego wideo: 135 409 664, 161 501 184 i 173 625 344 bajty. Proces obserwujący nie jest doliczany. Nie stwierdzono procesów potomnych; odczyt modułów podczas publicznego wideo nie wykazał silnika przeglądarki. Urządzenie D3D11 było sprzętowe, ale `hardware_decode_verified=false`: nie potwierdza to sprzętowego dekodowania kodeka.

Próbka pustego okna trwała 1 089,133 ms i objęła 15,625 ms czasu CPU, czyli 1,435% jednego rdzenia. W tym czasie równolegle działał zewnętrzny odczyt UIA. Pierwszy Present pustego okna nastąpił po 451,5129 ms. Nie jest to długoterminowy pomiar bezczynności ani obciążenia podczas odtwarzania.

Publiczny film `6718335390845095173`: pierwszy Present po 28,7357 ms, pierwsza klatka po 964,9645 ms, łącznie 96 przekazanych klatek. Pierwsze źródło było `progressive_stream`, bez fallbacku; przy pierwszej klatce transport miał już wszystkie 1 307 586 z 1 307 586 bajtów. `first_frame_before_download_complete=false` pozostaje wynikiem tego odczytu. Zastosowanie źródła progresywnego nie jest samo w sobie dowodem wcześniejszej klatki.

Osobny kontrolowany producent przekazał pierwszą klatkę po 156 ms przy 262 144 z 9 433 690 bajtów. Dekoder pokazał 23 klatki; zaliczono seek, anulowanie i usunięcie pliku. Ten test potwierdza dekodowanie przed EOF dla kontrolowanego źródła, nie czas transferu z CDN TikToka.

### Jakość, pełny ekran i wznowienie w tym przebiegu

Rzeczywisty publiczny film przełączono do opublikowanego wariantu H.264 o rozmiarze 576×1024 i bitrate 1 376 802 bit/s. ID posta pozostało to samo, adres źródła zmienił się na adres z wybranej grupy, a liczba ładowań wzrosła z 1 do 2; dekoder potwierdził podane wymiary. Zegar przed wyborem wskazywał 2,018771 s. Cel przywrócenia wyniósł 2,0188335 s, pierwsza nowa prezentacja miała czas 2,0372918 s, a następnie 2,5520211 s po 16 nowych klatkach. Nie użyto fallbacku. Są to pozycje czasu mediów, nie pomiar opóźnienia całej zmiany jakości.

W lokalnym teście wznowienia zapisano przez DPAPI 1,0399985 s i przywrócono taki sam cel seek. Pierwsza nowa prezentacja nastąpiła przy 1,0582902 s; końcowy czas wyniósł 2,374684 s, z 59 nowymi klatkami po wznowieniu. W ramach tej samej próby pełny ekran przeszedł sześć faz obejmujących zwykłe i zmaksymalizowane okno. Potwierdzono 24 nowe klatki, postęp zegara i stałą liczbę ładowań źródła 2 → 2. Początkowy i przywrócony zewnętrzny prostokąt okna to [0, 0, 1024, 728], przy monitorze [0, 0, 1024, 768] i DPI 96. Rzeczywistych przejść między monitorami o różnych DPI nie testowano.

Publiczny post zdjęciowy miał 16 zdjęć. WIC i własny UI potwierdziły dwa odmienne obrazy 0 i 1 oraz normalną akcję nawigacji. Muzyka miała `HasAudio=true`, `HasVideo=false` i jedno ładowanie źródła. Zegar przeszedł z 0,6867501 s przed zmianą zdjęcia do 0,6867709 s po akcji i 0,9375418 s po prezentacji drugiego obrazu. Timer wynosił 250 ms, a transferów klatek wideo było 0. Test był wyciszony; nie potwierdza słyszalności fizycznego wyjścia audio.

Przy żądanym 1,5× rzeczywisty stosunek postępu czasu mediów do zegara monotonicznego wyniósł około 1,49815× dla wideo i 1,51307× dla lokalnego MP3. Zaliczone zostały gettery tempa bieżącego i domyślnego oraz przywrócenie 1×. Oddzielny test audio potwierdził pauzę, zakończony seek, wznowienie i stop. Nie jest to długoterminowy pomiar synchronizacji dźwięku.

### Paczki i granice pomiaru

Skrypt wykonany na Windows podał EXE x64 o rozmiarze 1 839 104 bajtów i EXE ARM64 o rozmiarze 1 647 104 bajtów oraz sprawdził ich rzeczywiste nagłówki PE. Metadane GitHub i zgodne logi uploadu podają ZIP x64 965 225 bajtów i ZIP ARM64 915 973 bajty. W tym przeglądzie nie pobrano ponownie archiwów do lokalnego sprawdzenia ich zawartości i SHA-256; dokładny sposób weryfikacji opisują [raport](verification-0.4-native-controls.json) i [walidacja](validation.md).

Każda paczka zawiera sześć plików: EXE, krótką instrukcję, dane kompilacji, sumę EXE i dwa pliki notices. Generator w CI objął 65 zależności rejestrowych; notices mają 152 352 oraz 1 512 515 bajtów przed kompresją. Te dokumenty nie są wczytywane przez działającą aplikację. Zrzuty i filmy testowe znajdują się w osobnych artefaktach.

Rozmiar pliku nie jest pomiarem RAM. Nie potwierdzono wykonania ARM64, sprzętowego dekodowania kodeka, fizycznej słyszalności audio ani przewagi nad innymi klientami. Testy czyszczenia cache obejmują pliki, ochronę aktywnego źródła i synchronizację, ale nie są pomiarem czasu kliknięcia i wykonania całej akcji menu.

## Historyczna obserwacja 0.4 — kod 1f8511c

Źródło: [workflow 46215165343](https://github.com/barury11/RustTok/actions/runs/46215165343), kod [`1f8511c2aae9397e1c52d815f2e0caaf76d2f731`](https://github.com/barury11/RustTok/commit/1f8511c2aae9397e1c52d815f2e0caaf76d2f731), [pełny raport](verification-0.4.json). Wszystkie poniższe wartości dotyczą tej jednej rewizji i jednego przebiegu Windows x64. Nie są porównaniem z innym klientem ani z wersją 0.3.

| Sytuacja | Private bytes | Working set | Peak working set | Wątki |
|---|---:|---:|---:|---:|
| Gotowe puste okno | 20,14 MiB | 42,11 MiB | 43,61 MiB | 15 |
| Odtwarzanie publicznego TikToka | 140,79 MiB | 161,75 MiB | 165,02 MiB | 32 |

Surowe wartości pamięci dla pustego okna wynoszą 21 123 072, 44 150 784 i 45 723 648 bajtów; dla wideo 147 632 128, 169 603 072 i 173 031 424 bajtów. Pamięć procesu obserwującego nie jest doliczana. Próby nie wykazały procesów potomnych; próba wideo nie wykazała modułów przeglądarki. Pomiar pustego okna obejmuje również śpiący worker zapisu sesji.

Próbka pustego okna trwała 1 090,008 ms. Przyrost czasu CPU wyniósł 31,25 ms, czyli 2,867% jednego rdzenia w tej próbce. Równolegle działał zewnętrzny odczyt UIA. To krótka obserwacja gotowego okna, nie długoterminowy pomiar idle ani koszt dekodowania filmu. Pierwszy Present pustego okna nastąpił po 427,5227 ms.

Publiczny film: pierwszy Present po 49,6763 ms, pierwsza klatka po 1 224,7818 ms, 75 przekazanych klatek i 2,0113331 s odtwarzania. Źródłem był `progressive_stream`, `playback_from_cache=false`, `stream_fallback_used=false`. Gdy pojawiła się pierwsza klatka, transport miał 1 068 196 z 1 068 196 bajtów; `first_frame_before_download_complete=false`. Wynik osobnego kontrolowanego testu nie zastępuje tej obserwacji.

Kontrolowany producent podał pierwszą klatkę po 163 ms przy 327 680 z 9 435 725 bajtów. Rzeczywisty dekoder przekazał 23 klatki; zaliczono seek, anulowanie i usunięcie pliku. Test potwierdza dekodowanie przed EOF. Jego czas nie jest pomiarem CDN TikToka.

Publiczny post zdjęciowy miał 16 zdjęć. WIC i własny UI pokazały odmienne obrazy 0 i 1. Muzyka miała `HasAudio=true`, `HasVideo=false` i dokładnie jedno ładowanie źródła; zegar przeszedł od 0,6291043 s przed zmianą do 0,6291876 s po akcji oraz 0,7365626 s po pokazaniu drugiego zdjęcia. Timer wynosił 250 ms, a liczba transferów klatek wideo 0. Odtwarzanie było wyciszone; fizyczna słyszalność nie była badana.

Przy żądanym 1,5× rzeczywisty stosunek postępu czasu mediów do czasu monotonicznego wyniósł 1,49808× dla wideo i 1,52541× dla lokalnego audio. Osobno sprawdzono bieżące oraz domyślne tempo Media Foundation i przywrócenie 1×. Test obejmował próbkę co najmniej 0,75 s; nie jest precyzyjnym długoterminowym pomiarem synchronizacji.

Wznowienie rzeczywistego filmu lokalnego: zapis DPAPI 1,0399985 s, cel seek 1,0399985 s, pierwsza nowa prezentacja 1,0567068 s, następnie 1,6042269 s i 20 nowych klatek. To wynik ponownego otwarcia źródła po asynchronicznym zapisie i odczycie, nie samej serializacji numeru pozycji.

EXE x64: 1 780 736 bajtów, ZIP: 2 023 089 bajtów. EXE ARM64: 1 597 440 bajtów, ZIP: 1 974 611 bajtów. Rozmiary, SHA-256 i architektury PE sprawdzono po pobraniu paczek. Rozmiar EXE nie jest pomiarem RAM. Wykonanie ARM64, sprzętowe dekodowanie kodeka i przewaga nad innymi klientami pozostają niezweryfikowane.

## Zapisana obserwacja wydania 0.3

Źródło: [workflow 46205784681](https://github.com/barury11/RustTok/actions/runs/46205784681), kod `161c77d74f641aa8b4e0d20bd4bed9461104fcaa`, [surowy raport](verification-0.3.json).

| Sytuacja | Private bytes | Working set | Peak working set |
|---|---:|---:|---:|
| Gotowe puste okno | 21,6 MiB | 41,5 MiB | 43,3 MiB |
| Odtwarzanie publicznego TikToka | 90,1 MiB | 117,1 MiB | 121,1 MiB |

Puste okno: 1105,0 ms próbki, 0,0 ms przyrostu czasu CPU, 0,0% jednego rdzenia w tej próbce. Równolegle działał zewnętrzny odczyt UIA. To nie jest pomiar CPU podczas odtwarzania.

Publiczny film: pierwszy Present po 48,5 ms, pierwsza klatka po 1677,4 ms; odtworzono 2,03 s i przekazano 78 klatek. Media były pobrane natywnie do cache przed otwarciem przez Media Foundation. Własny transport/parser potwierdził też 2 filmy Odkrywaj, 9 dostępnych wpisów profilu oraz kolejne strony komentarzy (20 i 20). Wyszukiwanie pozostało niedostępne.

EXE x64: 1104896 bajtów. EXE ARM64: 1001984 bajtów. Rozmiary ZIP, SHA-256 oraz identyfikatory architektur PE sprawdzono po pobraniu artefaktów. Nie są to pomiary zużycia pamięci przez program.

Powyższych wartości nie należy przedstawiać jako gwarancji na każdym Windows ani przewagi nad innymi klientami. Nie wykonano porównania tych samych klipów w innych aplikacjach.
