# The installer registers this task with a fixed action and no caller-supplied arguments.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidateSet('Register', 'Disable', 'Pause', 'Resume', 'Remove', 'Run', 'RegisterStartup', 'RemoveStartup')][string]$Action,
    [Parameter(Mandatory = $true)][string]$InstallDirectory
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$taskName = 'LTAC Update'
$startupTaskName = 'LTAC Startup'
$install = [IO.Path]::GetFullPath($InstallDirectory)
$desktop = Join-Path $install 'LTAC.exe'
$powershell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$scheduler = New-Object -ComObject 'Schedule.Service'
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')

function New-TaskDefinition {
    $definition = $scheduler.NewTask(0)
    $definition.Settings.DisallowStartIfOnBatteries = $false
    $definition.Settings.StopIfGoingOnBatteries = $false
    $definition
}

if ($Action -in @('RegisterStartup', 'RemoveStartup')) {
    if ($Action -eq 'RegisterStartup') {
        $users = 'S-1-5-4' # Interactive users, independent of who elevated the installer.
        $definition = New-TaskDefinition
        $definition.Principal.GroupId = $users
        $definition.Principal.RunLevel = 0 # Least privilege
        $definition.Settings.MultipleInstances = 0 # Each login session has its own tray.
        $definition.Settings.ExecutionTimeLimit = 'PT0S'
        $definition.Settings.Priority = 5 # Normal process priority
        $logon = $definition.Triggers.Create(9)
        $logon.Delay = 'PT0S'
        $exec = $definition.Actions.Create(0)
        $exec.Path = $desktop
        $exec.WorkingDirectory = $install
        $exec.Arguments = '--background'
        $null = $folder.RegisterTaskDefinition($startupTaskName, $definition, 6, $users, $null, 4, $null)
    } else {
        try { $folder.DeleteTask($startupTaskName, 0) }
        catch [IO.FileNotFoundException] { }
    }

    # A background update runs as SYSTEM. Its HKCU is not the signed-in user's hive.
    $hives = [Microsoft.Win32.Registry]::Users
    foreach ($sid in $hives.GetSubKeyNames() | Where-Object { $_ -match '^S-1-(5-21|12-1)(-\d+)+$' }) {
        $runKey = $hives.OpenSubKey("$sid\Software\Microsoft\Windows\CurrentVersion\Run", $true)
        if ($runKey) {
            try { $runKey.DeleteValue('LTAC', $false) }
            finally { $runKey.Dispose() }
        }
    }
    exit 0
}

if ($Action -eq 'Register') {
    $definition = New-TaskDefinition
    $definition.Principal.UserId = 'SYSTEM'
    $definition.Principal.LogonType = 5 # Service account
    $definition.Settings.StartWhenAvailable = $true
    $definition.Settings.MultipleInstances = 2 # Ignore another request while running
    $definition.Settings.ExecutionTimeLimit = 'PT10M'
    $boot = $definition.Triggers.Create(8)
    $boot.Delay = 'PT1M'
    $periodic = $definition.Triggers.Create(1)
    $periodic.StartBoundary = (Get-Date).AddMinutes(1).ToString('s')
    $periodic.Repetition.Interval = 'PT6H'
    $exec = $definition.Actions.Create(0)
    $exec.Path = $powershell
    $exec.WorkingDirectory = $install
    $script = Join-Path $install 'Update-LTAC.ps1'
    $exec.Arguments = "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$script`" -Action Run -InstallDirectory `"$install`""
    # Local interactive users can read and run the fixed task.
    $acl = 'D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGX;;;IU)'
    $null = $folder.RegisterTaskDefinition($taskName, $definition, 6, 'SYSTEM', $null, 5, $acl)
    exit 0
}

if ($Action -in @('Disable', 'Pause', 'Resume', 'Remove')) {
    $task = $null
    try { $task = $folder.GetTask($taskName) }
    catch [IO.FileNotFoundException] { }
    if ($Action -eq 'Resume') {
        if ($task) { $task.Enabled = $true }
        exit 0
    }
    $wasEnabled = $task -and $task.Enabled
    if ($task) {
        try {
            $task.Enabled = $false
            $deadline = (Get-Date).AddMinutes(10)
            while ($task.GetInstances(0).Count -gt 0) {
                if ((Get-Date) -ge $deadline) { throw 'The active LTAC update did not finish.' }
                Start-Sleep -Milliseconds 500
            }
            if ($Action -eq 'Remove') { $folder.DeleteTask($taskName, 0) }
        } catch {
            if ($wasEnabled) { $task.Enabled = $true }
            throw
        }
    }
    # Tell setup whether rollback should restore this task.
    if ($Action -eq 'Pause' -and -not $wasEnabled) { exit 2 }
    exit 0
}

