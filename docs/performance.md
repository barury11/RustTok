# Wydajność 0.4

## Ograniczenie kosztów

RustTok nie zawiera ani nie uruchamia silnika przeglądarki. Interfejs i tekst są renderowane natywnie, a Media Foundation korzysta z urządzenia D3D11 klienta. Callbacki i worker przesyłają zdarzenia do głównej pętli; sieć i zapis cache nie blokują wątku UI.

- Jeden proces, dwa ograniczone workery danych i transferu, krótkotrwały worker konta; bez runtime Tokio.
- Zablokowana pętla GetMessage, gdy nie ma pracy. Timer odtwarzania jest wyłączany dla pauzy i minimalizacji.
- Wirtualizowana lista filmów i szczegółów; renderer otrzymuje widoczne wiersze.
- Szczegóły są łamane według pomiarów DirectWrite, z cache ostatniego zestawu i rozmiaru panelu. Limit 128 KiB wejścia oraz 2048 fragmentów ogranicza koszt układania tekstu; pominięcie dalszej części jest jawnie sygnalizowane.
- Przesyłanie skompresowanego strumienia buforem 64 KiB, bez trzymania całego MP4 w RAM.
- Jeden bieżący film i najwyżej jeden prefetch. Nowy wybór anuluje nieaktualną pracę; stare wyniki nie mogą zmienić bieżącego filmu.
- Cache dyskowy 512 MiB, pojedynczy plik do 128 MiB; wybrany plik jest przypięty podczas czyszczenia.
- Release: opt-level 3, fat LTO, jedna jednostka codegen, panic abort, usunięte symbole, statyczny CRT.

## Istotny kompromis

MP4 faststart ze znaną długością korzysta z własnego IMFByteStream nad rosnącym plikiem. Brak kolejnych bajtów oznacza oczekiwanie, nigdy fałszywe EOF. Odczyt asynchroniczny działa na prywatnej kolejce MF; seek i anulowanie mają generacje operacji. Spool mieści się we wspólnym budżecie dyskowym. Inny kontener, nieznana długość lub odrzucenie streamu przez MF mają ograniczoną drogę pełnego pobrania. Seek do niepobranego fragmentu czeka na pobranie prefiksu; nie jest to HTTP Range.

Statyczna karuzela nie uruchamia timera wideo. WIC dekoduje wybrane zdjęcie, nakłada EXIF i skaluje do boku 2048; Direct2D otrzymuje gotowe PBGRA8. Limit wynosi 12 MiB wejścia, 16 MP źródła i 16 MiB gotowych pikseli. Ścieżka dźwiękowa korzysta z tego samego silnika MF i pliku do 16 MiB w istniejącym cache; kontrolki odświeżają się co 250 ms, bez sprawdzania klatek wideo. Pauza i minimalizacja wyłączają ten timer.

Początkowy publiczny feed obecnie zawiera mało filmów i nie daje potwierdzonego kursora następnej strony. Nie jest to ograniczenie szybkości renderera ani dowód wydajnego pełnego feedu konta.

## Co mierzy CI

`ui-process.json` dotyczy rzeczywistego PID RustTok w gotowym pustym oknie. Zawiera private bytes, working set, peak working set, wątki, przyrost czasu CPU i długość próbki około jednej sekundy. Równolegle działa odczyt UIA; raport jawnie opisuje ten kontekst. PID procesu obserwującego nie jest doliczany.

`native-tiktok-process.json` mierzy ten sam zestaw pamięci podczas prawdziwego odtwarzania publicznego filmu. Sprawdza też brak procesów potomnych oraz modułów przeglądarki.

`ui.json`, `playback.json` i `native-tiktok.json` zapisują czas do pierwszego Present, liczbę klatek przekazanych do D3D11, czas odtwarzania i wybrany typ urządzenia grafiki. Urządzenie D3D11 hardware nie jest samo w sobie dowodem sprzętowego dekodowania kodeka — raport nie oznacza tego jako potwierdzone.

Są to pojedyncze obserwacje współdzielonego runnera, nie benchmark porównawczy. Cel „najlżejszy i najszybszy” wymaga serii cold/warm startów na konkretnym Windows, pomiaru pierwszej klatki i percentyli przewijania, różnych DPI/rozdzielczości oraz porównania identycznych klipów przy tej samej sieci.

