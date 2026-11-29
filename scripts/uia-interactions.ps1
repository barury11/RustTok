param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [Parameter(Mandatory = $true)][ValidateSet('Controls', 'Thread')][string]$Mode,
    [Parameter(Mandatory = $true)][string]$Report
)

# Windows PowerShell 5.1 / STA. The parent also imposes a hard process timeout,
# since a provider call cannot be interrupted by this script's local deadline.
# All actions use actual UIA patterns; no private messages or handler calls.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$watch = [Diagnostics.Stopwatch]::StartNew()
$actions = [Collections.Generic.List[object]]::new()
$menuScans = [Collections.Generic.List[object]]::new()
$script:lastMenuScan = ''
$result = [ordered]@{
    schema_version = 1
    kind = 'native-uia-interactions'
    mode = $Mode.ToLowerInvariant()
    passed = $false
    process_id = $ProcessId
    method = 'UIAutomation patterns'
    account_actions_performed = $false
    close_method = $null
    quality = $null
    cache = $null
    thread = $null
    actions = @()
    menu_discovery = @()
    final_tree = @()
    elapsed_ms = 0
    error = $null
}
$script:root = $null
$script:process = $null
$closeRequested = $false
$postId = '6718335390845095173'
$parentId = '6718335906996502534'

function Read-Control($Element) {
    $current = $Element.Current
    $bounds = $current.BoundingRectangle
    [ordered]@{
        name = $current.Name
        automation_id = $current.AutomationId
        help_text = $current.HelpText
        process_id = $current.ProcessId
        framework = $current.FrameworkId
        control_type = $current.ControlType.ProgrammaticName
        enabled = $current.IsEnabled
        offscreen = $current.IsOffscreen
        x = $bounds.X
        y = $bounds.Y
        width = $bounds.Width
        height = $bounds.Height
    }
}

function Assert-Alive {
    if ($watch.Elapsed.TotalSeconds -ge 105) { throw 'UIA interaction deadline exceeded.' }
    $script:process.Refresh()
    if ($script:process.HasExited) { throw 'RustTok exited before the UIA sequence completed.' }
}

function Wait-Observation([scriptblock]$Probe, [string]$Description, [int]$Seconds = 15) {
    $until = $watch.Elapsed.TotalSeconds + $Seconds
    do {
        Assert-Alive
        try {
            $value = & $Probe
            if ($null -ne $value -and ($value -isnot [bool] -or $value)) { return $value }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            # Read-only lookup may race a replaced fragment. Actions are never retried.
        }
        if ($watch.Elapsed.TotalSeconds -ge $until) { break }
        Start-Sleep -Milliseconds 75
    } while ($true)
    throw ('UIA observation timed out: ' + $Description)
}

function Find-Control([string]$Id) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    $script:root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Wait-Control([string]$Id) {
    Wait-Observation { Find-Control $Id } ('control ' + $Id)
}

function Assert-Actionable($Element) {
    $data = Read-Control $Element
    if ($data.process_id -ne $ProcessId -or -not $data.enabled -or $data.offscreen -or
        $data.width -le 0 -or $data.height -le 0) {
        throw 'The target is not a visible, enabled control owned by RustTok.'
    }
    return $data
}

function Invoke-Control($Element) {
    $data = Assert-Actionable $Element
    $pattern = $null
    if ($Element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
        $operation = 'InvokePattern.Invoke'
        ([System.Windows.Automation.InvokePattern]$pattern).Invoke()
    } elseif ($data.control_type -eq 'ControlType.MenuItem' -and
        $Element.TryGetCurrentPattern([System.Windows.Automation.LegacyIAccessiblePattern]::Pattern, [ref]$pattern)) {
        $operation = 'LegacyIAccessiblePattern.DoDefaultAction'
        ([System.Windows.Automation.LegacyIAccessiblePattern]$pattern).DoDefaultAction()
    } else {
        throw ('No UIA invoke pattern for ' + $data.automation_id + ' / ' + $data.name)
    }
    $actions.Add([ordered]@{ operation = $operation; target = $data; elapsed_ms = $watch.ElapsedMilliseconds })
}