if (-not [Security.Principal.WindowsIdentity]::GetCurrent().IsSystem) { throw 'The update task must run as SYSTEM.' }
$registry = 'HKLM:\Software\LTAC\LTAC'
if ((Get-Item -LiteralPath $registry).GetValue('') -ne $install) { throw 'LTAC installation directory changed.' }
$run = [Guid]::NewGuid().ToString('N')
$staged = Join-Path $install "update-$run.exe"

function Set-UpdateStatus([string]$Phase) {
    Set-ItemProperty -LiteralPath $registry -Name UpdateStatus -Value "${run}:$Phase"
}

function Restart-Desktop($Session, [bool]$Updated) {
    $restartName = "LTAC Restart $run-$($Session.Id)"
    $definition = New-TaskDefinition
    $definition.Principal.UserId = $Session.Sid
    $definition.Principal.LogonType = 3 # Interactive token
    $definition.Settings.ExecutionTimeLimit = 'PT0S'
    $exec = $definition.Actions.Create(0)
    $exec.Path = $powershell
    $exec.WorkingDirectory = $install
    $arguments = if ($Updated) { "'--background', '--updated'" } else { "'--background'" }
    $quotedDesktop = $desktop.Replace("'", "''")
    $command = "Start-Process -FilePath '$quotedDesktop' -ArgumentList $arguments"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    $exec.Arguments = "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand $encoded"
    $task = $folder.RegisterTaskDefinition($restartName, $definition, 2, $Session.Sid, $null, 3, $null)
    try {
        $null = $task.RunEx($null, 4, $Session.Id, $null) # Run in the original session
        $deadline = (Get-Date).AddSeconds(10)
        while ($task.GetInstances(0).Count -gt 0 -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 100
        }
    } finally {
        $folder.DeleteTask($restartName, 0)
    }
}

try {
    Set-UpdateStatus 'checking'
    $check = Start-Process -FilePath $desktop -ArgumentList "--stage-update `"$staged`" $run" -WindowStyle Hidden -Wait -PassThru
    if ($check.ExitCode -eq 2) {
        Set-UpdateStatus 'latest'
        exit 0
    }
    if ($check.ExitCode -ne 0) { throw 'Could not download and verify the LTAC release.' }
    $sessions = @{}
    $processes = @(Get-CimInstance Win32_Process -Filter "Name='LTAC.exe'" | Where-Object {
        $_.ExecutablePath -eq $desktop -and $_.SessionId -ne 0
    })
    foreach ($process in $processes) {
        if ($sessions.ContainsKey($process.SessionId)) { continue }
        $owner = Invoke-CimMethod -InputObject $process -MethodName GetOwnerSid -ErrorAction SilentlyContinue
        if ($owner -and $owner.ReturnValue -eq 0) {
            $sessions[$process.SessionId] = @{ Sid = $owner.Sid; Id = $process.SessionId }
        }
    }
    $installed = $false
    try {
        Set-UpdateStatus 'installing'
        # Give the tray time to close its settings process and restore any temporary wallpaper.
        $deadline = (Get-Date).AddSeconds(8)
        $ids = @($processes | ForEach-Object { $_.ProcessId })
        while ($ids.Count -gt 0 -and (Get-Process -Id $ids -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 200
        }
        $setup = Start-Process -FilePath $staged -ArgumentList '/S /LTAC-AUTOUPDATE' -WindowStyle Hidden -Wait -PassThru
        if ($setup.ExitCode -ne 0) { throw "LTAC setup exited with $($setup.ExitCode)." }
        $installed = $true
    } finally {
        Set-UpdateStatus 'restarting'
        foreach ($session in $sessions.Values) {
            try { Restart-Desktop $session $installed }
            catch { Write-Warning "Could not restart LTAC in session $($session.Id): $_" }
        }
    }
    Set-UpdateStatus 'installed'
} catch {
    Set-UpdateStatus 'failed'
    throw
} finally {
    Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
}
