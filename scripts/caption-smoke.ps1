[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
    [Parameter(ParameterSetName = 'Run')][string]$Executable = './target/release/rusttok.exe',
    [Parameter(Mandatory = $true, ParameterSetName = 'Run')][string]$Video,
    [Parameter(ParameterSetName = 'Run')][string]$Output = './test-output',
    [Parameter(Mandatory = $true, ParameterSetName = 'Driver')][switch]$Driver,
    [Parameter(Mandatory = $true, ParameterSetName = 'Driver')][int]$ProcessId,
    [Parameter(Mandatory = $true, ParameterSetName = 'Driver')][ValidateSet('vtt', 'srt')][string]$Format,
    [Parameter(Mandatory = $true, ParameterSetName = 'Driver')][string]$Report
)

# Run the wrapper under pwsh 7. It starts a separate Windows PowerShell 5.1
# STA client for UIA and imposes a hard timeout even if a provider call stalls.
# Actions use public UIA patterns and real keyboard input. No SendMessage,
# PostMessage, WM_COMMAND, or application test handlers are used.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$fixtureDuration = 45.0
$firstText = 'First caption & a cat.'
$overlapText = $firstText + "`nSecond voice."
$afterGapText = 'After the gap.'
$finalText = "Native captions - local fixture.`nPlayback resumed with captions."

Add-Type -TypeDefinition @'
using System;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
public static class CaptionSmokeNative {
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
    public static string Fingerprint(string value) {
        unchecked {
            ulong hash = 0xcbf29ce484222325UL;
            foreach (byte item in Encoding.UTF8.GetBytes(value)) {
                hash = (hash ^ item) * 0x100000001b3UL;
            }
            return hash.ToString("x16", CultureInfo.InvariantCulture);
        }
    }
}
'@