function Expand-Control($Element) {
    $data = Assert-Actionable $Element
    $pattern = $null
    if (-not $Element.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pattern)) {
        throw ('The native submenu exposes no UIA ExpandCollapse pattern: ' + $data.name)
    }
    ([System.Windows.Automation.ExpandCollapsePattern]$pattern).Expand()
    $actions.Add([ordered]@{ operation = 'ExpandCollapsePattern.Expand'; target = $data; elapsed_ms = $watch.ElapsedMilliseconds })
}

function Get-MenuItems {
    # A native #32768 popup need not be a direct child of the UIA desktop.
    # Discover its real HWND first, with read-only process/thread ownership
    # checks. Actual expansion and selection still use only UIA patterns.
    $nativeWindows = [RustTokMenuWindows]::Snapshot([uint32]$ProcessId, $script:process.MainWindowHandle)
    $popups = [Collections.Generic.List[object]]::new()
    $found = [Collections.Generic.List[object]]::new()
    $menuCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::MenuItem)
    foreach ($window in $nativeWindows) {
        if ($window.ClassName -ne '#32768' -or -not $window.Visible) { continue }
        $popup = [ordered]@{ hwnd = $window.Handle; root = $null; items = @(); error = $null }
        try {
            $element = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]::new($window.Handle))
            $popup.root = Read-Control $element
            $items = $element.FindAll([System.Windows.Automation.TreeScope]::Subtree, $menuCondition)
            if ($items.Count -gt 100) { throw 'The native settings menu is unexpectedly large.' }
            $metadata = [Collections.Generic.List[object]]::new()
            for ($index = 0; $index -lt $items.Count; $index++) {
                $metadata.Add((Read-Control $items[$index]))
                if (-not $items[$index].Current.IsOffscreen) { $found.Add($items[$index]) }
            }
            $popup.items = @($metadata.ToArray())
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            $popup.error = 'The popup was replaced during read-only discovery.'
        } catch {
            $popup.error = $_.Exception.Message
        }
        $popups.Add($popup)
    }
    $scan = [ordered]@{
        method = 'EnumWindows + EnumThreadWindows + UIA FromHandle'
        native_windows = @($nativeWindows)
        popups = @($popups.ToArray())
    }
    $signature = $scan | ConvertTo-Json -Depth 9 -Compress
    if ($signature -ne $script:lastMenuScan) {
        $script:lastMenuScan = $signature
        $scan['elapsed_ms'] = $watch.ElapsedMilliseconds
        # Keep the first observations and the latest state, including failure,
        # without logging every 75-ms lookup of an unchanged popup.
        if ($menuScans.Count -eq 16) { $menuScans.RemoveAt(15) }
        $menuScans.Add($scan)
    }
    $found.ToArray()
}

function Wait-Menu([string]$Name) {
    Wait-Observation {
        foreach ($item in @(Get-MenuItems)) {
            if ($item.Current.Name -eq $Name) { return $item }
        }
        return $null
    } ('native menu item ' + $Name)
}

function Read-Progress {
    $slider = Find-Control 'rusttok-11'
    if ($null -eq $slider) { return $null }
    $pattern = $slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
    $value = ([System.Windows.Automation.RangeValuePattern]$pattern).Current.Value
    if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0 -or $value -gt 100) {
        throw 'Invalid actual playback position in UIA.'
    }
    return [double]$value
}

function Read-Viewport {
    $elements = $script:root.FindAll([System.Windows.Automation.TreeScope]::Children,
        [System.Windows.Automation.Condition]::TrueCondition)
    if ($elements.Count -gt 500) { throw 'The visible UIA tree exceeded its bound.' }
    for ($index = 0; $index -lt $elements.Count; $index++) {
        $item = $elements[$index]
        $id = $item.Current.AutomationId
        if ($id -match '^rusttok-(\d+)$') {
            $number = [long]$Matches[1]
            if (($number -ge 3000003 -and $number -lt 3002051) -or
                ($number -ge 4000000 -and $number -le 4002047)) {
                Read-Control $item
            }
        }
    }
}

