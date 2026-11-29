# Macierz funkcji 0.3

Status implementacji należy odróżnić od wyniku konkretnej próby publicznego serwisu. Własny interfejs i transport są zaimplementowane; serwis może zmienić format lub dostęp.

| Funkcja | Implementacja | Granica |
|---|---|---|
| Własny natywny UI | Tak | Direct2D/DirectWrite, własny layout, klawiatura, UIA |
| Wideo | Tak | Media Foundation; kodeki dostępne w Windows |
| Link publicznego filmu | Tak | Prawdziwy strumień CDN musi być udostępniony sesji |
| Publiczny zestaw Odkrywaj | Tak | Początkowa lista, bez potwierdzonego kursora dalszego feedu |
| Profil i posty | Tak | Częściowa lista publicznego embed; brak paginacji całego profilu |
| Publiczne komentarze | Tak | Odczyt + rzeczywisty kursor; do 1000 komentarzy w pamięci. Panel mierzy do 128 KiB tekstu i 2048 fragmentów; osiągnięcie limitu sygnalizuje komunikatem |
| Opis i liczniki | Tak | Nieznane wartości nie są zastępowane zerami |
| Lokalne zapisane | Tak | Nie synchronizują kolekcji konta TikTok |
| Kopiowanie linku | Tak | Operacja lokalna, bez publikacji |
| Import plików/playlist | Tak | Bezpośredni HTTPS i format JSON projektu |
| Wyszukiwanie | Adapter i UI | Puste odpowiedzi w próbach; niedostępne, dopóki serwis nie zwróci poprawnych danych |
| Login i trwała sesja konta | Nie | Wymaga zweryfikowanej autoryzacji i obsługi życia sesji |
| Spersonalizowany FYP/Following | Nie | Nie należy mylić z publicznym `/foryou` |
| Like/follow/repost/collect | Nie | Potrzebny autoryzowany protokół i potwierdzenie serwera |
| Pisanie komentarzy i odpowiedzi | Nie | Obecnie komentarze są tylko do odczytu |
| DM i powiadomienia konta | Nie | Brak kompletnego, zweryfikowanego transportu konta/IM |
| Upload i edycja | Nie | Osobny proces publikacji; nie zastępuje go otwarcie strony |
| LIVE i interakcje live | Nie | Osobny protokół mediów i komunikatów |
| Karuzele zdjęć, Duet, Stitch, efekty | Nie | Wymagają dodatkowego natywnego toru obrazów/edycji |

## Następne bramki rozwoju

1. Zmierzyć rzeczywistą latencję pierwszej i kolejnej klatki, pamięć oraz CPU na docelowym komputerze Windows. Plik EXE to tylko jeden składnik.
2. Rozszerzać transport na bazie poprawnych odpowiedzi serwisu; brak wymaganego pola ma kończyć się błędem, a nie lokalnym sukcesem.
3. Dodać rzeczywisty protokół logowania i przechowywania sesji z testami odnowienia, wylogowania i odmowy. Nie można uznać samego wyświetlenia QR za potwierdzone logowanie.
4. Wprowadzać funkcje konta pojedynczo, rozdzielając odczyty od działań wymagających świadomego kliknięcia użytkownika. Stan UI zmieniać po potwierdzeniu serwera albo poprawnie cofać przy błędzie.
5. Rozszerzyć odtwarzanie o zdjęcia/LIVE i dopiero potem natywne tworzenie treści.

Żadna z tych bramek nie uzasadnia powrotu do WebView jako głównego interfejsu.
