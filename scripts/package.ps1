param(
    [ValidateSet('x64', 'arm64')][string]$Architecture = 'x64',
    [string]$Target = 'x86_64-pc-windows-msvc'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path $PSScriptRoot -Parent
$expectedTarget = if ($Architecture -eq 'x64') { 'x86_64-pc-windows-msvc' } else { 'aarch64-pc-windows-msvc' }
if ($Target -ne $expectedTarget) { throw 'Package architecture does not match its build target.' }
$executable = Join-Path $root "target/$Target/release/rusttok.exe"
if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) { throw 'Build the release executable before packaging.' }

# Inspect the actual executable before touching a previous output directory.
$expectedMachine = if ($Architecture -eq 'x64') { 0x8664 } else { 0xAA64 }
$peReader = $null
$peFile = [IO.File]::OpenRead($executable)
try {
    $peReader = [IO.BinaryReader]::new($peFile)
    if ($peFile.Length -lt 64 -or $peReader.ReadUInt16() -ne 0x5A4D) {
        throw 'Release executable has no valid DOS MZ header.'
    }
    $peFile.Position = 0x3C
    $peOffset = [int64]$peReader.ReadUInt32()
    if ($peOffset -lt 64 -or $peOffset -gt ($peFile.Length - 26)) {
        throw 'Release executable has an out-of-bounds PE header.'
    }
    $peFile.Position = $peOffset
    if ($peReader.ReadUInt32() -ne 0x00004550) {
        throw 'Release executable has no valid PE signature.'
    }
    $peMachine = $peReader.ReadUInt16()
    if ($peMachine -ne $expectedMachine) {
        throw 'Release executable PE architecture does not match the package.'
    }
    $peFile.Position = $peOffset + 20
    $optionalHeaderSize = [int64]$peReader.ReadUInt16()
    if ($optionalHeaderSize -lt 2 -or $optionalHeaderSize -gt ($peFile.Length - $peOffset - 24)) {
        throw 'Release executable has an out-of-bounds optional header.'
    }
    $peFile.Position = $peOffset + 24
    if ($peReader.ReadUInt16() -ne 0x20B) {
        throw 'Release executable must use a PE32+ optional header.'
    }
} finally {
    if ($null -ne $peReader) { $peReader.Dispose() }
    $peFile.Dispose()
}

$notices = Get-Content -LiteralPath (Join-Path $root 'docs/dependency-notices.json') -Raw | ConvertFrom-Json
$lockHash = (Get-FileHash -LiteralPath (Join-Path $root 'Cargo.lock') -Algorithm SHA256).Hash.ToLowerInvariant()
Push-Location -LiteralPath $root
try {
    $rustVersionOutput = & rustc --version
    $rustVersionExitCode = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($rustVersionExitCode -ne 0 -or $rustVersionOutput -notmatch '^rustc (\d+\.\d+\.\d+)(?:\s|$)') {
    throw 'Cannot identify the compiler used for this package.'
}
$rustVersion = $Matches[1]
if ($notices.schema_version -ne 1 -or $notices.cargo_lock_sha256 -ne $lockHash -or $notices.rust_release -ne $rustVersion) {
    throw 'Dependency notices are stale; regenerate them with scripts/generate-notices.py.'
}
$noticeNames = @('THIRD_PARTY_NOTICES.txt', 'RUST-STANDARD-LIBRARY-NOTICES.html')
foreach ($name in $noticeNames) {
    $actual = (Get-FileHash -LiteralPath (Join-Path $root $name) -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $notices.output_sha256.$name) { throw "Dependency notice fingerprint mismatch: $name" }
}
$commitOutput = & git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $commitOutput -notmatch '^[0-9a-f]{40}$') {
    throw 'Cannot bind the portable package to its source commit.'
}
$sourceCommit = $commitOutput.Trim()
if ($env:GITHUB_SHA -and $env:GITHUB_SHA -ne $sourceCommit) {
    throw 'Checked-out source does not match the workflow source commit.'
}

