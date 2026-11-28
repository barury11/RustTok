param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output',
    [switch]$PublicSiteOnly,
    [switch]$TestExternalBrowser
)
$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path

# Initialize optional desktop capture before starting the short post-report
# hold. This capture reads the actual visible screen; it never composites the
# separate native/browser diagnostics or replaces their required assertions.
$desktopCaptureReady = $false
try {
    Add-Type -AssemblyName System.Drawing
    if (-not ('RustTokSmokeDesktop.Native' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace RustTokSmokeDesktop {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }
    public static class Native {
        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool GetWindowRect(IntPtr window, out Rect rect);
        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool IsWindowVisible(IntPtr window);
        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool IsIconic(IntPtr window);
        [DllImport("user32.dll")]
        public static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll", SetLastError = true)]
        public static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool CloseDesktop(IntPtr desktop);
        [DllImport("user32.dll", SetLastError = true)]
        public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    }
}
'@
    }
    $desktopCaptureReady = $true
} catch {
    Write-Warning "Optional desktop capture is unavailable: $($_.Exception.Message)"
}

function Save-OnlineDesktop([System.Diagnostics.Process]$Process, [string]$Destination) {
    $bitmap = $null
    $graphics = $null
    $inputDesktop = [IntPtr]::Zero
    $previousDpi = [IntPtr]::Zero
    try {
        # DESKTOP_READOBJECTS. A service/locked runner may have no accessible
        # input desktop even when offscreen renderer captures work correctly.
        $inputDesktop = [RustTokSmokeDesktop.Native]::OpenInputDesktop(0, $false, 1)
        if ($inputDesktop -eq [IntPtr]::Zero) { throw 'No accessible input desktop.' }
        $Process.Refresh()
        $window = $Process.MainWindowHandle
        if ($Process.HasExited -or $window -eq [IntPtr]::Zero) {
            throw 'The application no longer has a live main window.'
        }
        if (-not [RustTokSmokeDesktop.Native]::IsWindowVisible($window) -or
            [RustTokSmokeDesktop.Native]::IsIconic($window)) {
            throw 'The application window is hidden or minimized.'
        }
        # GetWindowRect is DPI-virtualized. Use physical screen coordinates for
        # both the window bounds and CopyFromScreen, restoring the caller after.
        $previousDpi = [RustTokSmokeDesktop.Native]::SetThreadDpiAwarenessContext([IntPtr]::new(-4))
        if ($previousDpi -eq [IntPtr]::Zero) { throw 'Cannot read physical window coordinates.' }
        $rect = [RustTokSmokeDesktop.Rect]::new()
        if (-not [RustTokSmokeDesktop.Native]::GetWindowRect($window, [ref]$rect)) {
            throw 'GetWindowRect failed.'
        }
        $width = $rect.Right - $rect.Left
        $height = $rect.Bottom - $rect.Top
        $screenX = [RustTokSmokeDesktop.Native]::GetSystemMetrics(76)
        $screenY = [RustTokSmokeDesktop.Native]::GetSystemMetrics(77)
        $screenWidth = [RustTokSmokeDesktop.Native]::GetSystemMetrics(78)
        $screenHeight = [RustTokSmokeDesktop.Native]::GetSystemMetrics(79)
        if ($width -le 0 -or $height -le 0 -or $screenWidth -le 0 -or $screenHeight -le 0) {
            throw 'The window or desktop has no usable capture bounds.'
        }
        if ($rect.Left -lt $screenX -or $rect.Top -lt $screenY -or
            $rect.Right -gt ($screenX + $screenWidth) -or
            $rect.Bottom -gt ($screenY + $screenHeight)) {
            throw 'The complete window is not visible within the desktop bounds.'
        }
        $bitmap = [System.Drawing.Bitmap]::new($width, $height)
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bitmap.Size)
        $bitmap.Save($Destination, [System.Drawing.Imaging.ImageFormat]::Png)
        Write-Host "Actual desktop window capture: $Destination ($width x $height)."
    } finally {
        if ($graphics) { $graphics.Dispose() }
        if ($bitmap) { $bitmap.Dispose() }
        if ($previousDpi -ne [IntPtr]::Zero) {
            [void][RustTokSmokeDesktop.Native]::SetThreadDpiAwarenessContext($previousDpi)
        }
        if ($inputDesktop -ne [IntPtr]::Zero) {
            [void][RustTokSmokeDesktop.Native]::CloseDesktop($inputDesktop)
        }
    }
}

