# Wydajność 0.3

## Ograniczenie kosztów

RustTok nie zawiera ani nie uruchamia silnika przeglądarki. Interfejs i tekst są renderowane natywnie, a Media Foundation korzysta z urządzenia D3D11 klienta. Callbacki i worker przesyłają zdarzenia do głównej pętli; sieć i zapis cache nie blokują wątku UI.

- Jeden proces, jeden bounded worker, bez runtime Tokio.
- Zablokowana pętla GetMessage, gdy nie ma pracy. Timer odtwarzania jest wyłączany dla pauzy i minimalizacji.
- Wirtualizowana lista filmów i szczegółów; renderer otrzymuje widoczne wiersze.
- Szczegóły są łamane według pomiarów DirectWrite, z cache ostatniego zestawu i rozmiaru panelu. Limit 128 KiB wejścia oraz 2048 fragmentów ogranicza koszt układania tekstu; pominięcie dalszej części jest jawnie sygnalizowane.
- Przesyłanie skompresowanego strumienia buforem 64 KiB, bez trzymania całego MP4 w RAM.
- Jeden bieżący film i najwyżej jeden prefetch. Nowy wybór anuluje nieaktualną pracę; stare wyniki nie mogą zmienić bieżącego filmu.
- Cache dyskowy 512 MiB, pojedynczy plik do 128 MiB; wybrany plik jest przypięty podczas czyszczenia.
- Release: opt-level 3, fat LTO, jedna jednostka codegen, panic abort, usunięte symbole, statyczny CRT.

## Istotny kompromis

Pobrany film trafia w całości do cache przed rozpoczęciem dekodowania. Pozwala to zachować kontekst własnej sesji HTTPS i użyć natywnego Media Foundation, ale oznacza oczekiwanie zależne od wielkości filmu. Kolejny film może być gotowy wcześniej dzięki prefetch. Implementacja progresywnego IMFByteStream wymaga osobnego sprawdzenia seek, anulowania i ograniczenia buforów; nie jest deklarowana jako już wykonana.

Początkowy publiczny feed obecnie zawiera mało filmów i nie daje potwierdzonego kursora następnej strony. Nie jest to ograniczenie szybkości renderera ani dowód wydajnego pełnego feedu konta.

## Co mierzy CI

`ui-process.json` dotyczy rzeczywistego PID RustTok w gotowym pustym oknie. Zawiera private bytes, working set, peak working set, wątki, przyrost czasu CPU i długość próbki około jednej sekundy. Równolegle działa odczyt UIA; raport jawnie opisuje ten kontekst. PID procesu obserwującego nie jest doliczany.

`native-tiktok-process.json` mierzy ten sam zestaw pamięci podczas prawdziwego odtwarzania publicznego filmu. Sprawdza też brak procesów potomnych oraz modułów przeglądarki.

`ui.json`, `playback.json` i `native-tiktok.json` zapisują czas do pierwszego Present, liczbę klatek przekazanych do D3D11, czas odtwarzania i wybrany typ urządzenia grafiki. Urządzenie D3D11 hardware nie jest samo w sobie dowodem sprzętowego dekodowania kodeka — raport nie oznacza tego jako potwierdzone.

Są to pojedyncze obserwacje współdzielonego runnera, nie benchmark porównawczy. Cel „najlżejszy i najszybszy” wymaga serii cold/warm startów na konkretnym Windows, pomiaru pierwszej klatki i percentyli przewijania, różnych DPI/rozdzielczości oraz porównania identycznych klipów przy tej samej sieci.
