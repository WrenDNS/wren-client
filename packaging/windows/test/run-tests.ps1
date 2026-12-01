# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Install tests of the Wren MSI, run on GitHub's hosted Windows runner (design sections 7.1, 11.3
  check 7 and 11.4). The runner is a throwaway elevated machine. Never run this on a computer of
  a person.

.DESCRIPTION
  Installs version A, checks the installed state, makes a throwaway standard local account for the
  attempts that must fail for a standard user, upgrades A to B with a tray started beforehand,
  repairs as the administrator and as the standard user, tries a downgrade, uninstalls, and checks
  that nothing is left. Every check prints PASS or FAIL with its detail. The exit code is 1 when a
  check fails.

  The MSIs and the program files come from the build. The expected values (version strings, the
  publisher) are given as parameters; nothing here has a default that names a person or company.

.PARAMETER MsiA
  The MSI of the lower version (A).

.PARAMETER MsiB
  The MSI of the higher version (B).

.PARAMETER ProgramSha256
  The SHA-256 of wren.exe as the build made it. The installed program must match it.

.PARAMETER Manufacturer
  The publisher the build was given (for the uninstall entry check).

.PARAMETER VersionA
  The version of MsiA (for the uninstall entry check).

.PARAMETER VersionB
  The version of MsiB.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$MsiA,
    [Parameter(Mandatory = $true)][string]$MsiB,
    [Parameter(Mandatory = $true)][string]$ProgramSha256,
    [Parameter(Mandatory = $true)][string]$Manufacturer,
    [Parameter(Mandatory = $true)][string]$VersionA,
    [Parameter(Mandatory = $true)][string]$VersionB
)

$ErrorActionPreference = 'Continue'
$ProgramDir = Join-Path $env:ProgramFiles 'Wren'
$Program = Join-Path $ProgramDir 'wren.exe'
$License = Join-Path $ProgramDir 'LICENSE'
$ShortcutPath = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Wren.lnk'
$TaskPath = '\Wren\'
$TaskName = 'Tray'
$AppId = 'Wren.Client'
$Work = Join-Path $env:RUNNER_TEMP 'wren-install-tests'
New-Item -ItemType Directory -Path $Work -Force | Out-Null
$script:Results = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [bool]$Pass, [string]$Detail) {
    $script:Results.Add([pscustomobject]@{ Name = $Name; Pass = $Pass; Detail = $Detail }) | Out-Null
    $tag = if ($Pass) { 'PASS' } else { 'FAIL' }
    Write-Output ("{0} {1}: {2}" -f $tag, $Name, $Detail)
}

# Every wait for an outside process has a limit: a process that waits for an answer nobody gives
# (for example an elevation prompt) must fail the check, not hold the job until its timeout.
$WaitLimitSeconds = 300