`native-progressive.json` pochodzi z rzeczywistego Media Foundation i syntetycznego 45-sekundowego MP4. Producent podaje 64 KiB co 40 ms i wstrzymuje dopływ ponad 2 MiB do pierwszego skutecznego TransferVideoFrame. Test wymaga `bytes_at_first_frame < bytes_total`, następnie sprawdza seek, anulowanie i usunięcie pliku. To dowód działania niepełnego źródła, nie pomiar sieci TikToka.

`native-photo.json` wymaga dwóch odmiennych zdjęć publicznego posta, rzeczywistej akcji UI i dwóch zrzutów. Test audio wymaga rzeczywistego `HasAudio`, braku wideo, postępu zegara i jednego ładowania muzyki podczas zmiany slajdu. `native-audio.json` oddzielnie sprawdza pauzę, seek, wznowienie i zatrzymanie z syntetycznym MP3. Testy są wyciszone i nie potwierdzają odsłuchu głośników. Funkcje konta pozostają niezweryfikowane; sekcje wyników poniżej są przypisane do konkretnych rewizji.

## Zapisana obserwacja 0.4 — baza d63c197

Źródło: [workflow 46209906023](https://github.com/barury11/RustTok/actions/runs/46209906023), kod [`d63c19750a47d2e99778952c7aa8e38867adb567`](https://github.com/barury11/RustTok/commit/d63c19750a47d2e99778952c7aa8e38867adb567), [pełny raport](verification-0.4.json). To pojedyncza obserwacja tej rewizji, przed późniejszymi zmianami muzyki karuzeli i QR; nie jest pomiarem późniejszego kodu ani porównaniem z wersją 0.3.

| Sytuacja | Private bytes | Working set | Peak working set | Wątki |
|---|---:|---:|---:|---:|
| Gotowe puste okno | 19,9 MiB | 43,4 MiB | 43,4 MiB | 14 |
| Odtwarzanie publicznego TikToka | 124,2 MiB | 147,0 MiB | 151,6 MiB | 28 |

Surowe wartości dla pustego okna wynoszą odpowiednio 20 877 312, 45 539 328 i 45 539 328 bajtów; dla odtwarzania 130 183 168, 154 124 288 i 159 010 816 bajtów. Pamięć procesów obserwujących nie jest wliczona do procesu klienta. Obie próby nie wykazały procesów potomnych; próba wideo nie wykazała modułów przeglądarki.

Próbka pustego okna trwała 1094,195 ms. Przyrost czasu CPU wyniósł 0,0 ms, czyli 0,0% jednego rdzenia w tej próbce. Równolegle działał zewnętrzny odczyt UIA. W raporcie publicznego odtwarzania nie ma pomiaru CPU, więc wartości z pustego okna nie opisują kosztu dekodowania. Pierwszy Present pustego okna nastąpił po 340,6797 ms.

Publiczny film: pierwszy Present po 33,9318 ms, pierwsza klatka po 966,3635 ms, 76 przekazanych klatek i 2,031083 s odtwarzania. Źródłem był `progressive_stream`, `playback_from_cache=false`, `stream_fallback_used=false`. Gdy pojawiła się pierwsza klatka, transport miał już 1 068 196 z 1 068 196 bajtów; w tej próbie nie zaobserwowano klatki przed końcem pobierania.

Oddzielny test powolnego, kontrolowanego producenta podał pierwszą klatkę po 351 ms przy 589 824 z 9 432 387 bajtów. Rzeczywisty dekoder przekazał 23 klatki; zaliczono seek, anulowanie oraz usunięcie pliku. Ten test potwierdza możliwość rozpoczęcia dekodowania przed EOF, ale jego 351 ms nie jest czasem startu publicznego filmu ani wynikiem pomiaru sieci TikToka.

Publiczny post zdjęciowy zawierał 16 zdjęć; potwierdzono WIC i własny UI dla zdjęć 0 oraz 1 z różnymi pikselami. Pierwszy Present okna tej próby wyniósł 33,4517 ms — nie jest to czas załadowania pierwszego zdjęcia. Muzyka nie była w tym przebiegu odtwarzana ani mierzona (`photo_audio_verified=false`).

EXE x64: 1 592 832 bajty, ZIP: 1 227 430 bajtów. EXE ARM64: 1 437 696 bajtów, ZIP: 1 183 451 bajtów. Rozmiary i SHA-256 sprawdzono po pobraniu paczek; rozmiar pliku nie jest pomiarem RAM. Wykonanie ARM64 i sprzętowe dekodowanie kodeka pozostają niezweryfikowane. Żadna z powyższych wartości nie stanowi gwarancji czasu startu, zużycia pamięci ani przewagi nad innym klientem.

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
