# Publiczny protokół i granice integracji

## Rzeczywisty transport

Wersja 0.3 używa WinHTTP z User-Agent `RustTok/0.3 (Windows native client)`. Worker posiada jeden HttpClient przez czas działania procesu. Normalna obsługa cookies WinHTTP zachowuje wyłącznie sesję wydaną tej instancji klienta.

Kontekst jest aktywny dla zweryfikowanej strony TikToka lub rozpoznanego CDN z poprawnym Referer TikToka. Dowolny inny URL HTTPS i oficjalny POST z Bearer tokenem pozostają bez cookies i bez TikTok Referer. Każdy redirect jest ponownie walidowany. Po opuszczeniu dozwolonego kontekstu nie można go odzyskać późniejszym redirectem w tym żądaniu. TLS jest weryfikowany przez system.

Próba porównawcza publicznego filmu wykazała: cookies + Referer dawały MP4; bez cookies albo bez Referer CDN zwracał 403. Własny kontekst sesji był brakującym elementem poprzedniego klienta. Ten wynik nie oznacza, że każdy film lub każde konto będzie dostępne.

Dokumentacja Microsoft: [Cookie handling in WinHTTP](https://learn.microsoft.com/en-us/windows/win32/winhttp/cookie-handling-in-winhttp).

## Źródła danych

| Operacja | Źródło | Oczekiwana struktura |
|---|---|---|
| Odkrywaj | `GET /foryou` | `__UNIVERSAL_DATA_FOR_REHYDRATION__.__DEFAULT_SCOPE__["webapp.foryou.video"].itemList` |
| Pojedynczy film | Publiczny permalink lub krótki link TikToka | `webapp.video-detail.itemInfo.itemStruct`; obsługiwany również starszy SIGI_STATE |
| Profil | `GET /embed/@handle` | `__FRONTITY_CONNECT_STATE__.source.data[route].userInfo/videoList` |
| Komentarze | `GET /api/comment/list/` z ID filmu i kursorem | `status_code`, `comments`, `cursor`, `has_more` |
| Wyszukiwanie | `GET /api/search/item/full/` | Typowana lista wyników tylko wtedy, gdy serwer faktycznie ją zwróci |

JSON jest danymi. Aplikacja nigdy nie wykonuje zawartych w stronach skryptów i nigdy nie tworzy kontrolki przeglądarki. Parser dopasowuje żądany film/profil do odpowiedzi, ogranicza rozmiary, rozróżnia brak danych od pustej listy i wymaga prawidłowego statusu usługi.

W profilu wpis bez opublikowanego strumienia jest jawnie pomijany; nie powoduje udawanego odtwarzania. Brak licznika daje `None`, a nie zero. Statystyki są tylko odczytem publicznej odpowiedzi — klient nie generuje własnych polubień ani liczników wyświetleń.

## Strumienie

Źródła pochodzą z `bitrateInfo.PlayAddr.UrlList`, wariantów `playAddr` i opublikowanego `downloadAddr`. Klient preferuje zgodne H.264, zachowuje podpisany URL bez zmian i ogranicza liczbę prób. Dozwolone są wyłącznie rozpoznane domeny mediów TikToka. Nie buduje adresów proxy, nie korzysta z downloadera zewnętrznej firmy i nie przepisuje podpisów serwera.

Wybrany skompresowany film jest zapisywany transakcyjnie do ograniczonego cache, następnie otwierany przez Media Foundation jako lokalny plik. Ten etap zapewnia ten sam kontekst HTTP przy pobraniu metadanych i mediów. Wygasłe źródła są odświeżane z oryginalnej strony; zakładka zachowuje swój stabilny klucz.

## Oficjalne API i konto

Istniejący moduł `tiktok::display_api` obsługuje ograniczone metadane oficjalnego API. Nie jest tokenem do pełnego konsumenckiego klienta.

- [Display API](https://developers.tiktok.com/docs/en/display-api-overview) opisuje profile i metadane filmów.
- [Login Kit QR](https://developers.tiktok.com/docs/en/login-kit-qr-code-authorization) wymaga własnej zarejestrowanej aplikacji i odpowiednich zakresów. Autoryzacja OAuth nie staje się automatycznie sesją wszystkich prywatnych endpointów TikToka.

W 0.3 nie ma modułu autoryzowanego konta ani mutacji. Nie są pobierane cookies z profilu przeglądarki, zapisywane hasła ani wykonywane wiadomości, komentarze lub publikacje w imieniu użytkownika. Udokumentowane błędy HTTP, rate limit i niedostępność pozostają widoczne.

## Badanie natywnego QR — jeszcze nie funkcja produktu

Aktualny publiczny kod login SDK ujawnił prawidłowe `/passport/web/get_qrcode/` i `/passport/web/check_qrconnect/`; starsza ścieżka `/passport/web/qr/get_code/` z badanej biblioteki była błędna. W zwykłej świeżej sesji HTTPS udało się uzyskać niepusty token, URL i obraz QR. Nie skanowano ani nie potwierdzano logowania.

Odczyt stanu na oficjalnym hoście wskazanym w konfiguracji serwisu zwrócił `error_code=7`, „Maximum number of attempts reached. Try again later.” Dalsze próby przerwano. Nie jest to potwierdzona CAPTCHA ani dowód zalogowania. Prawdziwy moduł logowania musi obsłużyć ten limit, czas wygaśnięcia, poprawny kontekst sesji i potwierdzenie użytkownika; sam obraz QR nie spełnia tej bramki. Tokeny i obrazy QR z prób nie są zapisywane w repozytorium.
