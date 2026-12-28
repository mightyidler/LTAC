# Hosted CI only: exercise the actual NSIS installer on a machine with no TVs.
[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$Installer)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Run this installation lifecycle test only on the disposable GitHub Actions runner.' }
if (Get-Service LTACPower -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing LTAC service.' }
if (Get-ScheduledTask -TaskName 'LTAC Update' -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing LTAC update task.' }
if (Get-ScheduledTask -TaskName 'LTAC Startup' -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing LTAC startup task.' }
$data = Join-Path $env:ProgramData 'LTAC\Service'
$userData = Join-Path $env:LOCALAPPDATA 'LTAC'
if ((Test-Path (Join-Path $data 'config.json')) -or (Test-Path (Join-Path $data 'devices.json')) -or (Test-Path (Join-Path $userData 'config.json'))) { throw 'Refusing to test on a configured machine.' }
$install = Join-Path $env:ProgramFiles 'LTAC'
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
$legacyRun = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
function Run-Installer([string]$Path, [string]$Arguments) {
    $process = Start-Process -FilePath $Path -ArgumentList $Arguments -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(120000)) { throw "Installer timed out: $Path" }
    if ($process.ExitCode -ne 0) {
        $installationLog = Join-Path $data 'installation.log'
        if (Test-Path -LiteralPath $installationLog) {
            Get-Content -LiteralPath $installationLog -Tail 25 | Write-Output
        }
        throw "Installer exited with $($process.ExitCode): $Path"
    }
}
for ($attempt = 1; $attempt -le 2; $attempt++) {
    if (-not (Test-Path -LiteralPath $legacyRun)) { $null = New-Item -Path $legacyRun -Force }
    Set-ItemProperty -LiteralPath $legacyRun -Name LTAC -Value '"C:\Old Build\LTAC.exe" --background'
    if ($attempt -eq 2 -and $app.HasExited) { throw 'Expected a live desktop before upgrade.' }
    Run-Installer $installerPath '/S'
    if ($attempt -eq 2 -and -not $app.WaitForExit(5000)) { throw 'Setup left the previous desktop running.' }
    $service = Get-Service LTACPower
    if ($service.Status -ne 'Running') { throw 'Installed service is not running.' }
    if ($service.DisplayName -cne 'LTAC') { throw 'Installed service display name must be LTAC.' }
    $updateTask = Get-ScheduledTask -TaskName 'LTAC Update'
    if ($updateTask.State -eq 'Disabled' -or $updateTask.Principal.LogonType -ne 'ServiceAccount' -or
        $updateTask.Principal.UserId -notin @('SYSTEM', 'NT AUTHORITY\SYSTEM', 'S-1-5-18')) {
        throw 'The automatic update task must be enabled and run as SYSTEM.'
    }
    if ($updateTask.Settings.MultipleInstances -ne 'IgnoreNew' -or
        $updateTask.Triggers.Repetition.Interval -notcontains 'PT6H' -or
        $updateTask.Triggers.CimClass.CimClassName -notcontains 'MSFT_TaskBootTrigger') {
        throw 'The update task must check on boot and every six hours without overlapping.'
    }
    # Do not contact the live update endpoint during the installer lifecycle test.
    Disable-ScheduledTask -InputObject $updateTask | Out-Null
    $appPath = Join-Path $install 'LTAC.exe'
    $startupTask = Get-ScheduledTask -TaskName 'LTAC Startup'
    if ($startupTask.State -eq 'Disabled' -or $startupTask.Principal.LogonType -ne 'Group' -or
        $startupTask.Principal.RunLevel -ne 'Limited' -or
        $startupTask.Triggers.CimClass.CimClassName -ne 'MSFT_TaskLogonTrigger' -or
        $startupTask.Triggers.Delay -notin @($null, '', 'PT0S') -or $startupTask.Triggers.UserId -or
        $startupTask.Settings.DisallowStartIfOnBatteries -or $startupTask.Settings.StopIfGoingOnBatteries -or
        $startupTask.Settings.ExecutionTimeLimit -ne 'PT0S' -or
        $startupTask.Actions.Execute -ne $appPath -or $startupTask.Actions.Arguments -ne '--background') {
        throw 'The installed desktop must start in the interactive session at logon without a delay.'
    }
    if ((Get-Item -LiteralPath $legacyRun).GetValue('LTAC')) {
        throw 'Installation left the legacy desktop Run entry behind.'
    }
    $appVersion = (Get-Item -LiteralPath $appPath).VersionInfo
    if ($appVersion.ProductName -cne 'LTAC' -or $appVersion.FileDescription -cne 'LTAC' -or $appVersion.CompanyName -cne 'LTAC') { throw 'Desktop executable metadata must use LTAC.' }
    if (Test-Path -LiteralPath (Join-Path $install 'ltac-desktop.exe')) { throw 'Install left the old desktop executable behind.' }
    $configuration = Start-Process -FilePath (Join-Path $install 'ltac-service.exe') -ArgumentList '--configure-service' -WindowStyle Hidden -Wait -PassThru
    if ($configuration.ExitCode -ne 0) { throw 'Preshutdown API configuration/readback failed.' }
    $log = Get-Content (Join-Path $data 'installation.log') -Raw
    if (($log -split 'Service is running; preshutdown timeout verified').Count - 1 -ne $attempt) { throw 'The installer did not finish its service setup.' }
    if (Test-Path (Join-Path $data 'devices.json')) {
        $devices = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText((Join-Path $data 'devices.json')))
        if ($devices.Count -ne 0) { throw 'The isolated test unexpectedly contains a TV.' }
    }
    Write-Output "NSIS installation ${attempt}: service running and preshutdown readback passed."
    if ($attempt -eq 1) {
        $app = Start-Process -FilePath $appPath -WindowStyle Hidden -PassThru
        try {
            if ($app.ProcessName -cne 'LTAC') { throw 'Desktop process name must be LTAC.' }
            $deadline = (Get-Date).AddSeconds(25)
            $discovered = $false
            while ((Get-Date) -lt $deadline) {
                $journal = Join-Path $userData 'events.jsonl'
                if ((Test-Path $journal) -and (Get-Content $journal -Raw) -match 'desktop_discovery_finished') { $discovered = $true; break }
                if ($app.HasExited) { throw 'Desktop exited before completing first-run discovery.' }
                Start-Sleep -Milliseconds 200
            }
            if (-not $discovered) { throw 'First-run desktop discovery did not complete; inspect the startup operation lock.' }
            Write-Output 'Installed desktop: first-run discovery completed without pairing or TV power commands.'
        } catch {
            if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
            throw
        }
    }
}
Run-Installer (Join-Path $install 'uninstall.exe') '/S'
$deadline = (Get-Date).AddSeconds(10)
while ((Get-Service LTACPower -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
if (Get-Service LTACPower -ErrorAction SilentlyContinue) { throw 'Uninstall left the service registered.' }
if (Get-ScheduledTask -TaskName 'LTAC Update' -ErrorAction SilentlyContinue) { throw 'Uninstall left the update task registered.' }
if (Get-ScheduledTask -TaskName 'LTAC Startup' -ErrorAction SilentlyContinue) { throw 'Uninstall left the startup task registered.' }
Write-Output 'NSIS uninstall: service removed successfully.'