function Get-ReplyCount {
    if ($script:root.Current.HelpText -match 'Pobrano odpowiedzi: (\d+)\.') {
        return [int]$Matches[1]
    }
    return 0
}

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
    Add-Type -AssemblyName WindowsBase
    if ($Mode -eq 'Controls') {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public sealed class RustTokMenuWindow {
    public long Handle;
    public uint ProcessId;
    public uint ThreadId;
    public string ClassName;
    public bool Visible;
    public int Left, Top, Right, Bottom;
    public int EnumerationSources;
}

public static class RustTokMenuWindows {
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private delegate bool EnumProc(IntPtr hwnd, IntPtr parameter);
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumWindows(EnumProc callback, IntPtr parameter);
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool EnumThreadWindows(uint threadId, EnumProc callback, IntPtr parameter);
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint processId);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetClassNameW(IntPtr hwnd, StringBuilder name, int count);
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);

    public static RustTokMenuWindow[] Snapshot(uint processId, IntPtr owner) {
        uint ownerProcess;
        uint thread = GetWindowThreadProcessId(owner, out ownerProcess);
        if (thread == 0 || ownerProcess != processId)
            throw new InvalidOperationException("The native owner HWND no longer belongs to RustTok.");
        var handles = new Dictionary<IntPtr, int>();
        int source = 1;
        bool exceeded = false;
        EnumProc callback = delegate(IntPtr hwnd, IntPtr ignored) {
            uint candidate;
            GetWindowThreadProcessId(hwnd, out candidate);
            if (candidate != processId) return true;
            int prior;
            if (handles.TryGetValue(hwnd, out prior)) { handles[hwnd] = prior | source; return true; }
            if (handles.Count >= 32) { exceeded = true; return false; }
            handles.Add(hwnd, source);
            return true;
        };
        EnumWindows(callback, IntPtr.Zero);
        source = 2;
        EnumThreadWindows(thread, callback, IntPtr.Zero);
        GC.KeepAlive(callback);
        if (exceeded) throw new InvalidOperationException("The native window observation exceeded 32 owned windows.");
        var result = new List<RustTokMenuWindow>();
        foreach (var pair in handles) {
            uint candidate;
            uint candidateThread = GetWindowThreadProcessId(pair.Key, out candidate);
            if (candidateThread == 0 || candidate != processId) continue;
            var name = new StringBuilder(256);
            GetClassNameW(pair.Key, name, name.Capacity);
            Rect rect;
            GetWindowRect(pair.Key, out rect);
            result.Add(new RustTokMenuWindow {
                Handle = pair.Key.ToInt64(), ProcessId = candidate, ThreadId = candidateThread,
                ClassName = name.ToString(), Visible = IsWindowVisible(pair.Key),
                Left = rect.Left, Top = rect.Top, Right = rect.Right, Bottom = rect.Bottom,
                EnumerationSources = pair.Value
            });
        }
        return result.ToArray();
    }
}
'@
    }
    $script:process = [Diagnostics.Process]::GetProcessById($ProcessId)
    $script:root = Wait-Observation {
        $script:process.Refresh()
        if ($script:process.MainWindowHandle -eq [IntPtr]::Zero) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($script:process.MainWindowHandle)
        if ($candidate.Current.FrameworkId -eq 'RustTok') { return $candidate }
        return $null
    } 'RustTok native root' 30
    $initialProgress = Wait-Observation {
        $value = Read-Progress
        if ($null -ne $value -and $value -ge 4 -and $value -lt 80) { return $value }
        return $null
    } 'actual initial video playback' 60
    $result['initial_progress_percent'] = $initialProgress

    if ($Mode -eq 'Controls') {
        $settings = Wait-Control 'rusttok-124'
        $settingsBefore = Read-Control $settings
        $progressBefore = Read-Progress
        Invoke-Control $settings
        $qualityName = 'Jako' + [char]0x015b + [char]0x0107 + ' wideo'
        Expand-Control (Wait-Menu $qualityName)
        $dimensionPattern = '^\d+' + [char]0x00d7 + '\d+'
        $choices = @(Wait-Observation {
            $items = @(Get-MenuItems | Where-Object { $_.Current.Name -match $dimensionPattern })
            if ($items.Count -ge 2) { return $items }
            return $null
        } 'at least two published quality menu choices')
        $choiceNames = @($choices | ForEach-Object { $_.Current.Name })
        $selected = $choices[$choices.Count - 1]
        $selectedName = $selected.Current.Name
        Invoke-Control $selected
        Wait-Observation {
            $control = Find-Control 'rusttok-124'
            $value = Read-Progress
            $null -ne $control -and $control.Current.Name.Contains($selectedName) -and
                $null -ne $value -and $value + 1.5 -ge $progressBefore
        } 'selected encoding and restored position' 30 | Out-Null
        $afterSelect = Read-Progress
        $afterAdvance = Wait-Observation {
            $value = Read-Progress
            if ($null -ne $value -and $value -ge $afterSelect + 1) { return $value }
            return $null
        } 'advancing playback after menu selection' 10
        $result.quality = [ordered]@{
            menu_choices = $choiceNames
            selected_label = $selectedName
            settings_before = $settingsBefore.name
            settings_after = (Find-Control 'rusttok-124').Current.Name
            progress_before_percent = $progressBefore
            progress_after_select_percent = $afterSelect
            progress_after_advance_percent = $afterAdvance
            invoked_menu_choice = $true
        }

        $cacheRoot = Join-Path ([IO.Path]::GetTempPath()) ('RustTok-smoke-' + $ProcessId + '/cache')
        if (-not (Test-Path -LiteralPath $cacheRoot -PathType Container)) {
            throw 'The isolated smoke cache is missing.'
        }
        $sentinel = Join-Path $cacheRoot '0123456789abcdef.media'
        $foreign = Join-Path $cacheRoot 'uia-preserve.txt'
        $partial = Join-Path $cacheRoot 'rusttok-uia-sentinel.media.part'
        $payload = [Text.Encoding]::ASCII.GetBytes('synthetic disposable UIA cache sentinel')
        foreach ($path in @($sentinel, $foreign, $partial)) {
            $file = [IO.File]::Open($path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try { $file.Write($payload, 0, $payload.Length) } finally { $file.Dispose() }
        }
        $foreignHash = (Get-FileHash -LiteralPath $foreign -Algorithm SHA256).Hash
        $partialHash = (Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash
        $beforeClear = Read-Progress
        Invoke-Control (Wait-Control 'rusttok-124')
        $clearName = 'Wyczy' + [char]0x015b + [char]0x0107 + ' nieu' + [char]0x017c + 'ywany cache'
        Invoke-Control (Wait-Menu $clearName)
        $completedText = 'Usuni' + [char]0x0119 + 'to '
        Wait-Observation {
            -not (Test-Path -LiteralPath $sentinel) -and $script:root.Current.HelpText.Contains($completedText)
        } 'actual cache deletion and completion in the native UI' 30 | Out-Null
        if ((Get-FileHash -LiteralPath $foreign -Algorithm SHA256).Hash -ne $foreignHash -or
            (Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash -ne $partialHash) {
            throw 'Cache cleanup changed a foreign file or a partial spool sentinel.'
        }
        $afterClear = Wait-Observation {
            $value = Read-Progress
            if ($null -ne $value -and $value -ge $beforeClear + 1) { return $value }
            return $null
        } 'actual playback continuing after cleanup' 10
        $result.cache = [ordered]@{
            invoked_menu_action = $true
            synthetic_unused_file_removed = -not (Test-Path -LiteralPath $sentinel)
            foreign_file_unchanged = $true
            partial_file_unchanged = $true
            progress_before_percent = $beforeClear
            progress_after_percent = $afterClear
            completion_help_text = $script:root.Current.HelpText
        }
    } else {
        Invoke-Control (Wait-Control 'rusttok-106')
        Wait-Observation {
            $script:root.Current.HelpText -match 'Pobrano komentarze: [1-9]\d*\.'
        } 'real comments in the native panel' 30 | Out-Null
        Invoke-Control (Wait-Control 'rusttok-110')
        $targetIdentity = $postId + ':' + $parentId
        $parent = $null
        for ($scroll = 0; $scroll -lt 24; $scroll++) {
            Assert-Alive
            $parent = $script:root.FindFirst([System.Windows.Automation.TreeScope]::Children,
                [System.Windows.Automation.PropertyCondition]::new(
                    [System.Windows.Automation.AutomationElement]::HelpTextProperty, $targetIdentity))
            if ($null -ne $parent) { break }
            Invoke-Control (Wait-Control 'rusttok-110')
            Start-Sleep -Milliseconds 100
        }
        if ($null -eq $parent) { throw 'The observed public parent with a further reply page is not visible in comments.' }
        $beforeViewport = @(Read-Viewport | Sort-Object y)
        $beforeViewportJson = $beforeViewport | ConvertTo-Json -Depth 4 -Compress
        $parentMetadata = Read-Control $parent
        Invoke-Control $parent
        $back = Wait-Control 'rusttok-116'
        if ($back.Current.HelpText -ne $targetIdentity) { throw 'The reply panel opened a different parent.' }
        $firstCount = Wait-Observation {
            $count = Get-ReplyCount
            if ($count -gt 0 -and $null -ne (Find-Control 'rusttok-117')) { return $count }
            return $null
        } 'first reply page and actual More Replies control' 30
        $replyPrefix = [string][char]0x21b3 + ' @'
        $firstViewport = @()
        for ($scroll = 0; $scroll -lt 12; $scroll++) {
            $firstViewport = @(Read-Viewport | Sort-Object y)
            if (@($firstViewport | Where-Object { $_.name.StartsWith($replyPrefix) }).Count -gt 0) { break }
            Invoke-Control (Wait-Control 'rusttok-110')
            Start-Sleep -Milliseconds 100
        }
        if (@($firstViewport | Where-Object { $_.name.StartsWith($replyPrefix) }).Count -eq 0) {
            throw 'The reply panel did not expose any actual rendered reply author in UIA.'
        }
        $more = Wait-Control 'rusttok-117'
        if ($more.Current.HelpText -ne $targetIdentity) { throw 'More Replies is bound to a different thread.' }
        Invoke-Control $more
        $secondCount = Wait-Observation {
            $count = Get-ReplyCount
            if ($count -gt $firstCount) { return $count }
            return $null
        } 'additional actual replies for the same parent' 30
        $back = Wait-Control 'rusttok-116'
        if ($back.Current.HelpText -ne $targetIdentity) { throw 'Pagination changed the thread identity.' }
        Invoke-Control (Wait-Control 'rusttok-110')
        Invoke-Control $back
        Wait-Observation {
            $null -eq (Find-Control 'rusttok-116') -and
                ((@(Read-Viewport | Sort-Object y) | ConvertTo-Json -Depth 4 -Compress) -eq $beforeViewportJson)
        } 'exact comments viewport restored after returning' | Out-Null
        $result.thread = [ordered]@{
            video_id = $postId
            parent_id = $parentId
            opened_parent = $parentMetadata
            first_page_count = $firstCount
            second_page_total_count = $secondCount
            comments_viewport_before = $beforeViewport
            thread_viewport_first_page = $firstViewport
            comments_viewport_after = @(Read-Viewport | Sort-Object y)
            viewport_restored = $true
            pagination_invoked = $true
            back_invoked = $true
        }
    }
    $windowPattern = $null
    if (-not $script:root.TryGetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern, [ref]$windowPattern)) {
        throw 'The native root does not expose WindowPattern.Close.'
    }
    $result.final_tree = @(Read-Viewport | Sort-Object y)
    $closeRequested = $true
    ([System.Windows.Automation.WindowPattern]$windowPattern).Close()
    $result.close_method = 'WindowPattern.Close'
    $result.passed = $true
} catch {
    $result.error = $_.Exception.Message
    if ($null -ne $script:root) {
        try { $result.final_tree = @(Read-Viewport | Sort-Object y) } catch { }
        # Preserve the backend report after an interaction failure when the
        # normal close pattern is still usable. The interaction remains failed.
        if (-not $closeRequested) {
            try {
                $windowPattern = $null
                if ($script:root.TryGetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern, [ref]$windowPattern)) {
                    $closeRequested = $true
                    ([System.Windows.Automation.WindowPattern]$windowPattern).Close()
                    $result.close_method = 'WindowPattern.Close after failure'
                }
            } catch { }
        }
    }
} finally {
    $watch.Stop()
    $result.elapsed_ms = [Math]::Round($watch.Elapsed.TotalMilliseconds, 3)
    $result.actions = @($actions.ToArray())
    $result.menu_discovery = @($menuScans.ToArray())
    $fullReport = [IO.Path]::GetFullPath($Report)
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($fullReport)) | Out-Null
    $temporary = $fullReport + '.tmp-' + $PID
    [IO.File]::WriteAllText($temporary, ($result | ConvertTo-Json -Depth 12), [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $temporary -Destination $fullReport -Force
    if ($null -ne $script:process) { $script:process.Dispose() }
}
if (-not $result.passed) {
    Write-Output ('Native UIA sequence failed: ' + $result.error)
    exit 1
}
Write-Output ('Native UIA sequence passed: ' + $Mode)
exit 0