function Save-Json([string]$Path, $Value) {
    $fullPath = [IO.Path]::GetFullPath($Path)
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($fullPath)) | Out-Null
    $temporary = $fullPath + '.tmp-' + $PID
    [IO.File]::WriteAllText($temporary, ($Value | ConvertTo-Json -Depth 20), [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $temporary -Destination $fullPath -Force
}

if ($Driver) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $script:root = $null
    $script:appProcess = $null
    $steps = [Collections.Generic.List[object]]::new()
    $actions = [Collections.Generic.List[object]]::new()
    $result = [ordered]@{
        schema_version = 1
        kind = 'native-caption-uia'
        format = $Format
        passed = $false
        process_id = $ProcessId
        method = 'UIAutomation patterns and real foreground keyboard input'
        fixture_duration_assumed_seconds = $fixtureDuration
        fixture_is_synthetic = $true
        tiktok_requests_performed = $false
        account_actions_performed = $false
        caption_automation_id = 'rusttok-3065538'
        close_method = $null
        pause_drift_percent = $null
        resume_from_percent = $null
        resume_to_percent = $null
        final_caption = $null
        steps = @()
        actions = @()
        elapsed_ms = 0
        error = $null
    }

    function Assert-Alive {
        if ($watch.Elapsed.TotalSeconds -ge 105) { throw 'Caption UIA deadline exceeded.' }
        $script:appProcess.Refresh()
        if ($script:appProcess.HasExited) { throw 'RustTok exited before the caption sequence completed.' }
    }

    function Wait-Observation([scriptblock]$Probe, [string]$Description, [int]$Seconds = 10) {
        $until = $watch.Elapsed.TotalSeconds + $Seconds
        do {
            Assert-Alive
            try {
                $value = & $Probe
                if ($null -ne $value -and ($value -isnot [bool] -or $value)) { return $value }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                # Only read-only observation is retried. The caption provider
                # is intentionally replaced when its text/identity changes.
            }
            if ($watch.Elapsed.TotalSeconds -ge $until) { break }
            Start-Sleep -Milliseconds 60
        } while ($true)
        throw ('Caption UIA observation timed out: ' + $Description)
    }

    function Find-Control([string]$Id) {
        $condition = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
        $script:root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
    }

    function Control-Data($Element) {
        $current = $Element.Current
        $bounds = $current.BoundingRectangle
        [ordered]@{
            automation_id = $current.AutomationId
            name = $current.Name
            process_id = $current.ProcessId
            framework = $current.FrameworkId
            control_type = $current.ControlType.ProgrammaticName
            enabled = $current.IsEnabled
            offscreen = $current.IsOffscreen
            width = $bounds.Width
            height = $bounds.Height
        }
    }

    function Assert-Visible($Element) {
        if ($null -eq $Element) { throw 'The expected native control is missing.' }
        $data = Control-Data $Element
        if ($data.process_id -ne $ProcessId -or $data.framework -ne 'RustTok' -or
            -not $data.enabled -or $data.offscreen -or $data.width -le 0 -or $data.height -le 0) {
            throw 'The target is not a visible, enabled RustTok control.'
        }
        return $data
    }

    function Invoke-Control([string]$Id) {
        $element = Wait-Observation { Find-Control $Id } ('control ' + $Id)
        $data = Assert-Visible $element
        $pattern = $null
        if (-not $element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
            throw ('No InvokePattern on ' + $Id)
        }
        ([System.Windows.Automation.InvokePattern]$pattern).Invoke()
        $actions.Add([ordered]@{
            operation = 'InvokePattern.Invoke'; target = $data; elapsed_ms = $watch.ElapsedMilliseconds
        })
    }

    function Read-Progress {
        $slider = Find-Control 'rusttok-11'
        if ($null -eq $slider) { return $null }
        $pattern = [System.Windows.Automation.RangeValuePattern]$slider.GetCurrentPattern(
            [System.Windows.Automation.RangeValuePattern]::Pattern)
        $value = [double]$pattern.Current.Value
        if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0 -or $value -gt 100) {
            throw 'UIA returned an invalid actual playback position.'
        }
        return $value
    }

    function Read-Caption {
        $element = Find-Control 'rusttok-3065538'
        if ($null -eq $element) {
            return [pscustomobject]@{ present = $false; text = ''; control = $null }
        }
        $data = Assert-Visible $element
        if ($data.control_type -ne 'ControlType.Text' -or $element.Current.HelpText -ne 'Napisy') {
            throw 'The caption element is not the native caption Text node.'
        }
        return [pscustomobject]@{
            present = $true; text = $data.name.Replace("`r`n", "`n"); control = $data
        }
    }

    function Wait-Paused {
        Wait-Observation {
            $button = Find-Control 'rusttok-8'
            $null -ne $button -and $button.Current.Name -eq 'Odtwarzaj'
        } 'actual paused playback' | Out-Null
    }

    function Seek-Expect([string]$Step, [double]$Seconds, [string]$Expected) {
        Wait-Paused
        $element = Wait-Observation { Find-Control 'rusttok-11' } 'seek slider'
        $data = Assert-Visible $element
        $pattern = [System.Windows.Automation.RangeValuePattern]$element.GetCurrentPattern(
            [System.Windows.Automation.RangeValuePattern]::Pattern)
        if ($pattern.Current.IsReadOnly -or $pattern.Current.Minimum -ne 0 -or $pattern.Current.Maximum -ne 100) {
            throw 'The seek slider does not expose the expected writable 0..100 RangeValue.'
        }
        $target = $Seconds / $fixtureDuration * 100.0
        $pattern.SetValue($target)
        $actions.Add([ordered]@{
            operation = 'RangeValuePattern.SetValue'; target = $data
            requested_percent = $target; expected_seconds = $Seconds; elapsed_ms = $watch.ElapsedMilliseconds
        })
        $observed = Wait-Observation {
            $progress = Read-Progress
            $caption = Read-Caption
            if ($null -ne $progress -and [Math]::Abs($progress - $target) -le 0.4 -and
                $caption.text -ceq $Expected -and $caption.present -eq ($Expected.Length -gt 0)) {
                return [pscustomobject]@{ progress_percent = $progress; caption = $caption }
            }
            return $null
        } ('seek and caption: ' + $Step)
        # An absent node during a transient seek is not enough for the gap:
        # also observe a stable, paused position and absence after settling.
        if ($Expected.Length -eq 0) {
            Start-Sleep -Milliseconds 400
            Assert-Alive
            Wait-Paused
            $settled = Read-Caption
            $progress = Read-Progress
            if ($settled.present -or $null -eq $progress -or [Math]::Abs($progress - $target) -gt 0.4) {
                throw 'The expected caption gap did not persist at the paused seek position.'
            }
        }
        $steps.Add([ordered]@{
            name = $Step; passed = $true; requested_seconds = $Seconds
            actual_progress_percent = $observed.progress_percent
            caption_present = $observed.caption.present; observed_text = $observed.caption.text
            elapsed_ms = $watch.ElapsedMilliseconds
        })
    }

    function Focus-App {
        $script:appProcess.Refresh()
        $handle = $script:appProcess.MainWindowHandle
        if ($handle -eq [IntPtr]::Zero) { throw 'RustTok has no live top-level window.' }
        $script:root.SetFocus()
        if ([CaptionSmokeNative]::GetForegroundWindow() -ne $handle) {
            [CaptionSmokeNative]::SetForegroundWindow($handle) | Out-Null
        }
        Wait-Observation { [CaptionSmokeNative]::GetForegroundWindow() -eq $handle } 'RustTok foreground input target' 3 | Out-Null
    }

    function Send-Shortcut([string]$Keys, [string]$Label) {
        Focus-App
        [System.Windows.Forms.SendKeys]::SendWait($Keys)
        $actions.Add([ordered]@{
            operation = 'foreground keyboard input'; keys = $Label; elapsed_ms = $watch.ElapsedMilliseconds
        })
    }

    try {
        Add-Type -AssemblyName UIAutomationClient
        Add-Type -AssemblyName UIAutomationTypes
        Add-Type -AssemblyName WindowsBase
        Add-Type -AssemblyName System.Windows.Forms
        $script:appProcess = [Diagnostics.Process]::GetProcessById($ProcessId)
        $script:root = Wait-Observation {
            $script:appProcess.Refresh()
            if ($script:appProcess.MainWindowHandle -eq [IntPtr]::Zero) { return $null }
            $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($script:appProcess.MainWindowHandle)
            if ($candidate.Current.FrameworkId -eq 'RustTok') { return $candidate }
            return $null
        } 'native RustTok window' 25
        Wait-Observation {
            $value = Read-Progress
            $button = Find-Control 'rusttok-8'
            $null -ne $value -and $value -ge 1 -and $value -lt 80 -and
                $null -ne $button -and $button.Current.Name -eq 'Pauza'
        } 'initial real video playback' 35 | Out-Null
        Invoke-Control 'rusttok-8'
        Wait-Paused
        $pausedBefore = Read-Progress
        Start-Sleep -Milliseconds 300
        $pausedAfter = Read-Progress
        $result.pause_drift_percent = [Math]::Abs($pausedAfter - $pausedBefore)
        if ($result.pause_drift_percent -gt 0.2) { throw 'The native player did not pause its clock.' }
        $steps.Add([ordered]@{ name = 'pause'; passed = $true; elapsed_ms = $watch.ElapsedMilliseconds })

        Seek-Expect 'first_cue' 2.0 $firstText
        Seek-Expect 'overlap' 3.0 $overlapText
        Seek-Expect 'gap' 7.0 ''
        Seek-Expect 'after_gap' 9.0 $afterGapText
        Seek-Expect 'backward_seek' 2.0 $firstText
        Send-Shortcut 'c' 'C'
        Wait-Observation { -not (Read-Caption).present } 'captions off' | Out-Null
        Start-Sleep -Milliseconds 200
        Wait-Paused
        if ((Read-Caption).present) { throw 'Captions remained visible after the Off shortcut.' }
        $steps.Add([ordered]@{ name = 'off'; passed = $true; caption_present = $false; elapsed_ms = $watch.ElapsedMilliseconds })
        Send-Shortcut 'c' 'C'
        Wait-Observation { (Read-Caption).text -ceq $firstText } 'loaded captions on again' | Out-Null
        $steps.Add([ordered]@{ name = 'on'; passed = $true; observed_text = $firstText; elapsed_ms = $watch.ElapsedMilliseconds })
        Seek-Expect 'final_cue' 16.0 $finalText
        $result.resume_from_percent = Read-Progress
        Invoke-Control 'rusttok-8'
        Wait-Observation {
            $button = Find-Control 'rusttok-8'
            $null -ne $button -and $button.Current.Name -eq 'Pauza'
        } 'playback resumed through UIA' | Out-Null
        $result.resume_to_percent = Wait-Observation {
            $value = Read-Progress
            if ($null -ne $value -and $value -ge $result.resume_from_percent + (0.8 / $fixtureDuration * 100.0)) {
                return $value
            }
            return $null
        } 'actual playback position advancing after resume' 10
        Invoke-Control 'rusttok-8'
        Wait-Paused
        $finalCaption = Wait-Observation {
            $caption = Read-Caption
            if ($caption.present -and $caption.text -ceq $finalText) { return $caption }
            return $null
        } 'final visible caption for GPU capture'
        $result.final_caption = $finalCaption
        $steps.Add([ordered]@{
            name = 'resume'; passed = $true
            from_percent = $result.resume_from_percent; to_percent = $result.resume_to_percent
            observed_text = $finalCaption.text; elapsed_ms = $watch.ElapsedMilliseconds
        })
        $windowPattern = $null
        if ($script:root.TryGetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern, [ref]$windowPattern)) {
            ([System.Windows.Automation.WindowPattern]$windowPattern).Close()
            $result.close_method = 'WindowPattern.Close'
        } else {
            Send-Shortcut '%{F4}' 'Alt+F4'
            $result.close_method = 'foreground Alt+F4'
        }
        $steps.Add([ordered]@{ name = 'close'; passed = $true; method = $result.close_method; elapsed_ms = $watch.ElapsedMilliseconds })
        $result.passed = $true
    } catch {
        $result.error = $_.Exception.Message
    } finally {
        $watch.Stop()
        $result.elapsed_ms = [Math]::Round($watch.Elapsed.TotalMilliseconds, 3)
        $result.steps = @($steps.ToArray())
        $result.actions = @($actions.ToArray())
        Save-Json $Report $result
        if ($null -ne $script:appProcess) { $script:appProcess.Dispose() }
    }
    if (-not $result.passed) {
        Write-Output ('Caption UIA sequence failed: ' + $result.error)
        exit 1
    }
    Write-Output ('Caption UIA sequence passed: ' + $Format)
    exit 0
}

