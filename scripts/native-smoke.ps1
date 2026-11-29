param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output'
)
$ErrorActionPreference = 'Stop'
$expectedPostId = '6718335390845095173'
$executablePath = (Resolve-Path $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path $Output).Path
$report = Join-Path $outputPath 'native-tiktok.json'
$capture = Join-Path $outputPath 'native-tiktok.bmp'
$processReport = Join-Path $outputPath 'native-tiktok-process.json'
foreach ($path in @($report, $capture, $processReport)) {
    if (Test-Path $path) { Remove-Item -LiteralPath $path -Force }
}
$start = [System.Diagnostics.ProcessStartInfo]::new($executablePath)
$start.UseShellExecute = $false
foreach ($argument in @('--smoke-native', '--report', $report, '--screenshot', $capture, '--smoke-hold-ms', '5000')) {
    $start.ArgumentList.Add($argument)
}
$process = [System.Diagnostics.Process]::Start($start)
$deadline = [System.Diagnostics.Stopwatch]::StartNew()
$observed = $false
try {
    while (-not $process.HasExited -and $deadline.Elapsed.TotalSeconds -lt 130) {
        if (-not $observed -and (Test-Path $report)) {
            # A report is written only after actual decoded frames and >2s of
            # playback. Reading it may briefly race the small atomic-less write.
            $result = $null
            try { $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json } catch { }
            if ($result -and $result.passed) {
                $process.Refresh()
                $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)" |
                    Select-Object ProcessId, Name)
                $moduleNames = @($process.Modules | ForEach-Object { $_.ModuleName })
                $browserModules = @($moduleNames | Where-Object { $_ -match 'webview|chrome|chromium|msedge|electron' })
                @{
                    process_id = $process.Id
                    working_set_bytes = $process.WorkingSet64
                    peak_working_set_bytes = $process.PeakWorkingSet64
                    private_bytes = $process.PrivateMemorySize64
                    thread_count = $process.Threads.Count
                    child_processes = $children
                    browser_modules = $browserModules
                    single_observation = $true
                    account_features_verified = $false
                } | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 $processReport
                if ($children.Count -ne 0 -or $browserModules.Count -ne 0) {
                    throw 'Native playback unexpectedly created child processes or loaded a browser module.'
                }
                $observed = $true
            }
        }
        Start-Sleep -Milliseconds 100
        $process.Refresh()
    }
    if (-not $process.HasExited) { throw 'Native public playback timed out after 130 seconds.' }
    if ($process.ExitCode -ne 0) { throw "Native public playback exited with code $($process.ExitCode)." }
    if (-not (Test-Path $report)) { throw 'Native public playback produced no success report.' }
    $result = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
    if (-not $result.passed -or -not $result.native_https -or $result.browser_engine -or
        -not $result.native_ui -or $result.media_source_kind -notin @('disk_cache', 'progressive_stream') -or
        $result.video_frames_transferred -lt 8 -or $result.playback_seconds -le 2 -or
        $result.public_video_count -lt 1) {
        throw 'The report does not prove native HTTPS retrieval and real native video playback.'
    }
    if ($result.current_video_id -ne $expectedPostId -or $result.first_frame_video_id -ne $expectedPostId) {
        throw 'Native quality smoke did not play the requested public reference post.'
    }
    if ($result.first_frame_media_source_kind -notin @('disk_cache', 'progressive_stream') -or
        $result.first_frame_video_id -ne $result.current_video_id) {
        throw 'Initial startup observations are not bound to the played public post and its initial source type.'
    }
    if ($result.first_frame_media_source_kind -eq 'progressive_stream' -and
        ($null -eq $result.first_frame_downloaded_bytes -or $null -eq $result.first_frame_total_bytes -or
         $result.first_frame_downloaded_bytes -gt $result.first_frame_total_bytes)) {
        throw 'Progressive playback did not record a consistent first-frame byte observation.'
    }
    if ($result.quality_switch_available -isnot [bool] -or $result.quality_switch_verified -isnot [bool]) {
        throw 'Public playback did not report whether a real alternate encoding was available.'
    }
    if ($result.quality_switch_available) {
        if (-not $result.quality_switch_verified -or $result.quality_switch_status -ne 'verified' -or
            $result.quality_switch_new_frames -lt 8 -or
            -not $result.quality_switch_actual_source_in_selected_variant -or -not $result.quality_switch_source_url_changed -or
            $result.quality_switch_initial_post_id -ne $result.current_video_id -or
            $result.quality_switch_final_post_id -ne $result.current_video_id -or
            $result.quality_switch_decoder_width -le 0 -or $result.quality_switch_decoder_height -le 0) {
            throw 'Selecting a published alternate encoding did not produce a verified new source and frames.'
        }
        $expectedLoads = [long]$result.quality_switch_source_load_count_before + $(if ($result.quality_switch_fallback_used) { 2 } else { 1 })
        if ([long]$result.quality_switch_source_load_count_after -ne $expectedLoads) {
            throw 'Quality selection performed an unexpected number of source loads or fallback attempts.'
        }
        foreach ($name in @('quality_switch_seconds_before', 'quality_switch_resume_target',
                            'quality_switch_first_present_seconds', 'quality_switch_final_seconds')) {
            if ($null -eq $result.$name) { throw "Missing quality switch clock: $name." }
            $number = [double]$result.$name
            if ([double]::IsNaN($number) -or [double]::IsInfinity($number)) {
                throw "Invalid quality switch clock: $name."
            }
        }
        $before = [double]$result.quality_switch_seconds_before
        $target = [double]$result.quality_switch_resume_target
        $first = [double]$result.quality_switch_first_present_seconds
        $final = [double]$result.quality_switch_final_seconds
        if ($before -le 2 -or [Math]::Abs($target - $before) -gt 0.1 -or $first + 0.1 -lt $target -or
            $final -lt $target + 0.5 -or $final -lt $first + 0.25 -or
            [double]$result.playback_seconds + 0.02 -lt $final) {
            throw 'Changing quality reset the playback position or failed to continue the actual media clock.'
        }
        if ($null -ne $result.quality_switch_width -and $null -ne $result.quality_switch_height -and
            ($result.quality_switch_width -ne $result.quality_switch_decoder_width -or
             $result.quality_switch_height -ne $result.quality_switch_decoder_height)) {
            throw 'The decoded dimensions differ from the selected published encoding.'
        }
    } else {
        throw "The reference post did not expose two distinct published encodings: $($result.quality_switch_status)."
    }
    if (-not $observed -or -not (Test-Path $capture)) {
        throw 'Native process evidence or GPU frame capture is missing.'
    }
    Get-Content -LiteralPath $report
    Get-Content -LiteralPath $processReport
} finally {
    if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    $process.Dispose()
}
