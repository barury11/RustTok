# Scenariusze architektury — decyzja dla 0.4

Wymóg użytkownika: własny lekki interfejs i klient w Rust, bez strony TikToka otoczonej kontrolkami. Decyzja jest wynikiem prób protokołu, nie samej deklaracji bibliotek.

| Scenariusz | Zalety | Warunek i ograniczenie | Decyzja |
|---|---|---|---|
| A. Własny Rust UI + bezpośredni HTTPS + Media Foundation | Jeden proces, brak silnika strony, własna nawigacja, małe zależności | Trzeba samodzielnie utrzymywać parsery, kontekst HTTP i protokół każdej funkcji | Wdrożony kierunek 0.3 |
| B. Oficjalne API OAuth | Udokumentowane zakresy i autoryzacja | Własna rejestracja aplikacji; Display API nie daje pełnego konsumenckiego FYP/DM/engagement | Dodatkowy przyszły adapter, nie zastępuje całego klienta |
| C. Własny UI + zewnętrzny resolver/proxy | Potencjalnie szybki prototyp | Zależność od cudzej usługi, prywatności i limitów; kod nie jest samodzielnym klientem | Odrzucony |
| D. WebView/Tauri/Electron | Szeroki zakres oficjalnej strony | Silnik i UI strony pozostają częścią produktu | Usunięty w 0.3 zgodnie z wymaganiem użytkownika |

## Plan A wdrożony w 0.3 i alternatywy w jego obrębie

1. Zachowano natywny tor Win32/D3D11/D2D/DirectWrite/Media Foundation.
2. Usunięto WebView2, jego feature Cargo, host, trasy i testy przeglądarki.
3. W 0.3 publiczne HTTPS wykonywał jeden trwały HttpClient z własnym anonimowym kontekstem i Referer dla CDN. W 0.4 żądania danych i transfery rozdzielono na dwa workery ze wspólnym własnym CookieSession.
4. `/foryou` daje początkowe posty. Brak kursora nie jest zastępowany lokalnym zapętleniem udającym nowe rekomendacje.
5. Zwykła strona profilu miała metadane bez postów. Alternatywny publiczny `/embed/@handle` dostarczył listę; aplikacja parsuje wyłącznie JSON, bez uruchamiania interfejsu embed.
6. Publiczny endpoint komentarzy dostarczył prawdziwą paginację. Klient korzysta tylko z kursora zwróconego przez serwer.
7. Wyszukiwanie, recommend API i pełna lista profilu API nie dały użytecznych danych w próbnej sesji. Odpowiedź 200 z pustym ciałem albo bez listy nie jest sukcesem funkcji.
8. Badana zewnętrzna biblioteka Rust miała proxy TikWM, niepoprawną obsługę cookies i błędów oraz niedziałający adres QR. Nie została dołączona.

## Droga do pełnego konta

W 0.4 plan A ma dodatkowe warianty: progresywny IMFByteStream dla faststart, pełny cache dla pozostałych źródeł, WIC dla zdjęć i publiczna alternatywa `/video/id` dla braku danych posta w `/photo/id`. HTTP 401/403, 429, rozpoznane żądanie dodatkowej weryfikacji i nieprawidłowe media zatrzymują operację wraz z próbami kolejnych adresów i odświeżeniem. Dla zwykłego błędu sieci lub niedostępnego zasobu istnieje ograniczona liczba opublikowanych kandydatów CDN i najwyżej jedno odświeżenie danych tego samego posta. Sam kod błędu nie dowodzi przyczyny ani wygaśnięcia podpisu. Własny QR i DPAPI tworzą drogę do sesji; jej pełne potwierdzenie wymaga użytkownika i poprawnej odpowiedzi serwera.

Pełna zgodność wymaga osobnego, zweryfikowanego modułu autoryzacji i trwałej sesji, kompletnego protokołu odczytu i mutacji, potwierdzenia odpowiedzi każdej akcji, paginacji, błędów i konfliktów oraz testów na świadomie zalogowanym koncie. Brak dostępu do sesji nie może być zastąpiony domyślnym sukcesem albo lokalną animacją polubienia.

Wspólny interfejs i renderer już nie zależą od dostępności przeglądarki. Kolejne adaptery mają zwracać dane do istniejących modeli Rust, zachowując ten wybór architektoniczny.