# Starts a program with its input and output in files of the test folder, never in this step's
# handles. Returns the process.
function Start-Outside([string]$FilePath, [string[]]$Arguments, [string]$Name) {
    $in = Join-Path $Work ($Name + '-in.txt')
    if (-not (Test-Path -LiteralPath $in)) { '' | Set-Content -LiteralPath $in -Encoding ASCII }
    $out = Join-Path $Work ($Name + '-out.txt')
    $err = Join-Path $Work ($Name + '-err.txt')
    return Start-Process -FilePath $FilePath -ArgumentList $Arguments -PassThru -WindowStyle Hidden `
        -RedirectStandardInput $in -RedirectStandardOutput $out -RedirectStandardError $err
}

function Wait-Limited($Process) {
    if ($Process.WaitForExit($WaitLimitSeconds * 1000)) { return $true }
    try { $Process.Kill() } catch { }
    return $false
}

function Invoke-Msiexec([string[]]$Arguments, [string]$LogName) {
    $log = Join-Path $Work $LogName
    $all = @($Arguments) + @('/qn', '/norestart', '/l*v', $log)
    # Every started process gets its own files for input and output: a child that inherits this
    # step's handles keeps the step from ever ending on the runner.
    $process = Start-Outside 'msiexec.exe' $all ('msiexec-' + [System.IO.Path]::GetFileNameWithoutExtension($LogName))
    if (-not (Wait-Limited $process)) {
        Write-Host "   msiexec $($Arguments -join ' ') did not end within $WaitLimitSeconds seconds; killed"
        return [pscustomobject]@{ Code = -1; Log = $log }
    }
    if ($process.ExitCode -ne 0 -and (Test-Path -LiteralPath $log)) {
        # The lines that say which action failed and why (the Wren actions log their own steps).
        Write-Host "   msiexec $($Arguments -join ' ') exit $($process.ExitCode); log lines:"
        Get-Content -LiteralPath $log | Select-String -Pattern 'Wren|Return value|1603|1605|1638|Error|error' |
            Select-Object -First 60 | ForEach-Object { Write-Host ("   " + $_.Line) } | Out-Null
    }
    return [pscustomobject]@{ Code = $process.ExitCode; Log = $log }
}

function Get-ProductCode([string]$MsiPath) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($MsiPath, 0))
    $view = $db.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $db, @("SELECT Value FROM Property WHERE Property='ProductCode'"))
    $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null) | Out-Null
    $record = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
    return $record.GetType().InvokeMember('StringData', 'GetProperty', $null, $record, @(1))
}

function Get-MsiRows([string]$MsiPath, [string]$Query, [int]$Columns) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($MsiPath, 0))
    $view = $db.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $db, @($Query))
    $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null) | Out-Null
    $rows = New-Object System.Collections.Generic.List[object]
    while ($true) {
        $record = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null)
        if ($null -eq $record) { break }
        $values = @()
        for ($i = 1; $i -le $Columns; $i++) {
            $values += $record.GetType().InvokeMember('StringData', 'GetProperty', $null, $record, @($i))
        }
        $rows.Add($values) | Out-Null
    }
    return , $rows
}

# The rights a standard user has on a file or folder: the union of the allow rules whose
# identity is one of the groups every standard user is in.
$WriteMask = 0x2 -bor 0x4 -bor 0x100 -bor 0x200 -bor 0x10000 -bor 0x40000 -bor 0x80000
function Get-UsersWriteRights([string]$Path) {
    $acl = Get-Acl -LiteralPath $Path
    $mask = 0
    $names = @()
    foreach ($rule in $acl.Access) {
        if ($rule.AccessControlType -ne 'Allow') { continue }
        $id = $rule.IdentityReference.Value
        if ($id -in @('BUILTIN\Users', 'NT AUTHORITY\Authenticated Users', 'Everyone', 'NT AUTHORITY\INTERACTIVE')) {
            $mask = $mask -bor [int]$rule.FileSystemRights
            $names += $id
        }
    }
    return [pscustomobject]@{ Mask = $mask; Who = ($names | Sort-Object -Unique) -join ','; Owner = $acl.Owner }
}

function Invoke-AsStandardUser([string]$Script, [string]$Name) {
    # Runs a script as the throwaway standard account. The script only tries things; it writes
    # its lines to a file the administrator reads afterwards.
    $file = Join-Path $Work ($Name + '.ps1')
    $out = Join-Path $Work ($Name + '-out.txt')
    $Script | Set-Content -LiteralPath $file -Encoding UTF8
    # The logon as the standard account is made by a detached wrapper, so that a logon which does not
    # return cannot hold this script. The wrapper writes its exit code to a file.
    $wrapper = Join-Path $Work ($Name + '-wrapper.ps1')
    $result = Join-Path $Work ($Name + '-result.txt')
    $in = Join-Path $Work ($Name + '-in.txt')
    '' | Set-Content -LiteralPath $in -Encoding ASCII
    $err = Join-Path $Work ($Name + '-err.txt')
    @(
        "`$secure = ConvertTo-SecureString '$($script:AccountPassword)' -AsPlainText -Force",
        "`$cred = New-Object System.Management.Automation.PSCredential('.\$($script:Account)', `$secure)",
        "`$p = Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$file') -Credential `$cred -PassThru -WindowStyle Hidden -RedirectStandardInput '$in' -RedirectStandardOutput '$out' -RedirectStandardError '$err'",
        "if (-not `$p.WaitForExit(240000)) { try { `$p.Kill() } catch { } ; 'timeout' | Set-Content -LiteralPath '$result' } else { `$p.ExitCode | Set-Content -LiteralPath '$result' }"
    ) | Set-Content -LiteralPath $wrapper -Encoding UTF8
    $w = Start-Outside 'pwsh.exe' @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $wrapper) ($Name + '-wrap')
    $limited = Wait-Limited $w
    $lines = @()
    if (Test-Path -LiteralPath $out) { $lines = @(Get-Content -LiteralPath $out) }
    $exit = 'timeout'
    if (Test-Path -LiteralPath $result) { $exit = (Get-Content -LiteralPath $result | Select-Object -First 1) }
    if (-not $limited) { $exit = "wrapper timeout ($exit)" }
    return [pscustomobject]@{ Exit = $exit; Lines = $lines }
}

