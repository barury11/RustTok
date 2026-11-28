param(
    [Parameter(Mandatory = $true)]
    [ValidateRange(1, 2147483647)]
    [int]$ProcessId,
    [Parameter(Mandatory = $true)]
    [string]$Report
)

# Run with Windows PowerShell 5.1 in a separate process. The caller must enforce
# a five-second process timeout: one UIA provider call can outlive our retry
# budget. This script only reads UIA; it never invokes controls or changes focus.
# Source is intentionally ASCII so Windows PowerShell 5.1 reads it correctly
# without a UTF-8 BOM. Polish control names are constructed from Unicode values.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$watch = [System.Diagnostics.Stopwatch]::StartNew()
$result = [ordered]@{
    schema_version = 1
    passed = $false
    process_id = $ProcessId
    read_only = $true
    account_features_verified = $false
    attempts = 0
    elapsed_ms = 0
    root = $null
    native_control = $null
    browser_control = $null
    error = $null
}

function Read-ControlMetadata($Element) {
    $current = $Element.Current
    $bounds = $current.BoundingRectangle
    return [ordered]@{
        name = $current.Name
        automation_id = $current.AutomationId
        framework = $current.FrameworkId
        control_type = $current.ControlType.ProgrammaticName
        process_id = $current.ProcessId
        native_window_handle = $current.NativeWindowHandle
        enabled = $current.IsEnabled
        offscreen = $current.IsOffscreen
        bounds = [ordered]@{
            x = $bounds.X
            y = $bounds.Y
            width = $bounds.Width
            height = $bounds.Height
        }
    }
}

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
    Add-Type -AssemblyName WindowsBase

    # Exact names from the real diagnostic HTML and the native UIA provider.
    $browserButtonName = 'Sprawd' + [char]0x017A + ' interakcj' + [char]0x0119
    $nativeButtonName = 'Wr' + [char]0x00F3 + [char]0x0107 + ' do odtwarzacza lokalnego'
    $browserCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        $browserButtonName
    )
    $nativeCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty,
        $nativeButtonName
    )
    $uiaProcess = [System.Diagnostics.Process]::GetProcessById($ProcessId)
    $probeDeadline = $watch.ElapsedMilliseconds + 1500
    $nativeButton = $null
    $browserButton = $null
    $rootElement = $null

    # Chromium can create its accessibility tree on the first UIA request.
    # Retry that initial read briefly; do not interact with the page to force it.
    do {
        $result.attempts++
        $uiaProcess.Refresh()
        if ($uiaProcess.HasExited) {
            throw 'RustTok exited before the UIA tree could be read.'
        }
        $window = $uiaProcess.MainWindowHandle
        if ($window -ne [IntPtr]::Zero) {
            try {
                $rootElement = [System.Windows.Automation.AutomationElement]::FromHandle($window)
                if ($null -eq $rootElement) {
                    throw 'UIA returned no root for the RustTok window.'
                }
                $result.root = Read-ControlMetadata $rootElement
                if ($result.root.framework -ne 'RustTok') {
                    throw 'The window does not expose the custom RustTok UIA root.'
                }
                $nativeButton = $rootElement.FindFirst(
                    [System.Windows.Automation.TreeScope]::Descendants,
                    $nativeCondition
                )
                $browserButton = $rootElement.FindFirst(
                    [System.Windows.Automation.TreeScope]::Descendants,
                    $browserCondition
                )
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                $nativeButton = $null
                $browserButton = $null
            }
        }
        if ($null -ne $nativeButton -and $null -ne $browserButton) { break }
        if ($watch.ElapsedMilliseconds -ge $probeDeadline -or $result.attempts -ge 8) { break }
        Start-Sleep -Milliseconds 100
    } while ($true)

    if ($null -ne $nativeButton) {
        $result.native_control = Read-ControlMetadata $nativeButton
    }
    if ($null -ne $browserButton) {
        $result.browser_control = Read-ControlMetadata $browserButton
    }
    if ($null -eq $result.native_control) {
        throw 'The visible native return-to-player button is missing from the RustTok UIA tree.'
    }
    if ($null -eq $result.browser_control) {
        throw 'The diagnostic document button is missing beneath the custom RustTok UIA root.'
    }
    if ($result.native_control.framework -ne 'RustTok') {
        throw 'The native navigation button did not come from the RustTok provider.'
    }
    if ($result.browser_control.framework -eq 'RustTok') {
        throw 'The document button must come from the browser provider, not native chrome.'
    }
    foreach ($control in @($result.native_control, $result.browser_control)) {
        if ($control.control_type -ne 'ControlType.Button') {
            throw 'A required UIA control is not exposed as a button.'
        }
        if ($control.offscreen -or -not $control.enabled -or
            $control.bounds.width -le 0 -or $control.bounds.height -le 0) {
            throw 'A required UIA button is not visible, enabled, and laid out.'
        }
    }
    $result.passed = $true
} catch {
    $result.error = $_.Exception.Message
} finally {
    $watch.Stop()
    $result.elapsed_ms = [Math]::Round($watch.Elapsed.TotalMilliseconds, 3)
    $fullReport = [System.IO.Path]::GetFullPath($Report)
    [System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($fullReport)) | Out-Null
    $temporaryReport = $fullReport + '.tmp-' + $PID
    $encoding = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText($temporaryReport, ($result | ConvertTo-Json -Depth 6), $encoding)
    Move-Item -LiteralPath $temporaryReport -Destination $fullReport -Force
}

if (-not $result.passed) {
    Write-Output ('UIA browser tree probe failed: ' + $result.error)
    exit 1
}
Write-Output 'UIA browser tree probe passed: native navigation and browser document button are visible.'
exit 0
