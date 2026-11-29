# Publiczny protokół i granice integracji

Bieżące obserwacje są związane z kodem `186859b3a0708677c2d7a07c0f2dbb046cdbf86a`, [przebiegiem 46254981151](https://github.com/barury11/RustTok/actions/runs/46254981151) i [raportem weryfikacji](verification-0.4-native-captions.json). Wcześniejsze próby oznaczono osobno. Dostępność publicznego odczytu, wykonanie interakcji we własnym UI i funkcje zalogowanego konta mają oddzielne granice potwierdzenia.

## Rzeczywisty transport

Wersja 0.4 używa WinHTTP z User-Agent `RustTok/0.4 (Windows native client)`. Dwa workery posiadają własne uchwyty HTTP i współdzielą ograniczony `CookieSession`; worker konta otrzymuje tę samą sesję. Automatyczne cookies WinHTTP są wyłączone. RustTok dobiera cookies według RFC6265 przez `cookie_store`, z dodatkową listą domen serwisu i limitami. Każdy Set-Cookie jest związany z generacją sesji: logout unieważnia starsze odpowiedzi.

Kontekst jest aktywny dla zweryfikowanej strony TikToka lub rozpoznanego CDN z poprawnym Referer TikToka. Dowolny inny URL HTTPS i oficjalny POST z Bearer tokenem pozostają bez cookies i bez TikTok Referer. Każdy redirect jest ponownie walidowany. Po opuszczeniu dozwolonego kontekstu nie można go odzyskać późniejszym redirectem w tym żądaniu. TLS jest weryfikowany przez system.

Próba porównawcza publicznego filmu wykazała: cookies + Referer dawały MP4; bez cookies albo bez Referer CDN zwracał 403. Własny kontekst sesji był brakującym elementem poprzedniego klienta. Ten wynik nie oznacza, że każdy film lub każde konto będzie dostępne.

Dokumentacja Microsoft: [Cookie handling in WinHTTP](https://learn.microsoft.com/en-us/windows/win32/winhttp/cookie-handling-in-winhttp).

## Źródła danych

| Operacja | Źródło | Oczekiwana struktura |
|---|---|---|
| Odkrywaj | `GET /foryou` | `__UNIVERSAL_DATA_FOR_REHYDRATION__.__DEFAULT_SCOPE__["webapp.foryou.video"].itemList` |
| Pojedynczy film | Publiczny permalink lub krótki link TikToka | `webapp.video-detail.itemInfo.itemStruct`; obsługiwany również starszy SIGI_STATE |
| Post zdjęciowy | Publiczny `/photo/id`, ewentualnie `/video/id` tego samego posta | `itemStruct.imagePost.images`, tytuł, adresy obrazów i metadane muzyki |
| Profil | `GET /embed/@handle` | `__FRONTITY_CONNECT_STATE__.source.data[route].userInfo/videoList` |
| Komentarze | `GET /api/comment/list/` z ID filmu i kursorem | `status_code`, `comments`, `cursor`, `has_more` |
| Odpowiedzi na komentarze | Osadzone `reply_comment`; adapter `GET /api/comment/list/reply/` | `item_id` oznacza post, `comment_id` komentarz główny; odpowiedzi zawierają `aweme_id`, `reply_id`, opcjonalnie `reply_to_reply_id` |
| Wyszukiwanie | `GET /api/search/item/full/` | Typowana lista wyników tylko wtedy, gdy serwer faktycznie ją zwróci |
| Opublikowane napisy | Descriptory dołączone do danych tego samego filmu; bez nowego endpointu | `video.subtitleInfos[]` albo `video.cla_info.caption_infos[]`; wyłącznie `Format=webvtt` lub `srt`. Bieżący probe potwierdził 1 ścieżkę WebVTT `eng-US`, 691 bajtów i 12 fragmentów; bez testu publicznej nakładki |

JSON jest danymi. Aplikacja nigdy nie wykonuje zawartych w stronach skryptów i nigdy nie tworzy kontrolki przeglądarki. Parser dopasowuje żądany film/profil do odpowiedzi, ogranicza rozmiary, rozróżnia brak danych od pustej listy i wymaga prawidłowego statusu usługi.

W profilu wpis bez opublikowanego strumienia jest jawnie pomijany; nie powoduje udawanego odtwarzania. Brak licznika daje `None`, a nie zero. Statystyki są tylko odczytem publicznej odpowiedzi — klient nie generuje własnych polubień ani liczników wyświetleń.

Osadzoną odpowiedź `reply_comment` zaobserwowano w zachowanej rzeczywistej odpowiedzi `comment/list`; fixture sprawdza powiązanie posta, komentarza głównego i odpowiedzi. Adapter osobnej listy rozpoczyna od `cursor=0`, sprawdza tożsamości oraz przyjmuje wyłącznie kursor i `has_more`/`hasMore` zwrócone przez serwer. Historycznie w [przebiegu 46215165343](https://github.com/barury11/RustTok/actions/runs/46215165343), dla źródła `1f8511c2aae9397e1c52d815f2e0caaf76d2f731`, natywny odczyt listy odpowiedzi zwrócił dwie strony po 20 odpowiedzi, wszystkie 20 ID drugiej strony były nowe, a kursor przeszedł `0 → 20 → 40`. Tamten [raport](verification-0.4.json) sprawdzał powiązanie z postem i rodzicem, lecz nie obejmował interakcji z panelem: `native_reply_panel_live_interaction_verified=false` pozostaje prawidłowym opisem tamtej próby.

Bieżący przebieg ma także oddzielny [test panelu przez UIA](../scripts/thread-smoke.ps1). Na poście `6718335390845095173` otworzył rzeczywisty komentarz `6718335906996502534`, pobrał 20 odpowiedzi, wywołał dalszą stronę i otrzymał 40 odpowiedzi łącznie, z 20 nowymi ID i kursorem `20 → 40`. Powrót odtworzył ten sam widoczny tekst komentarzy i offset 3. Zewnętrzne akcje oraz dane aplikacji potwierdziły tożsamość posta, rodzica, odpowiedzi i kursora; film zachował jedno ładowanie źródła. Osobny probe WinHTTP potwierdził również dwie strony komentarzy głównych i odpowiedzi, w obu przypadkach po 20 rekordów i 20 nowych ID na drugiej stronie. To odczyt, bez pisania komentarzy lub odpowiedzi w imieniu użytkownika. Licznik `reply_comment_total` może być opóźniony względem osadzonego podglądu: klient zachowuje wartość serwera i poprawne odpowiedzi, nie wylicza z częściowej listy nowego totalu.

### Obserwacja paginacji profilu

2026-11-29 wykonano jedną niezalogowaną próbę `GET /api/post/item_list/` dla `@scout2015`, z rzeczywistym `secUid` odczytanym z wcześniej zachowanego JSON tego autora, `aid=1988`, `count=20` i `cursor=0`. Zwykłe żądanie HTTPS z User-Agent `RustTok/0.4 (Windows native client)` i odnośnikiem do profilu w Referer zwróciło HTTP 200, `Content-Type: application/json` oraz **0 bajtów treści**. Był to lokalny odczyt badawczy przez Python `urllib`, nie test natywnego transportu WinHTTP.

Po pustej odpowiedzi nie wykonano ponowienia, przekierowania ani próby innym transportem. Serwer wystawił własne cookie `msToken`; jego wartości nie zapisano ani nie użyto do kolejnego żądania. Nie generowano podpisów, fingerprintów ani identyfikatorów urządzenia. Nie uzyskano listy postów ani następnego kursora, więc pełna paginacja pozostaje niepotwierdzona. Ta pojedyncza obserwacja nie dowodzi, że każdy publiczny profil wymaga zalogowania; działający podgląd embed nadal udostępnia tylko swoją ograniczoną listę.

### Obserwacje publicznego wyszukiwania

Zachowany publiczny kod TikToka wymienia osobno `search/item/full` i `search/general/full`. [Implementacja OpenCLI](https://github.com/jackwener/OpenCLI/blob/main/clis/tiktok/search.js) potwierdza kształt pierwszego żądania `general/full` z `keyword`, `offset`, `count` i `aid` oraz odczyt `data[]` przez `type=1` i `item`. Jest to podstawa rozróżnienia schematów, a nie potwierdzenie dostępności tej trasy w natywnym kliencie.

Zachowane próby dotyczą dwóch różnych endpointów i transportów:

| Próba | Transport i kontekst | Rzeczywisty wynik |
|---|---|---|
| Bieżący adapter `/api/search/item/full/`, przebieg `46254981151`, źródło `186859b3a0708677c2d7a07c0f2dbb046cdbf86a` | Windows, WinHTTP, własna sesja gościa | HTTP **403**, `access_denied`, 98 ms; `parsed=false`, `passed=false` w [bieżącym raporcie](verification-0.4-native-captions.json) |
| Historyczny adapter `/api/search/item/full/`, przebieg `46223787006`, źródło `475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f` | Windows, WinHTTP, własna sesja gościa | `unavailable_or_unsupported_response`, 101 ms; bez kodu HTTP w [raporcie](verification-0.4-native-controls.json), wyniki niepotwierdzone |
| Historyczny adapter `/api/search/item/full/`, przebieg `46215165343`, źródło `1f8511c2aae9397e1c52d815f2e0caaf76d2f731` | Windows, WinHTTP, własna sesja gościa | HTTP **403**, `access_denied`, 178 ms; `parsed=false`, `passed=false` w [native-provider](verification-0.4.json) |
| Osobne `/api/search/general/full/`, 2026-11-29 o 02:23:13 UTC | Jeden Python `urllib` GET przez HTTPS, bez cookies; **nie WinHTTP** | HTTP **200**, `application/json`, **0 bajtów body**, 6658,61 ms; [zredagowany raport](probes/search-general-2026-11-29.json) |

Osobna próba `general/full` użyła `aid=1988`, `keyword=rust`, `offset=0`, `count=20`, User-Agent `RustTok/0.4 (Windows native client)` i zwykłego Referer `/search?q=rust`. Obowiązywał limit 8 MiB oraz 30 sekund. Wysłano dokładnie jedno żądanie, bez przekierowań, ponowień, podpisów, `msToken`, fingerprintów i identyfikatorów urządzenia. Nie użyto konta, przeglądarki ani innego wariantu po wyniku. Raport zawiera wyłącznie metadane; surowej odpowiedzi nie zachowano.

**Puste body HTTP 200 nie jest poprawną pustą listą wyników.** `json_parsed=false` i `data_length=null` oznaczają brak struktury do odczytania; licznik rozpoznanych rekordów równy zero w raporcie nie opisuje liczby wyników TikToka. Tak samo `challenge_detected=false` przy pustym body nie rozstrzyga przyczyny odpowiedzi. Żadna z tych prób nie dowodzi wymagania logowania. Publiczne wyszukiwanie pozostaje niepotwierdzone, a zakończenie pozostałych testów CI sukcesem nie zmienia `passed=false` tej funkcji. Próby badawczej `general/full` nie ponawiano ani nie rozszerzano o kolejne warianty.

## Opublikowane napisy VTT/SRT

**Bieżący Windows CI potwierdził oba lokalne formaty oraz oddzielny publiczny odczyt jednej ścieżki.** [Raport](verification-0.4-native-captions.json) rozdziela te obserwacje: lokalne CLI + C i UIA nie dowodzą wyboru ścieżki w submenu Napisy, a publiczny probe nie dowodzi jej wyświetlenia na filmie. Wcześniejsze raporty `1f8511c` i `475f3b1b` nie zawierały prób napisów. [Parser descriptorów](../src/tiktok/captions.rs) korzysta z dwóch schematów odczytywanych przez `_get_subtitles` w [pierwotnej implementacji extractora yt-dlp](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/tiktok.py):

| Miejsce w danych posta | URL | Język | Format przyjmowany przez RustTok |
|---|---|---|---|
| `video.subtitleInfos[]` | `Url` | `LanguageCodeName` | `Format`: `webvtt` albo `srt` |
| `video.cla_info.caption_infos[]` | `url` | `lang` | `Format`: `webvtt` albo `srt` |

Jest to źródło kształtu danych, nie dowód, że dowolny post udostępnia dziś te pola. Zagnieżdżona struktura `cla_info` nie uruchamia innego endpointu feedu; parser czyta ją tylko wtedy, gdy już występuje w otrzymanym poście. `creator_caption` oraz osobne napisy w formacie JSON nie są konwertowane ani przedstawiane jako VTT/SRT. Brak obsługiwanych descriptorów nie dowodzi, że film nie ma żadnego rodzaju napisów w oficjalnej aplikacji.

Parser wiąże descriptor z identyfikatorem posta i zachowuje najwyżej 32 różne ścieżki. Język jest ograniczony do 64 bajtów i znaków identyfikatora; brak języka daje `und`. Nieprawidłowe opcjonalne wpisy są pomijane bez uszkadzania odtwarzania filmu. URL zachowuje dokładną opublikowaną postać; klient nie odtwarza ani nie zmienia podpisanych parametrów. `CaptionTrack` redaguje URL w reprezentacji diagnostycznej.

Pobranie następuje dopiero po wyborze w **Ustawienia → Napisy** albo jawnym użyciu **C**. [Worker napisów](../src/platform/worker_captions.rs) ponownie wymaga zgodności `track.post_id == video.id`, ID w oryginalnym permalinku i dokładnej obecności wybranej ścieżki w aktualnie przekazanych metadanych tego filmu. `RequestPolicy::TikTokCaptionCdn` dopuszcza HTTPS na porcie 443 i istniejącą listę domen mediów TikToka. Waliduje każdy redirect przed połączeniem. Referer wskazuje sprawdzony post; cookies pochodzą wyłącznie z własnego `CookieSession` i są dobierane dla docelowej domeny. Nie ma przeglądarki, uruchamiania JavaScriptu, obcego proxy ani importu sesji.

Odpowiedź po dekompresji ma limit 512 KiB. Wczytanie jednej wybranej ścieżki obejmuje jedno logiczne żądanie z dozwolonymi przekierowaniami; nie ma automatycznego odświeżenia metadanych ani próby innego descriptoru po błędzie. HTTP 401/403, HTTP 429, rozpoznane żądanie weryfikacji, anulowanie, błędny format i przekroczenie limitu kończą tę operację. Błąd napisów nie zastępuje źródła filmu ani nie przerywa go w celu szukania innego transportu.

Osobny najnowszy slot napisów działa w istniejącym workerze sterującym. Napisy nie dodają wątku ani procesu; wykorzystują jeden z dwóch dotychczasowych workerów obsługi mediów. Mają osobne anulowanie względem zadań importu/komentarzy oraz transferu filmu. Wynik jest przyjmowany wyłącznie dla aktualnego stabilnego klucza materiału i identyfikatora oczekującego żądania. Zmiana posta, wyłączenie napisów, reset odtwarzania lub zmiana sesji konta unieważniają oczekujące wczytanie. Załadowana oś czasu może pozostać w pamięci przy zmianie jakości tego samego posta; nie jest zapisywana w sesji DPAPI ani cache mediów.

Gdy w metadanych brak obsługiwanej ścieżki, użytkownik może jawnie wybrać lokalny `.vtt`/`.srt` w UTF-8. Program nie szuka plików obok filmu ani po dysku. Lokalny odczyt przez `File::take` ma ten sam limit 512 KiB i wykrywa również wzrost pliku po odczytaniu jego rozmiaru. Jest wykonywany poza UI i nie uruchamia HTTP. [Parser i synchronizacja](media.md#native-timed-captions) obsługują tekst oraz czasy; RustTok nie generuje transkrypcji ASR ani tłumaczenia.

### Oddzielne bramki potwierdzenia

[Lokalny test Windows](../scripts/caption-smoke.ps1) zaliczył dwa jawnie [syntetyczne fixture](../tests/fixtures/captions/README.md), wybrane przez `--captions`. Przez UIA i rzeczywisty skrót C sprawdził pauzę, nakładające się fragmenty, lukę, seek wstecz, off/on i wznowienie. Każdy format zachował jedno źródło oraz postęp zegara o 1,0599983 s; VTT dał 32 nowe klatki, SRT 31. Nie wykonuje żądania TikToka i nie potwierdza publicznej dostępności napisów. Nie sprawdza także interakcji z submenu Napisy ani dialogiem pliku.

[`caption_probe`](../examples/caption_probe.rs) jest odrębną opcjonalną obserwacją posta `7047596209028074758`, wskazanego w źródłowym extractorze yt-dlp. Jedna świeża sesja WinHTTP pobiera stronę i, wyłącznie po poprawnym rozpoznaniu tego posta, najwyżej jedną opublikowaną ścieżkę. Bieżąca próba zaliczyła rzeczywiste 691 bajtów WebVTT `eng-US`, 12 fragmentów i czas końca ostatniego fragmentu 21,309 s. Nie ma alternatywnego pobrania strony, retry ani przechodzenia na inny track. Raport `native-captions-provider.json` zawiera ID, liczby, format/język i czasy, bez URL-i, cookies oraz tekstu napisów; typ błędu pochodzi z `ImportError`, nie z odgadywania kodu HTTP z komunikatu. Puste body, brak obsługi i odmowa są rozróżniane. `passed=true` wymaga rzeczywistej niepustej osi czasu; poprawnie zapisane `passed=false` nadal może zakończyć opcjonalny proces kodem 0. **Potwierdzono transport i parser tej jednej ścieżki; wybór w menu i publiczna nakładka E2E nie były zakresem tego probe.**

## Strumienie

Źródła pochodzą z `bitrateInfo.PlayAddr.UrlList`, wariantów `playAddr` i opublikowanego `downloadAddr`. Klient preferuje zgodne H.264, zachowuje podpisany URL bez zmian i ogranicza liczbę prób. Dozwolone są wyłącznie rozpoznane domeny mediów TikToka. Nie buduje adresów proxy, nie korzysta z downloadera zewnętrznej firmy i nie przepisuje podpisów serwera.

Zgodny MP4 z początkowym `moov` i znaną długością jest udostępniany Media Foundation przez własny `IMFByteStream` podczas transferu. Pozostałe źródła korzystają z pełnego pobrania do cache. Seek do niepobranego fragmentu czeka na pobranie prefiksu; nie jest to HTTP Range. Odzyskiwalny błąd źródła ze świeżej pamięci może uruchomić jedno odświeżenie danych posta; zakładka zachowuje stabilny klucz. HTTP 401/403, rozpoznane żądanie weryfikacji, typowany błąd `UnexpectedMedia`, anulowanie i HTTP 429 kończą daną operację bez kolejnego wariantu ani odświeżenia. Sam HTTP 403 nie jest diagnozą wygaśnięcia adresu ani globalną blokadą aplikacji. HTTP 429 zachowuje Retry-After.

Alternatywne `/video/id` jest dopuszczone po HTTP 200 z `/photo/id` tylko wtedy, gdy parser rozpozna zwykły szkielet strony z poprawnym universal JSON, bez danych żądanego posta i bez użytecznego starszego rekordu (`MissingPostData`). Samo puste body HTTP 200, uszkodzony JSON, odmowa lub żądanie weryfikacji nie spełniają tego warunku. To zaobserwowana alternatywa danych tego samego posta; po 401, 403, 429 lub błędzie transportu taki fallback nie jest wykonywany. URL-e zdjęć pozostają niezmienione. WIC dekoduje poza UI, a Direct2D otrzymuje ograniczoną bitmapę.

Opublikowany `music.playUrl` jest pobierany przez WinHTTP do wspólnego cache z limitem 16 MiB. Transport wymaga HTTPS, rozpoznanej domeny mediów i poprawnego odnośnika do posta. Typy audio, binarne, `application/mp4`, `video/mp4` oraz brak nagłówka Content-Type przechodzą do kontroli kontenera tej samej odpowiedzi. Guard buforuje najwyżej 64 bajty, rozpoznaje MPEG/ID3, ADTS, WAVE lub ISO-BMFF i sprawdza minimalny rozmiar zadeklarowanego początku pliku; HTML i JSON są odrzucane. Sam nagłówek kontenera nie potwierdza ścieżek audio: Media Foundation otrzymuje kompletny lokalny plik i przed odtwarzaniem musi zgłosić `HasAudio && !HasVideo`. Zmiana slajdu nie zmienia generacji audio; wybór innego posta i wylogowanie anulują tę pracę.

## Oficjalne API i konto

Istniejący moduł `tiktok::display_api` obsługuje ograniczone metadane oficjalnego API. Nie jest tokenem do pełnego konsumenckiego klienta.

- [Display API](https://developers.tiktok.com/docs/en/display-api-overview) opisuje profile i metadane filmów.
- [Login Kit QR](https://developers.tiktok.com/docs/en/login-kit-qr-code-authorization) wymaga własnej zarejestrowanej aplikacji i odpowiednich zakresów. Autoryzacja OAuth nie staje się automatycznie sesją wszystkich prywatnych endpointów TikToka.

W 0.4 jest implementacja natywnego cyklu autoryzacji. Nie ma potwierdzonej sesji użytkownika ani kompletnego protokołu mutacji. Klient nie importuje cookies przeglądarki ani nie zapisuje haseł. W testach nie wykonywano wiadomości, komentarzy i publikacji w imieniu użytkownika.

## Natywny QR — implementacja i granica weryfikacji

Aktualny publiczny kod login SDK ujawnił prawidłowe `/passport/web/get_qrcode/` i `/passport/web/check_qrconnect/`; starsza ścieżka `/passport/web/qr/get_code/` z badanej biblioteki była błędna. W zwykłej świeżej sesji HTTPS udało się uzyskać niepusty token, adres skanowania `qrcode_index_url` i pole `qrcode`. Nie potwierdzono formatu tego ostatniego pola ani nie skanowano kodu. Natywny klient generuje własną macierz QR z adresu skanowania związanego z nonce; nie polega na niezbadanym payloadzie obrazu.

Odczyt stanu na oficjalnym hoście wskazanym w konfiguracji serwisu zwrócił `error_code=7`, „Maximum number of attempts reached. Try again later.” Dalsze próby przerwano. Nie jest to potwierdzona CAPTCHA ani dowód zalogowania. Tokeny i obrazy QR z prób nie są zapisywane w repozytorium.

Nowy moduł czyta publiczną konfigurację hostów i własny identyfikator gościa z inert JSON. Sekret Windows CSPRNG jest związany z konkretnym QR; potwierdzenie musi zwrócić ten sam sekret. Następnie kontrolowane `auth_broadcast` i `account/info` weryfikują sesję. Nieznany stan, niedopasowany sekret, obcy redirect lub brak tożsamości kończy się błędem. Schemat potwierdzenia rozpoznano w SDK; wymaga sprawdzenia na prawdziwym zalogowanym koncie.

Polling ma minimalny interwał, wygaśnięcie i ograniczony backoff awarii transportu. Odmowy i limity zatrzymują proces; nie powodują rotacji regionów. Retry-After obsługuje sekundy i datę HTTP. QR jest rysowany natywnie przez GDI; nie zapisuje się zakodowanych danych.

Zapamiętanie sesji jest opt-in, w osobnym `account.dpapi`, po potwierdzeniu konta. Błąd DPAPI jest widoczny i nie udaje zapamiętanej sesji. Logout usuwa cookies i plik nawet bez zdalnego potwierdzenia. Generacja sesji oraz blokada zapisu chronią przed odtworzeniem sesji przez spóźniony worker. Sam moduł autoryzacji nie implikuje obsługi pełnego feedu, DM ani publikacji.