function Invoke-OnlineSmoke([string]$Name, [string]$Mode, [bool]$BrowserCapture) {
    $report = Join-Path $outputPath "$Name.json"
    $nativeFrame = Join-Path $outputPath "$Name.bmp"
    $browserFrame = Join-Path $outputPath "$Name-browser.png"
    $desktopFrame = Join-Path $outputPath "$Name-desktop.png"
    $uiaReport = Join-Path $outputPath "$Name-uia.json"
    $requireUia = $Mode -eq '--smoke-online'
    $uiaHelper = Join-Path $PSScriptRoot 'uia-smoke.ps1'
    if ($requireUia -and -not (Test-Path -LiteralPath $uiaHelper)) {
        throw 'The required fixture UI Automation helper is missing.'
    }
    # A rerun must not accept stale evidence or see an old report as readiness.
    foreach ($previous in @($report, $nativeFrame, $browserFrame, $desktopFrame, $uiaReport)) {
        if (Test-Path -LiteralPath $previous) { Remove-Item -LiteralPath $previous -Force }
    }
    $holdMs = if ($requireUia) { '5000' } else { '2000' }
    $arguments = @($Mode, '--report', $report, '--screenshot', $nativeFrame, '--smoke-hold-ms', $holdMs)
    if ($BrowserCapture) { $arguments += @('--browser-capture', $browserFrame) }
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
    $startInfo.UseShellExecute = $false
    foreach ($argument in $arguments) { $startInfo.ArgumentList.Add($argument) }
    $process = [System.Diagnostics.Process]::Start($startInfo)
    $elapsed = [System.Diagnostics.Stopwatch]::StartNew()
    $uiaProcess = $null
    $uiaStartedAt = 0L
    # External-browser dispatch can intentionally cover RustTok. Do not present
    # that desktop state as a capture of RustTok's native/child window ordering.
    $wantDesktopCapture = $desktopCaptureReady -and $Mode -ne '--smoke-online-external'
    $desktopAttempted = $false
    try {
        while (-not $process.HasExited) {
            if ($elapsed.ElapsedMilliseconds -ge 95000) {
                throw "$Name exceeded the 95-second process timeout."
            }
            if ($uiaProcess -and -not $uiaProcess.HasExited -and
                ($elapsed.ElapsedMilliseconds - $uiaStartedAt) -ge 5000) {
                throw "$Name UI Automation helper exceeded its 5-second timeout."
            }
            $needsReadiness = ($wantDesktopCapture -and -not $desktopAttempted) -or
                ($requireUia -and -not $uiaProcess)
            if ($needsReadiness -and (Test-Path -LiteralPath $report)) {
                $reportReady = $false
                try {
                    # Do not race a partially written JSON file. This read is a
                    # readiness check only; all result assertions remain below.
                    $null = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
                    $reportReady = $true
                } catch { }
                if ($reportReady) {
                    if ($requireUia -and -not $uiaProcess) {
                        # Windows PowerShell 5.1 provides the desktop .NET UIA
                        # assemblies. A child process bounds otherwise blocking
                        # provider/COM calls without touching account content.
                        $powershellPath = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
                        $uiaStart = [System.Diagnostics.ProcessStartInfo]::new($powershellPath)
                        $uiaStart.UseShellExecute = $false
                        $uiaStart.CreateNoWindow = $true
                        foreach ($argument in @('-NoProfile', '-NonInteractive', '-STA', '-File', $uiaHelper,
                            '-ProcessId', [string]$process.Id, '-Report', $uiaReport)) {
                            $uiaStart.ArgumentList.Add($argument)
                        }
                        $uiaStartedAt = $elapsed.ElapsedMilliseconds
                        $uiaProcess = [System.Diagnostics.Process]::Start($uiaStart)
                    }
                    if ($wantDesktopCapture -and -not $desktopAttempted) {
                        $desktopAttempted = $true
                        try {
                            Save-OnlineDesktop -Process $process -Destination $desktopFrame
                        } catch {
                            Remove-Item -LiteralPath $desktopFrame -Force -ErrorAction SilentlyContinue
                            Write-Warning "$Name optional desktop capture was unavailable: $($_.Exception.Message)"
                        }
                    }
                }
            }
            $remaining = 95000 - $elapsed.ElapsedMilliseconds
            if ($remaining -le 0) {
                if (-not $process.HasExited) {
                    throw "$Name exceeded the 95-second process timeout."
                }
                break
            }
            [void]$process.WaitForExit([int][Math]::Min(100, $remaining))
            $process.Refresh()
        }
        if ($wantDesktopCapture -and -not $desktopAttempted) {
            Write-Warning "$Name ended before an optional desktop capture could be taken."
        }
        $process.Refresh()
        if (Test-Path -LiteralPath $report) { Get-Content -LiteralPath $report }
        if ($process.ExitCode -ne 0) { throw "$Name exited with code $($process.ExitCode)." }
        if (-not (Test-Path -LiteralPath $report)) { throw "$Name did not produce a report." }
        $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
        if (-not $result.passed) { throw "$Name report indicates failure." }
        if ($result.account_features_verified) { throw 'A public/fixture smoke cannot verify account features.' }
        if (-not (Test-Path -LiteralPath $nativeFrame)) { throw "$Name did not capture native chrome." }
        if ($BrowserCapture) {
            if (-not $result.browser_capture_completed -or -not (Test-Path -LiteralPath $browserFrame)) {
                throw "$Name did not capture the real browser compositor."
            }
            $png = [System.IO.File]::ReadAllBytes($browserFrame)
            $signature = @(137, 80, 78, 71, 13, 10, 26, 10)
            if ($png.Length -lt 1000) { throw "$Name produced an empty browser capture." }
            for ($i = 0; $i -lt 8; $i++) {
                if ($png[$i] -ne $signature[$i]) { throw "$Name produced an invalid PNG signature." }
            }
        }
        if ($requireUia) {
            if (-not $result.page_probe.passed -or $result.close_recreate_cycles -ne 1) {
                throw 'The real WebView2 fixture/lifecycle regression did not pass.'
            }
            if ($result.page_probe.width -lt 200 -or $result.page_probe.height -lt 200) {
                throw 'The browser content bounds were not usable.'
            }
            if (-not $uiaProcess) { throw 'The required fixture UI Automation helper did not start.' }
            $uiaRemaining = [Math]::Min(
                (95000 - $elapsed.ElapsedMilliseconds),
                (5000 - ($elapsed.ElapsedMilliseconds - $uiaStartedAt)))
            if (-not $uiaProcess.HasExited -and
                ($uiaRemaining -le 0 -or -not $uiaProcess.WaitForExit([int]$uiaRemaining))) {
                throw "$Name UI Automation helper exceeded its 5-second/overall deadline."
            }
            $uiaProcess.Refresh()
            if (Test-Path -LiteralPath $uiaReport) { Get-Content -LiteralPath $uiaReport }
            if ($uiaProcess.ExitCode -ne 0) { throw "$Name UI Automation helper exited with code $($uiaProcess.ExitCode)." }
            if (-not (Test-Path -LiteralPath $uiaReport)) { throw "$Name did not produce a UI Automation report." }
            $uiaResult = Get-Content -LiteralPath $uiaReport -Raw | ConvertFrom-Json
            if (-not $uiaResult.passed) { throw "$Name UI Automation tree probe did not pass." }
        }
        if ($Mode -eq '--smoke-online-external' -and -not $result.system_browser_dispatched) {
            throw 'Windows did not accept the external HTTPS browser action.'
        }
    } finally {
        $elapsed.Stop()
        # A failed application or blocking UIA provider must not leave a child
        # process behind. Keep the cleanup local to the processes we created.
        if ($uiaProcess) {
            try {
                if (-not $uiaProcess.HasExited) {
                    Stop-Process -Id $uiaProcess.Id -Force -ErrorAction SilentlyContinue
                }
            } finally { $uiaProcess.Dispose() }
        }
        try {
            if (-not $process.HasExited) {
                Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            }
        } finally { $process.Dispose() }
    }
}

if ($PublicSiteOnly) {
    # A network-dependent diagnostic, never a substitute for authenticated QA.
    Invoke-OnlineSmoke 'online-tiktok-public' '--smoke-online-site' $true
} else {
    Invoke-OnlineSmoke 'online-fallback' '--smoke-online-fallback' $false
    Invoke-OnlineSmoke 'online-fixture' '--smoke-online' $true
    if ($TestExternalBrowser) {
        Invoke-OnlineSmoke 'online-external' '--smoke-online-external' $false
    }
}