$packageName = "RustTok-windows-$Architecture"
$destination = Join-Path $root "dist/$packageName"
# Validate every existing top-level entry before deleting any of them.
# The old docs/fixtures directories were generated in full by the previous
# packaging script and are removed in full; they are not copied again.
$generatedFiles = @('RustTok.exe', 'README.md', 'build-info.json', 'SHA256SUMS.txt') + $noticeNames
$generatedDirectories = @('docs', 'fixtures')
if (Test-Path -LiteralPath $destination) {
    $directory = Get-Item -LiteralPath $destination -Force
    if (-not $directory.PSIsContainer -or ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw 'The package destination must be an ordinary generated directory.'
    }
    $existing = @(Get-ChildItem -LiteralPath $destination -Force)
    foreach ($item in $existing) {
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'Refusing to replace a linked entry in the package directory.'
        }
        if (($item.PSIsContainer -and $item.Name -notin $generatedDirectories) -or
            (-not $item.PSIsContainer -and $item.Name -notin $generatedFiles)) {
            throw "Unexpected entry in generated package directory: $($item.Name)"
        }
    }
    foreach ($item in $existing) { Remove-Item -LiteralPath $item.FullName -Recurse -Force }
}
New-Item -ItemType Directory -Force -Path $destination | Out-Null
Copy-Item -LiteralPath $executable -Destination (Join-Path $destination 'RustTok.exe')
foreach ($name in $noticeNames) {
    Copy-Item -LiteralPath (Join-Path $root $name) -Destination (Join-Path $destination $name)
}
@"
# RustTok 0.4 — Windows $Architecture

Rozpakuj ZIP i uruchom RustTok.exe. Aplikacja jest przenośna i nie wymaga
instalatora, Node, przeglądarki ani dodatkowych bibliotek DLL z tej paczki.
Windows 10/11 musi mieć składniki Media Foundation; Windows N potrzebuje
Media Feature Pack. Używane są kodeki systemowe. EXE nie ma podpisu Authenticode.

## Początek

- Odkrywaj pokazuje dostępny początkowy publiczny zestaw postów.
- Wklej link otwiera publiczny film lub karuzelę zdjęć TikToka.
- Otwórz plik dodaje lokalny film albo playlistę JSON RustTok.
- Ustawienia → Napisy pozwalają wybrać opublikowaną ścieżkę VTT/SRT
  lub własny plik UTF-8. C przełącza wczytane napisy. Opcja --captions
  przy jednym źródle filmu ładuje wskazany plik napisów w tle.
- Biblioteka, Zapisane i Historia przechowują dane tylko na tym komputerze.
- Pełny ekran zachowuje bieżący materiał; F11 albo Esc przywraca okno.
- Ustawienia pozwalają wybrać Auto lub opublikowany wariant H.264
  konkretnego posta oraz wyczyścić nieużywany cache. Auto nie jest
  adaptacyjnym przełączaniem jakości w trakcie odtwarzania.

## Klawiatura

Ctrl+T: Odkrywaj; Ctrl+O: pliki; Ctrl+L: link; Ctrl+V: link ze schowka.
Ctrl+F: lokalny filtr biblioteki; Ctrl+Shift+F: próba wyszukania w serwisie.
Ctrl+H: historia; Delete: usuń wpis biblioteki, pozostawiając oryginalny plik.
Ctrl+,: ustawienia odtwarzania i cache; F5: odśwież bieżący widok.
Spacja/K: pauza; góra/dół: poprzedni/następny post; lewo/prawo: przewijanie lub zdjęcie.
M: wyciszenie; R: prędkość; B: lokalna zakładka; F11: pełny ekran.
Esc: powrót z pełnego ekranu; w zwykłym oknie anulowanie pobierania lub czyszczenia cache.
F1 otwiera pełną listę skrótów. Tab i Enter obsługują natywne kontrolki.

