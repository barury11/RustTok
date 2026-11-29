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
- Release: opt-level 3, fat LTO, jedna jednostka codegen, panic abort, usunięte symbole, statyczny CRT.

## Istotny kompromis

MP4 faststart ze znaną długością korzysta z własnego IMFByteStream nad rosnącym plikiem. Brak kolejnych bajtów oznacza oczekiwanie, nigdy fałszywe EOF. Odczyt asynchroniczny działa na prywatnej kolejce MF; seek i anulowanie mają generacje operacji. Spool mieści się we wspólnym budżecie dyskowym. Inny kontener, nieznana długość lub odrzucenie streamu przez MF mają ograniczoną drogę pełnego pobrania. Seek do niepobranego fragmentu czeka na pobranie prefiksu; nie jest to HTTP Range.

Statyczna karuzela nie uruchamia timera wideo. WIC dekoduje wybrane zdjęcie, nakłada EXIF i skaluje do boku 2048; Direct2D otrzymuje gotowe PBGRA8. Limit wynosi 12 MiB wejścia, 16 MP źródła i 16 MiB gotowych pikseli. Ścieżka dźwiękowa korzysta z tego samego silnika MF i pliku do 16 MiB w istniejącym cache; kontrolki odświeżają się co 250 ms, bez sprawdzania klatek wideo. Pauza i minimalizacja wyłączają ten timer.

Ręczna zmiana jakości otwiera właściwe źródło ponownie i przywraca bieżącą pozycję przez seek. Może wymagać nowego transferu; nie jest bezszwowym adaptacyjnym przełączaniem bitrate. Auto zachowuje zwykły dobór opublikowanych źródeł i dostępnego cache. Brak wybranego wariantu po odświeżeniu danych kończy się jawnym błędem, bez pobierania innej jakości pod tą samą etykietą.

Pełny ekran, wybór jakości i ręczne czyszczenie cache dodano po kodzie `1f8511c`. Ich nowe wykonanie i koszty na Windows oczekują na następny CI. Zapisane obserwacje poniżej pozostają wynikami wcześniejszego kodu i nie dowodzą kosztu tych zmian ani udanego przełączenia jakości.

Początkowy publiczny feed obecnie zawiera mało filmów i nie daje potwierdzonego kursora następnej strony. Nie jest to ograniczenie szybkości renderera ani dowód wydajnego pełnego feedu konta.

## Co mierzy CI

`ui-process.json` dotyczy rzeczywistego PID RustTok w gotowym pustym oknie. Zawiera private bytes, working set, peak working set, wątki, przyrost czasu CPU i długość próbki około jednej sekundy. Równolegle działa odczyt UIA; raport jawnie opisuje ten kontekst. PID procesu obserwującego nie jest doliczany.

`native-tiktok-process.json` mierzy ten sam zestaw pamięci podczas prawdziwego odtwarzania publicznego filmu. Sprawdza też brak procesów potomnych oraz modułów przeglądarki.

`ui.json`, `playback.json` i `native-tiktok.json` zapisują czas do pierwszego Present, liczbę klatek przekazanych do D3D11, czas odtwarzania i wybrany typ urządzenia grafiki. Urządzenie D3D11 hardware nie jest samo w sobie dowodem sprzętowego dekodowania kodeka — raport nie oznacza tego jako potwierdzone.

Są to pojedyncze obserwacje współdzielonego runnera, nie benchmark porównawczy. Cel „najlżejszy i najszybszy” wymaga serii cold/warm startów na konkretnym Windows, pomiaru pierwszej klatki i percentyli przewijania, różnych DPI/rozdzielczości oraz porównania identycznych klipów przy tej samej sieci.

`native-progressive.json` pochodzi z rzeczywistego Media Foundation i syntetycznego 45-sekundowego MP4. Producent podaje 64 KiB co 40 ms i wstrzymuje dopływ ponad 2 MiB do pierwszego skutecznego TransferVideoFrame. Test wymaga `bytes_at_first_frame < bytes_total`, następnie sprawdza seek, anulowanie i usunięcie pliku. To dowód działania niepełnego źródła, nie pomiar sieci TikToka.

`native-photo.json` wymaga dwóch odmiennych zdjęć publicznego posta, rzeczywistej akcji UI i dwóch zrzutów. Test audio wymaga rzeczywistego `HasAudio`, braku wideo, postępu zegara i jednego ładowania muzyki podczas zmiany slajdu. `native-audio.json` oddzielnie sprawdza pauzę, seek, wznowienie i zatrzymanie z syntetycznym MP3. Testy są wyciszone i nie potwierdzają odsłuchu głośników. Funkcje konta pozostają niezweryfikowane; sekcje wyników poniżej są przypisane do konkretnych rewizji.

## Zapisana obserwacja 0.4 — kod 1f8511c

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
