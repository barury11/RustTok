param(
    [string]$Executable = './target/release/rusttok.exe',
    [string]$Output = './test-output',
    [ValidateSet('Controls', 'Thread')][string]$Mode = 'Controls'
)

# Run under PowerShell 7. The actual UIA client is a separate Windows
# PowerShell 5.1 STA process, with an independently enforced hard timeout.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$outputPath = (Resolve-Path -LiteralPath $Output).Path
$name = if ($Mode -eq 'Controls') { 'native-controls' } else { 'native-thread' }
$appReport = Join-Path $outputPath ($name + '-app.json')
$uiaReport = Join-Path $outputPath ($name + '-uia.json')
$summaryPath = Join-Path $outputPath ($name + '.json')
$capture = Join-Path $outputPath ($name + '.bmp')
$stderrPath = Join-Path $outputPath ($name + '-stderr.txt')
$helperStderrPath = Join-Path $outputPath ($name + '-uia-stderr.txt')
$helperPath = Join-Path $PSScriptRoot 'uia-interactions.ps1'
foreach ($path in @($appReport, $uiaReport, $summaryPath, $capture, $stderrPath, $helperStderrPath)) {
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
}
$result = [ordered]@{
    schema_version = 1
    kind = $name
    passed = $false
    process_id = $null
    mode = $Mode.ToLowerInvariant()
    real_uia_interactions = $false
    used_msaa_menu_fallback = $false
    menu_accessibility_apis = @()
    account_features_verified = $false
    public_post_id = '6718335390845095173'
    app_report = [IO.Path]::GetFileName($appReport)
    uia_report = [IO.Path]::GetFileName($uiaReport)
    capture = [IO.Path]::GetFileName($capture)
    quality_verified = $false
    cache_menu_verified = $false
    reply_panel_verified = $false
    reply_pagination_verified = $false
    viewport_restoration_verified = $false
    elapsed_ms = 0
    error = $null
}
$clock = [Diagnostics.Stopwatch]::StartNew()
$process = $null
$helper = $null
$appErrorRead = $null
$helperErrorRead = $null
$appOutputRead = $null
$helperOutputRead = $null
$helperStartedAt = 0L

function Require([bool]$Condition, [string]$Description) {
    if (-not $Condition) { throw $Description }
}

function Actual-Time($State) {
    $value = $State.media_state.current_time_seconds
    Require ($null -ne $value) 'An actual Media Foundation clock is missing.'
    $time = [double]$value
    Require (-not [double]::IsNaN($time) -and -not [double]::IsInfinity($time)) 'An actual media clock is invalid.'
    return $time
}

