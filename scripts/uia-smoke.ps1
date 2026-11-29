param(
    [Parameter(Mandatory = $true)]
    [ValidateRange(1, 2147483647)]
    [int]$ProcessId,
    [Parameter(Mandatory = $true)]
    [string]$Report
)

# Windows PowerShell 5.1. The caller enforces a five-second process timeout
# because a single provider/COM call cannot be interrupted by a local deadline.
# This ASCII script only reads UIA. No Invoke, SetFocus or account action occurs.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$watch = [System.Diagnostics.Stopwatch]::StartNew()
$result = [ordered]@{
    schema_version = 2
    kind = 'native-ui-automation'
    passed = $false
    process_id = $ProcessId
    read_only = $true
    account_features_verified = $false
    attempts = 0
    elapsed_ms = 0
    root = $null
    controls = @()
    descendant_count = 0
    browser_provider_count = 0
    error = $null
}

function Read-ControlMetadata($Element) {
    $current = $Element.Current
    $bounds = $current.BoundingRectangle
    return [ordered]@{
        name = $current.Name
        automation_id = $current.AutomationId
        framework = $current.FrameworkId
        class_name = $current.ClassName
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
    # Exact, ASCII names supplied by our native accessibility provider.
    $requiredNames = @('Odkrywaj filmy', 'Biblioteka', 'Importuj link')
    $uiaProcess = [System.Diagnostics.Process]::GetProcessById($ProcessId)
    $probeDeadline = $watch.ElapsedMilliseconds + 1500
    $rootElement = $null
    do {
        $result.attempts++
        $result.controls = @()
        $uiaProcess.Refresh()
        if ($uiaProcess.HasExited) { throw 'RustTok exited before its UIA tree was read.' }
        $window = $uiaProcess.MainWindowHandle
        if ($window -ne [IntPtr]::Zero) {
            try {
                $rootElement = [System.Windows.Automation.AutomationElement]::FromHandle($window)
                if ($null -eq $rootElement) { throw 'UIA returned no root for RustTok.' }
                $result.root = Read-ControlMetadata $rootElement
                if ($result.root.framework -ne 'RustTok') {
                    throw 'The application does not expose the custom RustTok UIA root.'
                }
                foreach ($name in $requiredNames) {
                    $condition = [System.Windows.Automation.PropertyCondition]::new(
                        [System.Windows.Automation.AutomationElement]::NameProperty,
                        $name
                    )
                    $control = $rootElement.FindFirst(
                        [System.Windows.Automation.TreeScope]::Descendants,
                        $condition
                    )
                    if ($null -ne $control) {
                        $result.controls += Read-ControlMetadata $control
                    }
                }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                $result.controls = @()
            }
        }
        if ($result.controls.Count -eq $requiredNames.Count) { break }
        if ($watch.ElapsedMilliseconds -ge $probeDeadline -or $result.attempts -ge 8) { break }
        Start-Sleep -Milliseconds 100
    } while ($true)
    if ($result.controls.Count -ne $requiredNames.Count) {
        throw 'The native Discover, Library or Import Link button is missing from UIA.'
    }
    foreach ($control in $result.controls) {
        if ($control.framework -ne 'RustTok' -or $control.control_type -ne 'ControlType.Button') {
            throw 'A required control is not a button supplied by the RustTok provider.'
        }
        if ($control.offscreen -or -not $control.enabled -or
            $control.bounds.width -le 0 -or $control.bounds.height -le 0) {
            throw 'A required native button is not visible, enabled and laid out.'
        }
    }
    $descendants = $rootElement.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    )
    $result.descendant_count = $descendants.Count
    if ($descendants.Count -gt 500) { throw 'The native idle UI exposes an unexpectedly large UIA tree.' }
    for ($index = 0; $index -lt $descendants.Count; $index++) {
        $current = $descendants[$index].Current
        if ($current.FrameworkId -match '(?i)Chrome|WebView|MicrosoftEdge' -or
            $current.ClassName -match '(?i)Chrome_|WebView') {
            $result.browser_provider_count++
        }
    }
    if ($result.browser_provider_count -ne 0) {
        throw 'An embedded browser provider was found in the native UI tree.'
    }
    $uiaProcess.Refresh()
    if ($uiaProcess.HasExited) { throw 'RustTok exited before UIA verification completed.' }
    $result.passed = $true
} catch {
    $result.error = $_.Exception.Message
} finally {
    $watch.Stop()
    $result.elapsed_ms = [Math]::Round($watch.Elapsed.TotalMilliseconds, 3)
    $fullReport = [System.IO.Path]::GetFullPath($Report)
    [System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($fullReport)) | Out-Null
    $temporaryReport = $fullReport + '.tmp-' + $PID
    [System.IO.File]::WriteAllText(
        $temporaryReport,
        ($result | ConvertTo-Json -Depth 6),
        [System.Text.UTF8Encoding]::new($false)
    )
    Move-Item -LiteralPath $temporaryReport -Destination $fullReport -Force
}
if (-not $result.passed) {
    Write-Output ('Native UIA probe failed: ' + $result.error)
    exit 1
}
Write-Output 'Native UIA probe passed: custom controls are visible and no browser provider was found.'
exit 0