function Get-TaskXml {
    # The task's XML as schtasks.exe gives it, or $null when the task is not there.
    $text = & schtasks.exe /Query /TN "$TaskPath$TaskName" /XML 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    return ($text -join "`n")
}

function Get-TrayProcesses {
    # Get-Process, not a WMI query: a WMI query held the step on the runner after the install.
    return @(Get-Process -Name 'wren' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $Program } |
            ForEach-Object { [pscustomobject]@{ ProcessId = $_.Id } })
}

# --------------------------------------------------------------------------------------------
Write-Output '== Clean start'
if (Test-Path -LiteralPath $ProgramDir) { Add-Result 'clean start' $false 'the Wren folder exists before the first install' }
else { Add-Result 'clean start' $true 'no Wren folder before the first install' }

# --------------------------------------------------------------------------------------------
Write-Output '== Silent install of A'
$r = Invoke-Msiexec @('/i', $MsiA) 'install-a.log'
Add-Result 'silent install A' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"

Add-Result 'program installed' (Test-Path -LiteralPath $Program -PathType Leaf) $Program
Add-Result 'licence installed' (Test-Path -LiteralPath $License -PathType Leaf) $License
$hash = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build' ($hash -eq $ProgramSha256) "installed $hash"

foreach ($item in @($ProgramDir, $Program, $License)) {
    $info = Get-UsersWriteRights $item
    $writeBits = $info.Mask -band $WriteMask
    Add-Result "not writable by standard users: $(Split-Path -Leaf $item)" ($writeBits -eq 0) "owner $($info.Owner); users rights 0x$('{0:X}' -f $info.Mask), write bits 0x$('{0:X}' -f $writeBits), via [$($info.Who)]"
}

Add-Result 'shortcut installed' (Test-Path -LiteralPath $ShortcutPath -PathType Leaf) $ShortcutPath
if (Test-Path -LiteralPath $ShortcutPath) {
    $bytes = [System.IO.File]::ReadAllBytes($ShortcutPath)
    $needle = [System.Text.Encoding]::Unicode.GetBytes($AppId)
    $found = $false
    for ($i = 0; $i -le $bytes.Length - $needle.Length; $i++) {
        if ($bytes[$i] -eq $needle[0]) {
            $same = $true
            for ($j = 1; $j -lt $needle.Length; $j++) { if ($bytes[$i + $j] -ne $needle[$j]) { $same = $false; break } }
            if ($same) { $found = $true; break }
        }
    }
    Add-Result 'shortcut carries the application ID' $found "application ID $AppId (UTF-16 in the link's property store)"
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($ShortcutPath)
    Add-Result 'shortcut target is the program' ($link.TargetPath -eq $Program) "target $($link.TargetPath)"
}

Write-Output '== Scheduled task'
# The task is read through schtasks.exe, not through CIM: the CIM queries of the Task Scheduler
# held the step on the runner.
$xml = Get-TaskXml
Add-Result 'task exists' ($null -ne $xml) "$TaskPath$TaskName"
if ($xml) {
    $group = [regex]::Match($xml, '<GroupId>([^<]*)</GroupId>').Groups[1].Value
    $runLevel = [regex]::Match($xml, '<RunLevel>([^<]*)</RunLevel>').Groups[1].Value
    $logonType = [regex]::Match($xml, '<LogonType>([^<]*)</LogonType>').Groups[1].Value
    Add-Result 'task principal is the group Users, least privilege' (($group -match 'S-1-5-32-545|Users') -and ($runLevel -eq 'LeastPrivilege')) "principal GroupId $group; LogonType $logonType; RunLevel $runLevel"
    $logonTriggers = [regex]::Matches($xml, '<LogonTrigger>').Count
    $triggerUser = [regex]::Match($xml, '<LogonTrigger>.*?<UserId>([^<]*)</UserId>', 'Singleline').Success
    Add-Result 'task trigger: log on of any user' (($logonTriggers -eq 1) -and (-not $triggerUser)) "logon triggers $logonTriggers; a user named in the trigger: $triggerUser"
    $command = [regex]::Match($xml, '<Command>([^<]*)</Command>').Groups[1].Value
    Add-Result 'task action is the installed program' ($command -eq $Program) "action: $command"
    $noBattery = ([regex]::Match($xml, '<DisallowStartIfOnBatteries>([^<]*)<').Groups[1].Value -eq 'false') -and ([regex]::Match($xml, '<StopIfGoingOnBatteries>([^<]*)<').Groups[1].Value -eq 'false')
    $noLimit = [regex]::Match($xml, '<ExecutionTimeLimit>([^<]*)<').Groups[1].Value -eq 'PT0S'
    Add-Result 'task settings: battery, time limit' ($noBattery -and $noLimit) "on batteries allowed $noBattery; no time limit $noLimit"
    $list = & schtasks.exe /Query /TN "$TaskPath$TaskName" /V /FO LIST 2>$null
    $lastRun = ($list | Where-Object { $_ -match 'Last Run Time' }) -join ' '
    $lastResult = ($list | Where-Object { $_ -match 'Last Result' }) -join ' '
    Add-Result 'task was started by the installer' (($lastRun -notmatch 'N/A') -and ($lastRun.Length -gt 0)) "$lastRun; $lastResult"
}

