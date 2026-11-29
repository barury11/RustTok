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

Statyczna karuzela nie uruchamia timera wideo. WIC dekoduje wybrane zdjęcie, nakłada EXIF i skaluje do boku 2048; Direct2D otrzymuje gotowe PBGRA8. Limit wynosi 12 MiB wejścia, 16 MP źródła i 16 MiB gotowych pikseli. Muzyka karuzeli nie jest jeszcze odtwarzana.

Początkowy publiczny feed obecnie zawiera mało filmów i nie daje potwierdzonego kursora następnej strony. Nie jest to ograniczenie szybkości renderera ani dowód wydajnego pełnego feedu konta.

## Co mierzy CI

`ui-process.json` dotyczy rzeczywistego PID RustTok w gotowym pustym oknie. Zawiera private bytes, working set, peak working set, wątki, przyrost czasu CPU i długość próbki około jednej sekundy. Równolegle działa odczyt UIA; raport jawnie opisuje ten kontekst. PID procesu obserwującego nie jest doliczany.

`native-tiktok-process.json` mierzy ten sam zestaw pamięci podczas prawdziwego odtwarzania publicznego filmu. Sprawdza też brak procesów potomnych oraz modułów przeglądarki.

`ui.json`, `playback.json` i `native-tiktok.json` zapisują czas do pierwszego Present, liczbę klatek przekazanych do D3D11, czas odtwarzania i wybrany typ urządzenia grafiki. Urządzenie D3D11 hardware nie jest samo w sobie dowodem sprzętowego dekodowania kodeka — raport nie oznacza tego jako potwierdzone.

Są to pojedyncze obserwacje współdzielonego runnera, nie benchmark porównawczy. Cel „najlżejszy i najszybszy” wymaga serii cold/warm startów na konkretnym Windows, pomiaru pierwszej klatki i percentyli przewijania, różnych DPI/rozdzielczości oraz porównania identycznych klipów przy tej samej sieci.

`native-progressive.json` pochodzi z rzeczywistego Media Foundation i syntetycznego 45-sekundowego MP4. Producent podaje 64 KiB co 40 ms i wstrzymuje dopływ ponad 2 MiB do pierwszego skutecznego TransferVideoFrame. Test wymaga `bytes_at_first_frame < bytes_total`, następnie sprawdza seek, anulowanie i usunięcie pliku. To dowód działania niepełnego źródła, nie pomiar sieci TikToka.

`native-photo.json` wymaga dwóch odmiennych zdjęć publicznego posta, rzeczywistej akcji UI i dwóch zrzutów. Audio karuzeli i funkcje konta pozostają niezweryfikowane.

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
