# Macierz funkcji 0.4

Implementacja i potwierdzone działanie na serwerze to osobne statusy. Brak danych, odmowa i potwierdzona pusta lista są rozróżniane. Niedokończona funkcja konta nie zmienia lokalnego licznika, udając sukces serwera.

| Funkcja | Implementacja | Granica i weryfikacja |
|---|---|---|
| Własny UI | Tak | Direct2D/DirectWrite, klawiatura, UIA; rzeczywiste okno w CI |
| Wideo lokalne i HTTPS | Tak | Media Foundation i kodeki Windows |
| Progresywne wideo | Tak | IMFByteStream, znana długość, MP4 faststart; osobny test klatki przed EOF |
| Pełne pobranie awaryjne | Tak | Inny kontener, nieznana długość lub pojedyncza odmowa Media Foundation |
| Karuzele zdjęć | Tak | imagePost, WIC, EXIF, Direct2D, nawigacja i licznik; WebP zależy od kodeka Windows |
| Muzyka karuzeli | Tak | Własny bounded download, Media Foundation audio-only, pauza/seek/mute/volume; zmiana zdjęcia zachowuje źródło. Test zegara nie jest odsłuchem głośników |
| Publiczne Odkrywaj | Tak | Początkowe posty, brak potwierdzonego kursora dalszego feedu |
| Profil i posty | Tak | Częściowa lista embed; brak paginacji pełnego konta |
| Komentarze | Odczyt | Kursor serwera; do 1000 komentarzy, 128 KiB tekstu i 2048 fragmentów z komunikatem o limicie |
| Opis i liczniki | Tak | Brak pola nie jest zastępowany zerem |
| Lokalne zapisane | Tak | Bez synchronizacji kolekcji TikTok |
| Kopiowanie linku | Tak | Lokalna operacja |
| Pliki i playlisty | Tak | HTTPS i JSON projektu |
| Wyszukiwanie | Adapter i UI | Próby dotychczas bez danych; nie jest deklarowane jako działające |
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

## Kolejne bramki wymagające zewnętrznego potwierdzenia

1. Użytkownik skanuje QR w gotowym kliencie Windows. Dopiero odpowiedź konta potwierdza login, a następnie ponowne otwarcie, odnowienie i logout.
2. Odczyty prywatnych danych konta i ich paginacja wymagają odpowiedzi ze zweryfikowanej sesji. Schemat konta z SDK jest hipotezą do sprawdzenia, nie wynikiem E2E. Publiczne komentarze już mają paginację bez logowania; dalszy publiczny feed, pełny profil, wyszukiwanie i LIVE pozostają nieukończonymi integracjami, a nie udowodnioną blokadą logowania.
3. Mutacja wymaga potwierdzenia serwera. Test wysłania komentarza, wiadomości lub publikacji wymaga określonej treści i celu.
4. Brak dostępu nie jest zastępowany WebView, proxy ani domyślnym success. Oficjalne API pozostaje alternatywą dla funkcji dostępnych zatwierdzonej aplikacji.

Pełny klient wszystkich funkcji TikToka nie jest jeszcze ukończony. Ta tabela opisuje zakres produktu, nie listę rzekomo zaliczonych funkcji.