## Zakres

To własny klient Rust z natywnym UI. Pełna zgodność ze wszystkimi funkcjami
TikToka pozostaje nieukończona. Wyszukiwanie serwisu, pełny FYP/Following,
pełna lista profilu, działania konta, DM, publikacja i LIVE nie są oznaczane
jako działające. Lokalny filtr i zakładki nie synchronizują tych funkcji z TikTokiem.
Przepływ QR ma własny ekran, ale pełne logowanie konta wymaga potwierdzonej sesji.

Preferencje, historia i opcjonalnie zapamiętana własna sesja są chronione
przez DPAPI użytkownika Windows w %LOCALAPPDATA%\RustTok.
Czyszczenie cache nie usuwa biblioteki, historii, konta ani oryginalnych plików.
Bieżący materiał jest chroniony; podczas usuwania zmiana materiału jest
chwilowo niedostępna. Zajętość nie uruchamia automatycznej kolejnej próby,
a anulowanie po rozpoczęciu usuwania może dać częściowy wynik.

## Kod i weryfikacja

Źródło tej paczki: https://github.com/barury11/RustTok/commit/$sourceCommit
Dokumentacja: https://github.com/barury11/RustTok
Raporty i ograniczenia: https://github.com/barury11/RustTok/blob/main/docs/validation.md

SHA-256 EXE znajduje się w SHA256SUMS.txt, a architektura i dokładny commit
w build-info.json. Wynik wykonania sprawdź w odpowiednim przebiegu CI;
sam fakt utworzenia paczki nie oznacza zaliczenia wszystkich prób.
ARM64 ma osobną kompilację, a wykonanie na urządzeniu ARM64 pozostaje niezweryfikowane.
Zrzuty, raporty testów i testowe filmy pozostają poza paczką aplikacji.
Informacje licencyjne zależności są dołączone w THIRD_PARTY_NOTICES.txt oraz
RUST-STANDARD-LIBRARY-NOTICES.html; aplikacja nie ładuje ich podczas działania.
"@ | Set-Content -Encoding utf8 -LiteralPath (Join-Path $destination 'README.md')
$hash = (Get-FileHash -LiteralPath (Join-Path $destination 'RustTok.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  RustTok.exe" | Set-Content -Encoding ascii -LiteralPath (Join-Path $destination 'SHA256SUMS.txt')
$length = (Get-Item -LiteralPath (Join-Path $destination 'RustTok.exe')).Length
$buildInfo = [ordered]@{
    architecture = $Architecture
    pe_machine = ('0x{0:X4}' -f $peMachine)
    version = '0.4.0'
    source_commit = $sourceCommit
    native_ui = $true
    browser_engine = $false
    bytes = $length
    sha256 = $hash
    notice_sha256 = $notices.output_sha256
}
$buildInfo | ConvertTo-Json -Depth 3 |
    Set-Content -Encoding utf8 -LiteralPath (Join-Path $destination 'build-info.json')
$packaged = @(Get-ChildItem -LiteralPath $destination -Force)
if ($packaged.Count -ne 6 -or @($packaged | Where-Object { $_.PSIsContainer -or $_.Name -notin $generatedFiles }).Count -ne 0) {
    throw 'The portable package must contain exactly its six declared files.'
}
Write-Host "Packaged $Architecture executable: $length bytes"
Write-Output 'RUSTTOK_BUILD_INFO_BEGIN'
Get-Content -LiteralPath (Join-Path $destination 'build-info.json') -Raw
Write-Output 'RUSTTOK_BUILD_INFO_END'
Write-Output 'RUSTTOK_SHA256SUMS_BEGIN'
Get-Content -LiteralPath (Join-Path $destination 'SHA256SUMS.txt') -Raw
Write-Output 'RUSTTOK_SHA256SUMS_END'