if ($PSVersionTable.PSVersion.Major -lt 7) {
    throw 'Run the caption smoke wrapper with pwsh 7; its child UIA client uses Windows PowerShell STA.'
}
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
$videoPath = (Resolve-Path -LiteralPath $Video).Path
$scriptPath = $PSCommandPath
$fixtureRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../tests/fixtures/captions'))
$windowsPowerShell = Join-Path $env:WINDIR 'System32/WindowsPowerShell/v1.0/powershell.exe'
if (-not (Test-Path -LiteralPath $windowsPowerShell -PathType Leaf)) { throw 'Windows PowerShell is required for the native STA UIA driver.' }
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path -LiteralPath $Output).Path
$summaryPath = Join-Path $outputPath 'native-captions.json'
if (Test-Path -LiteralPath $summaryPath) { Remove-Item -LiteralPath $summaryPath -Force }
$summary = [ordered]@{
    schema_version = 1
    kind = 'native-captions'
    passed = $false
    scope = 'Explicit local UTF-8 VTT/SRT, native UIA/keyboard interaction and actual Media Foundation playback'
    fixture_is_synthetic = $true
    video_sha256 = (Get-FileHash -LiteralPath $videoPath -Algorithm SHA256).Hash.ToLowerInvariant()
    fixture_duration_seconds = $fixtureDuration
    deadline_per_scenario_ms = 110000
    tiktok_caption_availability_verified = $false
    account_features_verified = $false
    browser_used = $false
    original_gpu_captures = $false
    capture_visual_reviewed = $false
    scenarios = @()
    error = $null
}
$scenarios = [Collections.Generic.List[object]]::new()
$utf8 = [Text.UTF8Encoding]::new($false)