try {
    Require (Test-Path -LiteralPath $helperPath -PathType Leaf) 'The UIA helper is missing.'
    $start = [Diagnostics.ProcessStartInfo]::new($executablePath)
    $start.UseShellExecute = $false
    $start.RedirectStandardError = $true
    $start.RedirectStandardOutput = $true
    foreach ($argument in @('--smoke-interactive',
        'https://www.tiktok.com/@scout2015/video/6718335390845095173', '--report', $appReport,
        '--screenshot', $capture)) {
        $start.ArgumentList.Add($argument)
    }
    $process = [Diagnostics.Process]::Start($start)
    $result.process_id = $process.Id
    $appErrorRead = $process.StandardError.ReadToEndAsync()
    $appOutputRead = $process.StandardOutput.ReadToEndAsync()
    $powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
    $helperStart = [Diagnostics.ProcessStartInfo]::new($powershell)
    $helperStart.UseShellExecute = $false
    $helperStart.CreateNoWindow = $true
    $helperStart.RedirectStandardError = $true
    $helperStart.RedirectStandardOutput = $true
    foreach ($argument in @('-NoProfile', '-NonInteractive', '-STA', '-File', $helperPath,
        '-ProcessId', [string]$process.Id, '-Mode', $Mode, '-Report', $uiaReport)) {
        $helperStart.ArgumentList.Add($argument)
    }
    $helper = [Diagnostics.Process]::Start($helperStart)
    $helperStartedAt = $clock.ElapsedMilliseconds
    $helperErrorRead = $helper.StandardError.ReadToEndAsync()
    $helperOutputRead = $helper.StandardOutput.ReadToEndAsync()
    while (-not $process.HasExited -or -not $helper.HasExited) {
        if ($clock.ElapsedMilliseconds -ge 130000) { throw 'The complete UIA smoke exceeded 130 seconds.' }
        if (-not $helper.HasExited -and $clock.ElapsedMilliseconds - $helperStartedAt -ge 110000) {
            throw 'The UIA helper exceeded its 110-second hard deadline.'
        }
        if ($helper.HasExited -and $helper.ExitCode -ne 0) {
            throw ('The UIA interaction process failed with code ' + $helper.ExitCode + '; inspect its JSON and stderr.')
        }
        if ($process.HasExited -and $process.ExitCode -ne 0) {
            throw ('RustTok failed with code ' + $process.ExitCode + '; inspect the application JSON and stderr.')
        }
        Start-Sleep -Milliseconds 100
        $process.Refresh()
        $helper.Refresh()
    }
    Require ($process.ExitCode -eq 0 -and $helper.ExitCode -eq 0) 'The application or UIA client did not exit successfully.'
    Require ((Test-Path -LiteralPath $appReport) -and (Test-Path -LiteralPath $uiaReport)) 'The application or UIA report is missing.'
    $app = Get-Content -LiteralPath $appReport -Raw | ConvertFrom-Json
    $uia = Get-Content -LiteralPath $uiaReport -Raw | ConvertFrom-Json
    Require ($app.passed -eq $true -and $app.kind -eq 'native_interactive' -and
        $app.process_id -eq $process.Id -and -not $app.snapshots_truncated -and
        $app.capture_complete -and (Test-Path -LiteralPath $capture -PathType Leaf)) 'The application did not provide complete interaction and capture evidence.'
    $expectedMethod = if ($Mode -eq 'Controls' -and $uia.used_msaa_menu_fallback) {
        'UIAutomation + MSAA patterns'
    } else { 'UIAutomation patterns' }
    Require ($uia.passed -eq $true -and $uia.process_id -eq $process.Id -and
        $uia.method -eq $expectedMethod -and $uia.close_method -eq 'WindowPattern.Close' -and
        -not $uia.account_actions_performed -and $uia.mode -eq $Mode.ToLowerInvariant()) 'The external UIA sequence did not finish through actual native patterns.'
    $final = $app.final
    Require ($final.video_id -eq $result.public_post_id -and $final.active_source -and
        $final.media_state.has_video -and $final.media_state.paused -eq $false -and
        $final.media_state.seeking -eq $false -and $final.media_state.current_time_seconds -gt 0 -and
        $final.media_muted -eq $true -and $final.new_frames_presented -ge 8) 'The actual native source did not remain playing and muted at closure.'
    $result.real_uia_interactions = $true

    if ($Mode -eq 'Controls') {
        $menus = @($uia.actions | Where-Object {
            $_.target.control_type -in @('ControlType.MenuItem', 'ROLE_SYSTEM_MENUITEM')
        })
        Require ($menus.Count -eq 3 -and $uia.quality.invoked_menu_choice -and $uia.cache.invoked_menu_action) 'The quality submenu, encoding and cache menu action were not all exercised exactly once.'
        $msaaMenus = @($menus | Where-Object { $_.target.accessibility_api -eq 'MSAA' })
        Require ([bool]$uia.used_msaa_menu_fallback -eq ($msaaMenus.Count -gt 0)) 'The reported accessibility mechanism does not match the actual menu actions.'
        foreach ($action in $menus) {
            $control = $action.target
            Require ($control.process_id -eq $process.Id -and $control.enabled -and -not $control.offscreen -and
                $control.width -gt 0 -and $control.height -gt 0) 'A menu action did not target a visible, enabled item owned by RustTok.'
            if ($control.accessibility_api -eq 'MSAA') {
                Require ($action.operation -eq 'IAccessible.accDoDefaultAction' -and
                    $action.intent -in @('expand', 'invoke') -and $control.framework -eq 'MSAA' -and
                    $control.control_type -eq 'ROLE_SYSTEM_MENUITEM' -and $control.msaa_role -eq 12 -and
                    $control.native_hwnd -gt 0 -and $control.native_window_class -eq '#32768' -and
                    $control.msaa_object_id -eq -4 -and $control.msaa_child_id -ge 1 -and
                    $control.msaa_child_id -le 100 -and $control.msaa_target_child_id -in @(0, $control.msaa_child_id) -and
                    ($control.msaa_state -band 0x18001) -eq 0 -and $control.msaa_default_action -and
                    $control.fresh_identity_checked -and $control.fresh_ui_a_menu_item_count -eq 0 -and
                    $control.fresh_ui_a_root_type -eq 'ControlType.Pane' -and
                    $control.fallback_reason -eq 'UIA popup contains no MenuItem') 'An MSAA menu action lacks fresh, standard accessibility identity and fallback evidence.'
            } else {
                Require ($control.accessibility_api -eq 'UIA' -and $control.control_type -eq 'ControlType.MenuItem' -and
                    $action.operation -in @('ExpandCollapsePattern.Expand', 'InvokePattern.Invoke',
                        'LegacyIAccessiblePattern.DoDefaultAction')) 'The menu action used an unrecognized accessibility mechanism.'
            }
        }
        $qualityName = 'Jako' + [char]0x015b + [char]0x0107 + ' wideo'
        $clearName = 'Wyczy' + [char]0x015b + [char]0x0107 + ' nieu' + [char]0x017c + 'ywany cache'
        Require ($menus[0].intent -eq 'expand' -and $menus[0].target.name -eq $qualityName -and
            $menus[1].intent -eq 'invoke' -and $menus[1].target.name -eq $uia.quality.selected_label -and
            $menus[2].intent -eq 'invoke' -and $menus[2].target.name -eq $clearName) 'The actual menu actions did not target the expected submenu, selected encoding and cache command.'
        Require (@($uia.actions | Where-Object {
            $_.operation -eq 'InvokePattern.Invoke' -and $_.target.automation_id -eq 'rusttok-124' -and
                $_.target.process_id -eq $process.Id -and $_.target.framework -eq 'RustTok'
        }).Count -eq 2) 'The native Settings control was not invoked exactly twice through UIA.'
        $result.used_msaa_menu_fallback = $msaaMenus.Count -gt 0
        $result.menu_accessibility_apis = @($menus | ForEach-Object { $_.target.accessibility_api } | Sort-Object -Unique)
        $beforeSnapshots = @($app.snapshots | Where-Object { $_.event -eq 'uia_before:PlaybackSettings' })
        Require ($beforeSnapshots.Count -eq 2) 'Expected exactly two real settings invocations.'
        $before = $beforeSnapshots[0]
        Require ($before.selected_quality -eq 'auto' -and $before.video_id -eq $result.public_post_id) 'The first settings action did not start on Auto for the expected public post.'
        Require ($final.selected_quality -eq 'variant' -and $final.selected_source_in_variant -and
            $final.source_changed_from_initial -and $final.published_quality_count -ge 2 -and
            $final.quality_label -eq $uia.quality.selected_label) 'The actual source is not the encoding selected through the native menu.'
        $expectedLoads = [long]$before.media_load_count + $(if ($final.stream_fallback_used) { 2 } else { 1 })
        Require ([long]$final.media_load_count -eq $expectedLoads) 'Quality selection performed an unexpected number of source loads.'
        $firstFrames = @($app.snapshots | Where-Object {
            $_.event -eq 'first_frame_after_source_load' -and $_.media_load_count -eq $final.media_load_count
        })
        Require ($firstFrames.Count -eq 1) 'The selected source has no unique new-frame observation.'
        $first = $firstFrames[0]
        Require ($null -ne $first.resume_target_seconds) 'The selected source has no actual resume target.'
        $target = [double]$first.resume_target_seconds
        Require ([Math]::Abs($target - (Actual-Time $before)) -le 0.1 -and
            (Actual-Time $first) + 0.1 -ge $target -and
            (Actual-Time $final) -ge $target + 0.25 -and
            [long]$final.new_frames_presented - [long]$before.new_frames_presented -ge 8) 'Quality selection did not preserve position and produce advancing new frames.'
        Require ($final.decoder_width -gt 0 -and $final.decoder_height -gt 0 -and
            $final.selected_width -eq $final.decoder_width -and $final.selected_height -eq $final.decoder_height) 'The actual decoder dimensions differ from the selected published encoding.'
        Require ($uia.cache.synthetic_unused_file_removed -and $uia.cache.foreign_file_unchanged -and
            $uia.cache.partial_file_unchanged -and $final.active_cache_file_exists -and
            $final.cache_completion.status -eq 'finished' -and $final.cache_completion.complete -and
            $final.cache_completion.removed_media_files -ge 1 -and
            -not $final.cache_pending -and -not $final.cache_blocks_source_changes) 'The real cache menu action did not safely complete and release its source guard.'
        $result.quality_verified = $true
        $result.cache_menu_verified = $true
        $result['quality_label'] = $final.quality_label
        $result['quality_new_frames'] = [long]$final.new_frames_presented - [long]$before.new_frames_presented
        $result['quality_resume_target_seconds'] = $target
        $result['quality_first_present_seconds'] = Actual-Time $first
        $result['quality_final_seconds'] = Actual-Time $final
        $result['cache_completion'] = $final.cache_completion
    } else {
        $thread = $uia.thread
        Require ($thread.video_id -eq $result.public_post_id -and $thread.parent_id -eq '6718335906996502534' -and
            $thread.pagination_invoked -and $thread.back_invoked -and $thread.viewport_restored -and
            $thread.second_page_total_count -gt $thread.first_page_count) 'The actual UIA thread sequence did not paginate and restore the comments viewport.'
        $pages = @($app.snapshots | Where-Object {
            $null -ne $_.thread -and $_.thread.video_id -eq $result.public_post_id -and
            $_.thread.parent_id -eq $thread.parent_id -and $null -eq $_.thread.requested_cursor -and
            @($_.thread.reply_ids).Count -gt 0
        })
        Require ($pages.Count -ge 2) 'The native model did not record two completed reply pages.'
        $first = $pages[0].thread
        $last = $pages[$pages.Count - 1].thread
        $firstIds = @($first.reply_ids)
        $lastIds = @($last.reply_ids)
        $newIds = @($lastIds | Where-Object { $_ -notin $firstIds })
        Require ($firstIds.Count -eq $thread.first_page_count -and $lastIds.Count -eq $thread.second_page_total_count -and
            $newIds.Count -gt 0 -and @($lastIds | Sort-Object -Unique).Count -eq $lastIds.Count -and
            $null -ne $first.cursor -and $null -ne $last.cursor -and $first.cursor -ne $last.cursor) 'The UI counts do not correspond to actual new, deduplicated reply IDs and server cursor progression.'
        $opens = @($app.snapshots | Where-Object { $_.event -like 'uia_before:OpenReplies(*)' })
        Require ($opens.Count -eq 1 -and $opens[0].panel -eq 'Comments' -and $opens[0].detail_offset -gt 0 -and
            $final.panel -eq 'Comments' -and $null -eq $final.thread -and
            $final.detail_offset -eq $opens[0].detail_offset) 'Returning from the thread did not restore the same nonzero comments scroll position.'
        Require (@($app.snapshots | Where-Object { $_.event -eq 'uia_before:MoreReplies' }).Count -eq 1 -and
            @($app.snapshots | Where-Object { $_.event -eq 'uia_before:BackToComments' }).Count -eq 1) 'The UIA page and return controls were not each invoked exactly once.'
        $result.reply_panel_verified = $true
        $result.reply_pagination_verified = $true
        $result.viewport_restoration_verified = $true
        $result['reply_parent_id'] = $thread.parent_id
        $result['first_page_reply_count'] = $firstIds.Count
        $result['final_reply_count'] = $lastIds.Count
        $result['new_reply_ids'] = $newIds.Count
        $result['restored_detail_offset'] = $final.detail_offset
    }
    $result.passed = $true
} catch {
    $result.error = $_.Exception.Message
} finally {
    foreach ($child in @($helper, $process)) {
        if ($null -ne $child -and -not $child.HasExited) {
            # The UIA helper requests the normal Close pattern on an ordinary
            # failure too, so allow its final backend report to reach disk.
            if ($child -eq $process -and $null -ne $helper -and $helper.HasExited) {
                $child.WaitForExit(2000) | Out-Null
            }
            if ($child.HasExited) { continue }
            $child.Kill()
            $child.WaitForExit(5000) | Out-Null
        }
    }
    foreach ($pair in @(@($appErrorRead, $stderrPath), @($helperErrorRead, $helperStderrPath))) {
        if ($null -ne $pair[0] -and $pair[0].Wait(1000)) {
            [IO.File]::WriteAllText($pair[1], $pair[0].Result, [Text.UTF8Encoding]::new($false))
        }
    }
    foreach ($outputTask in @($appOutputRead, $helperOutputRead)) {
        if ($null -ne $outputTask -and $outputTask.Wait(1000) -and $outputTask.Result) {
            Write-Output $outputTask.Result
        }
    }
    foreach ($child in @($helper, $process)) { if ($null -ne $child) { $child.Dispose() } }
    $clock.Stop()
    $result.elapsed_ms = [Math]::Round($clock.Elapsed.TotalMilliseconds, 3)
    $temporary = $summaryPath + '.tmp-' + $PID
    [IO.File]::WriteAllText($temporary, ($result | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $temporary -Destination $summaryPath -Force
}
Get-Content -LiteralPath $summaryPath -Raw
if (-not $result.passed) { throw ($name + ' failed: ' + $result.error) }