Write-Output '== Throwaway standard account (created on the runner only)'
$script:Account = 'wrenstd'
$script:AccountPassword = -join ((48..57) + (65..90) + (97..122) | Get-Random -Count 24 | ForEach-Object { [char]$_ })
$script:AccountPassword += 'a1!'
try {
    Remove-LocalUser -Name $script:Account -ErrorAction SilentlyContinue
    New-LocalUser -Name $script:Account -Password (ConvertTo-SecureString $script:AccountPassword -AsPlainText -Force) -PasswordNeverExpires -AccountNeverExpires | Out-Null
    Add-Result 'throwaway standard account' $true "local account $($script:Account), member of Users only"
} catch {
    Add-Result 'throwaway standard account' $false $_.Exception.Message
}

Write-Output '== Tray and stop'
$pidsBefore = @()
try {
    # The test starts no tray itself: starting a program from this step held the step on the runner.
    # The installer's own task started a watcher, which starts the tray in each signed-in session.
    # The test waits up to 60 seconds for that tray to appear, then upgrades over it.
    Write-Output '  tray: waiting up to 60 seconds for the task to start a tray'
    $deadline = (Get-Date).AddSeconds(60)
    while ($true) {
        $pidsBefore = @(Get-TrayProcesses | ForEach-Object { $_.ProcessId })
        if ($pidsBefore.Count -gt 0 -or (Get-Date) -gt $deadline) { break }
        Start-Sleep -Seconds 2
    }
    Write-Output "  tray: found $($pidsBefore.Count)"
    Add-Result 'tray process started by the task (for the upgrade test)' ($pidsBefore.Count -ge 1) "pids $($pidsBefore -join ',') (none means the runner has no signed-in session for the task)"
} catch {
    Add-Result 'tray process started for the upgrade test' $false $_.Exception.Message
}

Write-Output '== Upgrade A to B'
$codeA = Get-ProductCode $MsiA
$codeB = Get-ProductCode $MsiB
$r = Invoke-Msiexec @('/i', $MsiB) 'upgrade-a-to-b.log'
Add-Result 'upgrade A to B' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$stillRunning = @(Get-TrayProcesses | Where-Object { $pidsBefore -contains $_.ProcessId })
Add-Result 'trays of A stopped by the upgrade' ($stillRunning.Count -eq 0) "trays before the upgrade: $($pidsBefore.Count); still running from before: $($stillRunning.Count)"
$hashB = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build after upgrade' ($hashB -eq $ProgramSha256) "installed $hashB"
$logB = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
$doing = @($logB | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
Add-Result 'upgrade ran the custom actions' ($doing.Count -ge 3) ($doing -join ' || ')
Add-Result 'task still registered after upgrade' ($null -ne (Get-TaskXml)) "$TaskPath$TaskName"
$arp = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq 'Wren' }
Add-Result 'one uninstall entry after upgrade' (@($arp).Count -eq 1) "entries $(@($arp).Count)"
if (@($arp).Count -ge 1) {
    $e = @($arp)[0]
    Add-Result 'uninstall entry: version, publisher' (($e.DisplayVersion -eq $VersionB) -and ($e.Publisher -eq $Manufacturer)) "DisplayVersion $($e.DisplayVersion); Publisher $($e.Publisher)"
}