function New-RedirectedStart([string]$Program, [string[]]$Arguments) {
    $start = [Diagnostics.ProcessStartInfo]::new($Program)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = $utf8
    $start.StandardErrorEncoding = $utf8
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    return $start
}

function Capture-Metadata([string]$Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file.Length -le 54) { throw 'The original GPU BMP is missing or truncated.' }
    $stream = [IO.File]::OpenRead($Path)
    try {
        $header = [byte[]]::new(54)
        $read = 0
        while ($read -lt $header.Length) {
            $count = $stream.Read($header, $read, $header.Length - $read)
            if ($count -eq 0) { throw 'The GPU BMP header is incomplete.' }
            $read += $count
        }
        if ($header[0] -ne 0x42 -or $header[1] -ne 0x4d) { throw 'The capture is not an original BMP.' }
        $width = [BitConverter]::ToInt32($header, 18)
        $height = [Math]::Abs([long][BitConverter]::ToInt32($header, 22))
        if ($width -le 0 -or $height -le 0 -or $width -gt 16384 -or $height -gt 16384) {
            throw 'The GPU capture dimensions are invalid.'
        }
        return [ordered]@{
            filename = $file.Name; bytes = $file.Length; width = $width; height = $height
            sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
            source = 'Unmodified application GPU capture on window close'
        }
    } finally { $stream.Dispose() }
}

