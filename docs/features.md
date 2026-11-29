# Macierz funkcji 0.4

Implementacja i potwierdzone działanie na serwerze to osobne statusy. Brak danych, odmowa i potwierdzona pusta lista są rozróżniane. Niedokończona funkcja konta nie zmienia lokalnego licznika, udając sukces serwera.

Bieżące wyniki dotyczą kodu `475f3b1b3499cff4728b5c805ebd8fe3fbfbe42f` i [przebiegu 46223787006](https://github.com/barury11/RustTok/actions/runs/46223787006): 111 testów przenośnych, 182 testy Windows oraz trzy oddzielnie uruchomione próby Media Foundation. [Raport natywnych kontrolek](verification-0.4-native-controls.json) potwierdza wykonanie pełnego ekranu i rzeczywiste przełączenie jakości. Testy plików cache, kolejki i blokady zmiany źródła przeszły; całego kliknięcia akcji czyszczenia w menu nie przetestowano. Poprzedni [raport 1f8511c](verification-0.4.json) pozostaje zapisem historycznym.

| Funkcja | Implementacja | Granica i weryfikacja |
|---|---|---|
| Własny UI | Tak | Direct2D/DirectWrite, klawiatura, UIA; rzeczywiste okno w CI |
| Wideo lokalne i HTTPS | Tak | Media Foundation i kodeki Windows |
| Prędkość odtwarzania | Tak | 0,5× / 1× / 1,5× / 2×; bieżący Windows CI potwierdził rzeczywisty zegar przy 1,5× dla filmu i muzyki oraz przywrócenie 1× |
| Pełny ekran | Tak; wykonanie Windows potwierdzone | F11/Esc, zwykłe i zmaksymalizowane okno: sześć faz, 24 nowe klatki i postęp zegara przy liczbie ładowań 2 → 2. Przywrócono dokładny prostokąt [0,0,1024,728] na monitorze 1024×768, DPI 96. Przenoszenie między monitorami o różnym DPI pozostaje niezweryfikowane |
| Natywne Ustawienia | Tak; bez osobnego testu całej interakcji z menu | Przycisk i Ctrl+, otwierają menu jakości oraz czyszczenia cache; to lokalne ustawienia odtwarzacza. Próba jakości wywołała normalną obsługę wyboru, bez osobnego automatycznego kliknięcia popupu |
| Wybór jakości wideo | Tak; rzeczywiste przełączenie potwierdzone | Auto oraz opublikowane warianty H.264. Próba stałego posta 6718335390845095173 potwierdziła inną grupę źródeł tego samego posta, 576×1024 / 1 376 802 bit/s, przywrócenie pozycji, 16 nowych klatek i ładowania 1 → 2. Brak drugiego wariantu powoduje błąd tej bramki smoke; Auto nie oznacza adaptacyjnego bitrate |
| Czyszczenie nieużywanego cache | Tak; testy Windows zaliczone, całe menu E2E nieprzetestowane | Testy rzeczywistych plików, świeżej ochrony po Prepared, ACK, anulowania, timeoutu, blokady pliku i blokady zmiany źródła przeszły. Limit 4096 wpisów i wynik częściowy; aktywny plik oraz pliki progresywnego pobierania pozostają chronione. Biblioteka, historia, konto i oryginalne pliki są poza zakresem |
| Progresywne wideo | Tak | IMFByteStream, znana długość, MP4 faststart; osobny test klatki przed EOF |
| Pełne pobranie awaryjne | Tak | Inny kontener, nieznana długość lub pojedyncza odmowa Media Foundation |
| Karuzele zdjęć | Tak | imagePost, WIC, EXIF, Direct2D, nawigacja i licznik; WebP zależy od kodeka Windows |
| Muzyka karuzeli | Tak | Ograniczony transfer z kontrolą nagłówka binarnego, Media Foundation audio-only, pauza/seek/mute/volume. Publiczny test potwierdził jedno ładowanie i ciągłość zegara po zmianie zdjęcia; wyciszony test nie jest odsłuchem głośników |
| Publiczne Odkrywaj | Tak | Początkowe posty, brak potwierdzonego kursora dalszego feedu |
| Profil i posty | Tak | Częściowa lista embed; brak paginacji pełnego konta |
| Komentarze | Odczyt | Bieżący WinHTTP: dwie strony po 20 komentarzy, 18 nowych ID na drugiej stronie, zgodny post i kursor. Do 1000 komentarzy, 128 KiB tekstu i 2048 fragmentów z komunikatem o limicie |
| Odpowiedzi na komentarze | Odczyt i natywny panel wątku | Bieżący WinHTTP potwierdził dwie strony po 20 odpowiedzi, 20 nowych ID na drugiej stronie, kursory 0 → 20 → 40 i poprawny post oraz rodzica. UI ma testy stanów i tożsamości UIA; nie wykonano osobnego testu interakcji z całym panelem na żywym wątku |
| Opis i liczniki | Tak | Brak pola nie jest zastępowany zerem |
| Lokalne zapisane | Tak | Bez synchronizacji kolekcji TikTok |
| Historia oglądania | Tak | Maks. 1000 pozycji MRU, dopiero po rzeczywistej prezentacji; pozycja wideo i indeks zdjęcia. Windows potwierdził migrację i zapis DPAPI oraz ponowne otwarcie filmu, zakończony seek, nowe klatki i postęp zegara. Odtworzenie indeksu zdjęcia ma test granic, bez osobnego pełnego testu restartu karuzeli |
| Szukaj w bibliotece | Zaimplementowane | Autor/opis, maks. 256 znaków zapytania; osobny zakres lokalny, bez żądań usługi |
| Usuwanie z biblioteki | Zaimplementowane | Usuwa lokalny wpis i jego odwołania; oryginalny plik pozostaje. Pełna biblioteka nadal przyjmuje odświeżenie istniejących źródeł |
| Zapis zmian w tle | Zaimplementowany | Jedna aktywna i jedna najnowsza oczekująca migawka, atomowy zapis DPAPI, potwierdzenie końcowego zapisu przy wyjściu |
| Kopiowanie linku | Tak | Lokalna operacja |
| Pliki i playlisty | Tak | HTTPS i JSON projektu |
| Wyszukiwanie | Adapter i UI; wyniki niepotwierdzone | Bieżący WinHTTP: unavailable_or_unsupported_response po 101 ms; raport nie podaje kodu HTTP. Brak potwierdzonego wyniku wyszukiwania |
| Natywny QR | Przepływ zaimplementowany | Własne okno i encoder; inicjalizacja była obserwowana, ale cały login użytkownika nie został potwierdzony |
| Sesja konta | Cykl życia zaimplementowany | Jar, nonce, account/info, odnowienie, błędy i logout; schemat SDK wymaga zalogowanej odpowiedzi E2E |
| Zapamiętanie konta | Tak, opcjonalne | DPAPI użytkownika Windows, test round-trip; odtworzenie cookies nie oznacza zalogowania |
| Spersonalizowany FYP/Following | Nieukończone | Publiczne /foryou nie jest pełnym feedem konta |
| Like/follow/repost/collect | Nieukończone | Potrzebny zweryfikowany protokół autoryzowanych mutacji |
| Pisanie komentarzy/odpowiedzi | Nieukończone | Obecny transport jest tylko do odczytu |
| DM i powiadomienia | Nieukończone | Brak kompletnego potwierdzonego protokołu konta/IM |
| Upload/publikacja | Nieukończone | Oficjalna droga wymaga rejestracji aplikacji i zakresów; brak tych danych w projekcie |
| LIVE/interakcje LIVE | Nieukończone | Osobne media i komunikaty |
| Duet, Stitch, efekty, edycja | Nieukończone | Brak natywnego procesu tworzenia treści |

Historycznie kod `1f8511c` w [przebiegu 46215165343](https://github.com/barury11/RustTok/actions/runs/46215165343) otrzymał przy wyszukiwaniu HTTP 403 / access_denied. Oddzielna wcześniejsza pojedyncza próba general/full innym transportem zwróciła HTTP 200 z pustym ciałem. Są to wcześniejsze obserwacje, nie kod HTTP bieżącej próby; żadna nie potwierdziła wyników.

## Plan pozostałych funkcji i warunki zaliczenia

**Pełny klient wszystkich funkcji TikToka nie jest jeszcze ukończony.** Poniżej jest plan dalszej implementacji i walidacji. Publiczne wyszukiwanie, dalszy feed, pełny profil i LIVE pozostają nieukończonymi integracjami; nie ma dowodu, że każda z nich wymaga zalogowania. Odczyt dwóch stron odpowiedzi ma już potwierdzenie serwera, a pełna interakcja z natywnym panelem nadal wymaga osobnej próby. Bieżące wyniki są związane z kodem `475f3b1b` i [przebiegiem 46223787006](https://github.com/barury11/RustTok/actions/runs/46223787006). Pełny ekran i przełączenie opublikowanej jakości mają już dowód rzeczywistego odtwarzania; pozostałe granice tych kontrolek opisano poniżej.

| Następny zakres | Co trzeba zaimplementować lub dokończyć | Warunek potwierdzenia |
|---|---|---|
| Pełny ekran na różnych monitorach | Uzupełnić zaliczoną próbę jednego monitora o fizyczne przejścia między monitorami i zmianę DPI | Poprawna geometria, skala i powrót do okna przy zachowanym odtwarzaniu; bieżące sześć faz przy DPI 96 nie dowodzi takiego przejścia |
| Interakcja z menu jakości | Uzupełnić zaliczone przełączenie normalną obsługą wyboru o osobną próbę otwarcia popupu i wskazania pozycji | Wybór rzeczywistego wariantu klawiaturą lub wskaźnikiem, właściwa etykieta i zachowany stan; obecny smoke dowodzi przełączenia źródła, pozycji i klatek, lecz nie całej interakcji z popupem |
| Interakcja z czyszczeniem cache | Uzupełnić zaliczone testy systemu plików, kolejki i blokady źródła o akcję Ustawienia w działającym UI | Kliknięcie, świeża ochrona źródła, blokada zmiany materiału, anulowanie i końcowy komunikat. Testy backendu nie zastępują całego przepływu menu |
| Publiczne wyszukiwanie | Ustalić przyjmowany schemat zwykłego żądania; osobno parsować obsługiwane rodzaje wyników i pokazać je we własnym UI | Rzeczywista niepusta odpowiedź powiązana z zapytaniem, wybór wyniku i otwarcie właściwego posta/profilu; puste ciało HTTP 200 nadal jest brakiem obsługi |
| Dalszy publiczny feed i pełny profil | Ustalić kursor lub rzeczywisty mechanizm kolejnej porcji; dodać pobieranie, deduplikację i anulowanie starego widoku | Dwie rzeczywiste porcje z nowymi ID i zgodnym źródłem; ponowne pokazanie tych samych początkowych postów nie zalicza paginacji |
| Interakcja z wątkiem odpowiedzi | Odczyt endpointu i dalszej strony już potwierdzony; wykonać dodatkową próbę otwarcia, stronicowania i powrotu we własnym panelu | Rzeczywiste kliknięcie właściwego rodzica, zgodne odpowiedzi, brak mieszania wątków i zachowany scroll po powrocie. Test serwera i testy stanów nie zastępują całego przepływu UI |
| Publiczny LIVE | Ustalić schemat publicznego pokoju, format mediów i komunikatów; dodać zgodny natywny odtwarzacz i widok stanu transmisji | Rzeczywiste dane aktywnego pokoju, klatki lub zegar audio i aktualizacja UI; osobne sprawdzenie zakończenia transmisji i kontrolowanego ponownego połączenia. Czat/interakcje wymagają oddzielnego potwierdzenia protokołu |
| QR i trwała własna sesja | Dokończyć weryfikację już zaimplementowanego przepływu na koncie dobrowolnie zalogowanym w RustTok; ewentualne poprawki oprzeć na rzeczywistej odpowiedzi | Użytkownik skanuje i potwierdza QR; zgodny nonce, poprawne account/info, ponowne otwarcie, odnowienie, odmowa i wylogowanie. Sam token lub odtworzony DPAPI nie zalicza loginu |
| Prywatne odczyty konta | Własna potwierdzona sesja oraz schemat dla spersonalizowanego FYP, Following/Friends, list konta, polubionych i kolekcji; osobne natywne widoki | Odpowiedzi właściwego konta, prawdziwa paginacja i zgodność widocznych elementów; jawna obsługa utraty sesji. Lokalne zakładki pozostają odrębną funkcją |
| Reakcje, follow i treści użytkownika | Zweryfikowane mutacje like/unlike, follow/unfollow, collect, repost oraz komentarzy/odpowiedzi; stany oczekiwania i błędu w UI | Własna sesja, określony cel i treść testu; potwierdzenie serwera oraz odczyt rezultatu. Błąd sieci nie może powodować ślepego powtórzenia wysyłki ani lokalnego udawania sukcesu |
| DM i powiadomienia | Zweryfikować schemat historii, zdarzeń, nowych pozycji i stanów odczytania; dodać natywne listy i rozmowy | Rzeczywiste dane własnego konta, prawidłowa kolejność i deduplikacja po ponownym połączeniu. Wysłanie wiadomości wymaga określonego odbiorcy i treści oraz potwierdzenia serwera |
| Ustawienia konta, prywatność i zgłoszenia | Każdą obsługiwaną operację powiązać z potwierdzonym schematem konta i odpowiedzią; oddzielić ją od lokalnych preferencji odtwarzacza | Odczyt aktualnej wartości i potwierdzony wynik zamierzonej zmiany; brak automatycznych zmian konta podczas testu samego UI |
| Upload i publikacja oficjalną drogą | Zarejestrować aplikację, uzyskać wymagany dostęp i zakresy, skonfigurować OAuth; dodać wybór pliku, postęp, anulowanie i sprawdzanie statusu | Własna autoryzacja i wybrany materiał; udokumentowany wynik uploadu oraz końcowy status publikacji. Sam wysłany plik nie potwierdza opublikowanego posta; chronione klucze nie trafiają do EXE |
| Edycja i pozostałe funkcje lokalne | Rozwijać lokalną edycję/eksport; Duet/Stitch i efekty serwisu traktować jako dodatkowe integracje. Historia, lokalny filtr, zapis w tle i nowy wybór jakości mają osobne implementacje i bramki powyżej | Testy na lokalnych materiałach i rzeczywiste odtwarzanie/eksport; funkcje serwisu osobno wymagają dostępnego protokołu, materiału i potwierdzonej publikacji |

Każdy adapter powinien najpierw mieć potwierdzony schemat odpowiedzi, potem typowany parser i obsługę błędów, a następnie natywny UI oraz test całego przepływu. Próbki testowe muszą być opisane jako obserwowane albo syntetyczne i pozbawione sekretów. Test kompilacji lub parsera nie zastępuje rzeczywistego wyniku usługi.

Odmowa logowania, limit prób lub żądanie dodatkowej weryfikacji zatrzymują dany przepływ. Brak dostępu nie jest zastępowany WebView, cudzym proxy ani domyślnym sukcesem. [Opis integracji](integration.md) dokumentuje obecne źródła protokołu i granice dostępu, a [raport weryfikacji](validation.md) wiąże zaliczone obserwacje z konkretnym kodem i przebiegiem CI. Oficjalne API jest odrębnym scenariuszem dla funkcji dostępnych zarejestrowanej aplikacji; nie dostarcza automatycznie całego klienta konsumenckiego.