Write-Output '== Standard user attempts on the installed B'
if ($script:Account -and (Get-LocalUser -Name $script:Account -ErrorAction SilentlyContinue)) {
    $probeScript = @'
$ErrorActionPreference = 'Continue'
$svc = New-Object -ComObject 'Schedule.Service'
$svc.Connect()
$folder = $svc.GetFolder('\Wren')
try { $null = $folder.GetTask('Tray'); "READ_TASK:ALLOWED" } catch { "READ_TASK:DENIED" }
try { $folder.DeleteTask('Tray', 0); "DELETE_TASK:ALLOWED" } catch { "DELETE_TASK:DENIED" }
try { $folder.DeleteFolder('Wren', 0); "DELETE_FOLDER:ALLOWED" } catch { "DELETE_FOLDER:DENIED" }
try { $t2 = $folder.GetTask('Tray'); $t2.Enabled = $false; "DISABLE_TASK:ALLOWED" } catch { "DISABLE_TASK:DENIED" }
try { Remove-Item -LiteralPath 'C:\Program Files\Wren\wren.exe' -Force -ErrorAction Stop; "DELETE_PROGRAM:ALLOWED" } catch { "DELETE_PROGRAM:DENIED" }
try { Set-Content -LiteralPath 'C:\Program Files\Wren\probe.txt' -Value 'x' -ErrorAction Stop; "WRITE_FOLDER:ALLOWED" } catch { "WRITE_FOLDER:DENIED" }
'@
    $probe = Invoke-AsStandardUser $probeScript 'probe'
    Add-Result 'standard user probe ran' ($probe.Lines.Count -gt 0) "exit $($probe.Exit); lines $($probe.Lines.Count)"
    foreach ($line in $probe.Lines) { Write-Output "   probe: $line" }
    foreach ($key in @('READ_TASK', 'DELETE_TASK', 'DELETE_FOLDER', 'DISABLE_TASK', 'DELETE_PROGRAM', 'WRITE_FOLDER')) {
        $want = if ($key -eq 'READ_TASK') { 'ALLOWED' } else { 'DENIED' }
        $hit = @($probe.Lines | Where-Object { $_ -eq "$($key):$want" })
        Add-Result "standard user $key is $want" ($hit.Count -eq 1) ($probe.Lines -join '; ')
    }
    # Repair started by a standard user (design 11.4 item 2, V46): the package is started from its
    # cached copy; the log goes to a folder the test makes writable for that account only.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $cached = $installer.ProductInfo($codeB, 'LocalPackage')
    $stdFolder = Join-Path $Work 'std'
    New-Item -ItemType Directory -Path $stdFolder -Force | Out-Null
    & icacls.exe $stdFolder /grant "$($script:Account):(OI)(CI)M" | Out-Null
    $repairScript = "`$p = Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/fa', '$cached', '/qn', '/norestart', '/l*v', '$stdFolder\repair-std.log') -PassThru`r`n`$p.WaitForExit(120000) | Out-Null`r`n`"REPAIR_EXIT:`$(`$p.ExitCode)`"`r`n"
    $rep = Invoke-AsStandardUser $repairScript 'repair-std'
    $repExit = @($rep.Lines | Where-Object { $_ -like 'REPAIR_EXIT:*' })
    Add-Result 'repair started by a standard user' ($repExit.Count -eq 1 -and $repExit[0] -eq 'REPAIR_EXIT:0') "$($repExit -join ' ') (log $stdFolder
epair-std.log)"
    $stdLog = Get-Content -LiteralPath (Join-Path $stdFolder 'repair-std.log') -ErrorAction SilentlyContinue
    $stdDoing = @($stdLog | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
    Add-Result 'standard user repair ran no Wren custom action' ($stdDoing.Count -eq 0) "lines $($stdDoing.Count)"
    Add-Result 'standard user repair left the program in place' (Test-Path -LiteralPath $Program -PathType Leaf) $Program
} else {
    Add-Result 'standard user attempts' $false 'the throwaway account is missing'
}

Write-Output '== Downgrade attempt (V40)'
$r = Invoke-Msiexec @('/i', $MsiA) 'downgrade-b-to-a.log'
$stillB = Test-Path -LiteralPath $Program
Add-Result 'downgrade attempt is refused' ($r.Code -ne 0) "exit code $($r.Code); program still present $stillB (log $($r.Log))"
$hashAfterDowngrade = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'downgrade left the B files' ($hashAfterDowngrade -eq $ProgramSha256) "installed $hashAfterDowngrade"

Write-Output '== Repair as administrator (custom actions skipped)'
$r = Invoke-Msiexec @('/fa', $MsiB) 'repair-admin.log'
Add-Result 'repair as administrator' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$repairLog = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
$ranInRepair = @($repairLog | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
Add-Result 'repair ran no Wren custom action' ($ranInRepair.Count -eq 0) "lines $($ranInRepair.Count) $($ranInRepair -join ' || ')"
Add-Result 'task unchanged by repair' ($null -ne (Get-TaskXml)) 'task present'

Write-Output '== Tables of the MSI'
$tables = @{}
$tables.CustomAction = Get-MsiRows $MsiB 'SELECT Action, Type, Source, Target FROM CustomAction' 4
$tables.Sequence = Get-MsiRows $MsiB 'SELECT Action, Sequence, Condition FROM InstallExecuteSequence' 3
$tables.File = Get-MsiRows $MsiB 'SELECT File, Component_, FileName FROM File' 3
$tables.Registry = Get-MsiRows $MsiB 'SELECT Registry, Root, Key, Name FROM Registry' 4
$tables.Binary = Get-MsiRows $MsiB 'SELECT Name FROM Binary' 1
foreach ($row in $tables.CustomAction) { Write-Output ("   CA: " + ($row -join ' | ')) }
foreach ($row in $tables.Sequence) { Write-Output ("   SEQ: " + ($row -join ' | ')) }
foreach ($row in $tables.File) { Write-Output ("   FILE: " + ($row -join ' | ')) }
foreach ($row in $tables.Binary) { Write-Output ("   BINARY: " + ($row -join ' | ')) }
$perUser = @($tables.Registry | Where-Object { $_[1] -eq '1' -or $_[1] -eq '-1' })
Add-Result 'no per-user registry entries (HKCU)' ($perUser.Count -eq 0) "registry rows $($tables.Registry.Count); per-user rows $($perUser.Count)"
$caNames = @($tables.CustomAction | ForEach-Object { $_[0] })
$expectedCa = @('SetWrenStopTraysRemove', 'WrenStopTraysRemove', 'SetWrenRegisterTask', 'WrenRegisterTask', 'SetWrenStartTask', 'WrenStartTask', 'SetWrenRemoveTask', 'WrenRemoveTask', 'WrenRollbackRegisterTask', 'SetWrenStopTraysRollback', 'WrenStopTraysRollback', 'SetWrenRollbackRemoveTask', 'WrenRollbackRemoveTask')
$extra = @($caNames | Where-Object { $_ -notin $expectedCa })
Add-Result 'custom actions are exactly the design set' ($extra.Count -eq 0 -and $caNames.Count -eq $expectedCa.Count) "custom actions $($caNames.Count); not in the design: $($extra -join ',')"
$binNames = @($tables.Binary | ForEach-Object { $_[0] })
Add-Result 'one binary: the custom-action DLL' ($binNames.Count -eq 1) "binaries: $($binNames -join ',')"

Write-Output '== Uninstall'
$r = Invoke-Msiexec @('/x', $codeB) 'uninstall.log'
Add-Result 'silent uninstall' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
Add-Result 'program folder removed' (-not (Test-Path -LiteralPath $ProgramDir)) $ProgramDir
Add-Result 'shortcut removed' (-not (Test-Path -LiteralPath $ShortcutPath)) $ShortcutPath
$gone = $true
$gone = ($null -eq (Get-TaskXml))
Add-Result 'task removed' $gone "$TaskPath$TaskName"
$folderGone = -not (Test-Path -LiteralPath 'C:\Windows\System32\Tasks\Wren')
Add-Result 'task folder removed' $folderGone 'C:\Windows\System32\Tasks\Wren'
$arp = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq 'Wren' }
Add-Result 'uninstall entry removed' (@($arp).Count -eq 0) "entries left $(@($arp).Count)"
$trays = @(Get-TrayProcesses)
Add-Result 'no tray left after uninstall' ($trays.Count -eq 0) "processes $($trays.Count)"

Write-Output '== Summary'
$failed = @($script:Results | Where-Object { -not $_.Pass })
Write-Output ("checks {0}, failed {1}" -f $script:Results.Count, $failed.Count)
foreach ($f in $failed) { Write-Output ("FAILED: " + $f.Name + ": " + $f.Detail) }
if ($failed.Count -gt 0) { exit 1 }
exit 0