try {
    foreach ($formatName in @('vtt', 'srt')) {
        $prefix = 'native-captions-' + $formatName
        $appReport = Join-Path $outputPath ($prefix + '-app.json')
        $uiaReport = Join-Path $outputPath ($prefix + '-uia.json')
        $capture = Join-Path $outputPath ($prefix + '.bmp')
        $fixturePath = (Resolve-Path -LiteralPath (Join-Path $fixtureRoot ('synthetic.' + $formatName))).Path
        $stdoutPath = Join-Path $outputPath ($prefix + '.stdout.log')
        $stderrPath = Join-Path $outputPath ($prefix + '.stderr.log')
        $uiaStdoutPath = Join-Path $outputPath ($prefix + '-uia.stdout.log')
        $uiaStderrPath = Join-Path $outputPath ($prefix + '-uia.stderr.log')
        foreach ($path in @($appReport, $uiaReport, $capture, $stdoutPath, $stderrPath, $uiaStdoutPath, $uiaStderrPath)) {
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
        }
        $scenario = [ordered]@{
            format = $formatName; passed = $false; process_id = $null; timed_out = $false
            fixture_sha256 = (Get-FileHash -LiteralPath $fixturePath -Algorithm SHA256).Hash.ToLowerInvariant()
            app_report = [IO.Path]::GetFileName($appReport); uia_report = [IO.Path]::GetFileName($uiaReport)
            steps = @(); runtime = $null; capture = $null; error = $null; elapsed_ms = 0
        }
        $app = $null; $uia = $null
        $appStdout = $null; $appStderr = $null; $uiaStdout = $null; $uiaStderr = $null
        $deadline = [Diagnostics.Stopwatch]::StartNew()
        try {
            $appStart = New-RedirectedStart $executablePath @(
                '--smoke-interactive', $videoPath, '--captions', $fixturePath,
                '--report', $appReport, '--screenshot', $capture)
            $app = [Diagnostics.Process]::Start($appStart)
            $scenario.process_id = $app.Id
            $appStdout = $app.StandardOutput.ReadToEndAsync()
            $appStderr = $app.StandardError.ReadToEndAsync()
            $uiaStart = New-RedirectedStart $windowsPowerShell @(
                '-NoProfile', '-NonInteractive', '-STA', '-File', $scriptPath,
                '-Driver', '-ProcessId', $app.Id.ToString(), '-Format', $formatName, '-Report', $uiaReport)
            $uia = [Diagnostics.Process]::Start($uiaStart)
            $uiaStdout = $uia.StandardOutput.ReadToEndAsync()
            $uiaStderr = $uia.StandardError.ReadToEndAsync()
            while ($true) {
                $app.Refresh(); $uia.Refresh()
                if ($uia.HasExited -and $uia.ExitCode -ne 0) { throw ('Caption UIA driver failed for ' + $formatName + '; inspect its JSON/logs.') }
                if ($app.HasExited -and $app.ExitCode -ne 0) { throw ('RustTok failed for ' + $formatName + '; inspect its JSON/logs.') }
                if ($app.HasExited -and $uia.HasExited) { break }
                if ($deadline.Elapsed.TotalSeconds -ge 110) {
                    $scenario.timed_out = $true
                    throw ('Caption scenario exceeded its external 110-second deadline: ' + $formatName)
                }
                Start-Sleep -Milliseconds 60
            }
            if (-not (Test-Path -LiteralPath $appReport) -or -not (Test-Path -LiteralPath $uiaReport)) {
                throw 'The caption scenario did not produce both app and external UIA reports.'
            }
            $appResult = Get-Content -LiteralPath $appReport -Raw -Encoding UTF8 | ConvertFrom-Json
            $uiaResult = Get-Content -LiteralPath $uiaReport -Raw -Encoding UTF8 | ConvertFrom-Json
            if (-not $appResult.passed -or $appResult.kind -ne 'native_interactive' -or
                $appResult.process_id -ne $app.Id -or -not $appResult.native_ui -or
                $appResult.browser_engine -or $appResult.snapshots_truncated -or
                -not $appResult.capture_complete -or $null -ne $appResult.error) {
                throw 'The application did not report an intact native run and final GPU capture.'
            }
            if (-not $uiaResult.passed -or $uiaResult.kind -ne 'native-caption-uia' -or
                $uiaResult.process_id -ne $app.Id -or $uiaResult.format -ne $formatName -or
                $uiaResult.account_actions_performed -or $uiaResult.tiktok_requests_performed -or
                $null -ne $uiaResult.error) {
                throw 'The independent caption UIA sequence did not pass.'
            }
            foreach ($name in @('pause', 'first_cue', 'overlap', 'gap', 'after_gap', 'backward_seek', 'off', 'on', 'final_cue', 'resume', 'close')) {
                $matchingSteps = @($uiaResult.steps | Where-Object { $_.name -eq $name -and $_.passed })
                if ($matchingSteps.Count -ne 1) { throw ('Missing or duplicate caption step: ' + $name) }
            }
            $final = $appResult.final
            $media = $final.media_state
            foreach ($name in @('current_time_seconds', 'duration_seconds')) {
                if ($null -eq $media.$name -or [double]::IsNaN([double]$media.$name) -or [double]::IsInfinity([double]$media.$name)) {
                    throw ('Invalid final Media Foundation clock field: ' + $name)
                }
            }
            if (-not $final.active_source -or $final.media_load_count -ne 1 -or
                -not $media.has_video -or -not $media.paused -or $media.seeking -or $media.ended -or
                [Math]::Abs([double]$media.duration_seconds - $fixtureDuration) -gt 0.1 -or
                -not $final.media_muted -or $null -ne $media.media_error_hresult -or
                $null -ne $media.frame_error_hresult -or
                ($null -ne $media.media_error_code -and $media.media_error_code -ne 0)) {
                throw 'The local media state, duration, source continuity, or mute evidence is invalid.'
            }
            $beforeResume = @($appResult.snapshots | Where-Object {
                $_.event -eq 'uia_before:TogglePlayback' -and $_.media_state.paused -and
                $_.media_state.current_time_seconds -ge 15.5 -and $_.media_state.current_time_seconds -le 16.5
            })
            if ($beforeResume.Count -ne 1) { throw 'No unique real paused snapshot before the final UIA resume.' }
            $resumeStart = $beforeResume[0]
            $clockAdvance = [double]$media.current_time_seconds - [double]$resumeStart.media_state.current_time_seconds
            $newFrames = [long]$final.new_frames_presented - [long]$resumeStart.new_frames_presented
            if ($clockAdvance -lt 0.6 -or $newFrames -lt 8 -or
                $resumeStart.media_load_count -ne $final.media_load_count -or
                $media.current_time_seconds -ge 30) {
                throw 'Caption resume did not preserve the source and advance the actual MF clock with new frames.'
            }
            $intervals = @($final.captions.active_intervals_ms)
            if (-not $final.captions.enabled -or $final.captions.loading -or
                $final.captions.cue_count -ne 4 -or $final.captions.track_label -ne ('synthetic.' + $formatName) -or
                $final.captions.visible_text_bytes -ne [Text.Encoding]::UTF8.GetByteCount($finalText) -or
                $final.captions.visible_text_fingerprint -ne [CaptionSmokeNative]::Fingerprint($finalText) -or
                $intervals.Count -ne 1 -or $intervals[0].Count -ne 2 -or
                $intervals[0][0] -ne 15000 -or $intervals[0][1] -ne 30000 -or
                $uiaResult.final_caption.text -cne $finalText) {
                throw 'The final real media-clock interval and visible caption do not match the synthetic fixture.'
            }
            $scenario.steps = @($uiaResult.steps)
            $scenario.runtime = [ordered]@{
                native_ui = $appResult.native_ui; browser_engine = $appResult.browser_engine
                media_load_count = $final.media_load_count; muted = $final.media_muted
                duration_seconds = $media.duration_seconds
                clock_before_resume_seconds = $resumeStart.media_state.current_time_seconds
                clock_final_seconds = $media.current_time_seconds
                clock_advance_seconds = $clockAdvance; new_frames_after_resume = $newFrames
                paused_at_close = $media.paused; captions = $final.captions
                close_method = $uiaResult.close_method; capture_complete = $appResult.capture_complete
            }
            $scenario.capture = Capture-Metadata $capture
            $scenario.passed = $true
        } catch {
            $scenario.error = $_.Exception.Message
        } finally {
            foreach ($process in @($uia, $app)) {
                if ($null -ne $process) {
                    try {
                        $process.Refresh()
                        if (-not $process.HasExited) {
                            $process.Kill($true)
                            $process.WaitForExit(5000) | Out-Null
                        }
                    } catch [InvalidOperationException] {
                        # A normal exit may race HasExited/Kill. Keep writing
                        # the diagnostics when the process has already gone.
                        $process.Refresh()
                        if (-not $process.HasExited) {
                            $scenario.passed = $false
                            $scenario.error = 'Could not complete bounded process cleanup.'
                        }
                    }
                }
            }
            foreach ($pair in @(
                @($stdoutPath, $appStdout), @($stderrPath, $appStderr),
                @($uiaStdoutPath, $uiaStdout), @($uiaStderrPath, $uiaStderr)
            )) {
                if ($null -ne $pair[1]) {
                    if ($pair[1].Wait(5000)) {
                        [IO.File]::WriteAllText($pair[0], $pair[1].GetAwaiter().GetResult(), $utf8)
                    } else {
                        $scenario.passed = $false
                        $scenario.error = 'A redirected process stream did not close after bounded cleanup.'
                        [IO.File]::WriteAllText($pair[0], 'Output stream did not close after process cleanup.', $utf8)
                    }
                }
            }
            if ($null -ne $uia) { $uia.Dispose() }
            if ($null -ne $app) { $app.Dispose() }
            $deadline.Stop()
            $scenario.elapsed_ms = [Math]::Round($deadline.Elapsed.TotalMilliseconds, 3)
            $scenarios.Add($scenario)
            $summary.scenarios = @($scenarios.ToArray())
            Save-Json $summaryPath $summary
        }
    }
    $summary.passed = $scenarios.Count -eq 2 -and @($scenarios | Where-Object { -not $_.passed }).Count -eq 0
    $summary.original_gpu_captures = $scenarios.Count -eq 2 -and @($scenarios | Where-Object { $null -eq $_.capture }).Count -eq 0
    if (-not $summary.passed) { throw 'At least one mandatory VTT/SRT native caption scenario failed; inspect native-captions.json.' }
} catch {
    $summary.error = $_.Exception.Message
} finally {
    $summary.scenarios = @($scenarios.ToArray())
    Save-Json $summaryPath $summary
}
Get-Content -LiteralPath $summaryPath -Raw
if (-not $summary.passed) { exit 1 }
