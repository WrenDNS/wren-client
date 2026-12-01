# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Install tests of the Wren MSI, run on GitHub's hosted Windows runner (design sections 7.1 and
  11.3 check 7). The runner is a throwaway elevated machine. Never run this on a computer of a person.

.DESCRIPTION
  Runs in the foreground of its workflow step, as the administrator the runner already is. It does
  not log on as any other account: the standard-user property is proved by reading the security
  descriptors of the installed files, the registry key, the shortcut and the scheduled task (design
  11.4 and the "Checks by hand" section of the packaging README covers what this cannot prove).

  Installs version A, checks the installed state, upgrades A to B, tries a downgrade, repairs as
  administrator, reads the MSI tables and uninstalls, checking that nothing is left. Every check
  prints PASS or FAIL with its detail. The exit code is 1 when a check fails.

  Every msiexec call has a time limit and writes its own log with /l*v. The last 60 lines of a log
  are printed when the call fails or is ended by the time limit.

.PARAMETER MsiA
  The MSI of the lower version (A).

.PARAMETER MsiB
  The MSI of the higher version (B).

.PARAMETER ProgramSha256
  The SHA-256 of wren.exe as the build made it. The installed program must match it.

.PARAMETER Manufacturer
  The publisher the build was given (for the uninstall entry check).

.PARAMETER VersionA
  The version of MsiA.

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
$TaskFolder = 'Wren'
$TaskName = 'Tray'
$AppId = 'Wren.Client'
$TaskFolderFile = 'C:\Windows\System32\Tasks\Wren'
$Work = Join-Path $env:RUNNER_TEMP 'wren-install-tests'
New-Item -ItemType Directory -Path $Work -Force | Out-Null

# Time limits, in seconds, for every outside process of the test.
$MsiexecLimit = 180
$ToolLimit = 60

# Well-known SIDs (not localised names): the identities that may hold the protected items.
$AdminSids = @(
    'S-1-5-32-544',   # Administrators
    'S-1-5-18',       # SYSTEM
    'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'  # TrustedInstaller
)
$CreatorOwnerSid = 'S-1-3-0'
# The account this step runs as is an administrator of the runner, and the installer writes its
# objects with that account's rights: its own entries are not a standard user's.
$RunnerSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
# Rights that change a file or folder: write data, append, write attributes, write extended
# attributes, delete, write permissions, take ownership, generic write, generic all, and delete
# child (0x40: a right on a folder that removes the files in it).
$FileWriteMask = 0x2 -bor 0x4 -bor 0x40 -bor 0x100 -bor 0x200 -bor 0x10000 -bor 0x40000 -bor 0x80000 -bor 0x40000000 -bor 0x10000000
# The same for a registry key: set value, create subkey, delete, write permissions, take ownership.
$KeyWriteMask = 0x2 -bor 0x4 -bor 0x10000 -bor 0x40000 -bor 0x80000 -bor 0x40000000 -bor 0x10000000

$script:Results = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [bool]$Pass, [string]$Detail) {
    $script:Results.Add([pscustomobject]@{ Name = $Name; Pass = $Pass; Detail = $Detail }) | Out-Null
    $tag = if ($Pass) { 'PASS' } else { 'FAIL' }
    Write-Output ("{0} {1}: {2}" -f $tag, $Name, $Detail)
}

# Starts a program with its output in files of the test folder and waits at most $Seconds.
function Invoke-Limited([string]$FilePath, [string[]]$Arguments, [int]$Seconds, [string]$Name) {
    $out = Join-Path $Work ($Name + '-out.txt')
    $err = Join-Path $Work ($Name + '-err.txt')
    $p = Start-Process -FilePath $FilePath -ArgumentList $Arguments -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $out -RedirectStandardError $err
    if (-not $p.WaitForExit($Seconds * 1000)) {
        try { $p.Kill() } catch { }
        return [pscustomobject]@{ Code = -1; TimedOut = $true; Text = '' }
    }
    $text = if (Test-Path -LiteralPath $out) { Get-Content -LiteralPath $out -Raw } else { '' }
    return [pscustomobject]@{ Code = $p.ExitCode; TimedOut = $false; Text = $text }
}

function Invoke-Msi([string[]]$Arguments, [string]$LogName) {
    $log = Join-Path $Work $LogName
    $all = @($Arguments) + @('/qn', '/norestart', '/l*v', $log)
    $r = Invoke-Limited 'msiexec.exe' $all $MsiexecLimit ([System.IO.Path]::GetFileNameWithoutExtension($LogName))
    if ($r.TimedOut -or $r.Code -ne 0) {
        # Write-Host, not Write-Output: the returned object must stay the only output of this function.
        Write-Host "   msiexec $($Arguments -join ' ') ended with $($r.Code) (time limit reached: $($r.TimedOut)); log $log"
        if (Test-Path -LiteralPath $log) {
            $lines = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue)
            $key = @($lines | Select-String -Pattern 'Wren|Error|Return value|failed|rolled' | ForEach-Object { $_.Line })
            Write-Host "   key lines of the log (last 80 of $($key.Count)):"
            $key | Select-Object -Last 80 | ForEach-Object { Write-Host "   | $_" }
            Write-Host '   last 30 lines of the log:'
            $lines | Select-Object -Last 30 | ForEach-Object { Write-Host "   | $_" }
        }
    }
    return [pscustomobject]@{ Code = $r.Code; TimedOut = $r.TimedOut; Log = $log }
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
    $rows = New-Object System.Collections.Generic.List[object]
    try {
        $view = $db.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $db, @($Query))
        $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, $null) | Out-Null
    } catch {
        # A table the package does not have: no rows.
        return , $rows
    }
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

function Get-SidText($Identity) {
    try { return $Identity.Translate([System.Security.Principal.SecurityIdentifier]).Value } catch { return $Identity.Value }
}

# The allow rules of a file, folder or registry key that give a non-administrator a right that
# changes it. Inherited and explicit rules count alike. Deny rules and the owner's rights do not.
function Get-WriteViolations([string]$Path, [string]$Kind) {
    $acl = Get-Acl -LiteralPath $Path
    $mask = if ($Kind -eq 'key') { $KeyWriteMask } else { $FileWriteMask }
    $bad = @()
    foreach ($rule in $acl.Access) {
        if ($rule.AccessControlType -ne 'Allow') { continue }
        $sid = Get-SidText $rule.IdentityReference
        if (($sid -in $AdminSids) -or ($sid -eq $CreatorOwnerSid) -or ($sid -eq $RunnerSid)) { continue }
        $rights =if ($Kind -eq 'key') { [int]$rule.RegistryRights } else { [int]$rule.FileSystemRights }
        if (($rights -band $mask) -ne 0) { $bad += ('{0} 0x{1:X}' -f $rule.IdentityReference.Value, $rights) }
    }
    return $bad
}

# The same check for the discretionary list of a raw security descriptor (a task's or a folder's).
function Get-DaclViolations($Sd) {
    $bad = @()
    foreach ($ace in $sd.DiscretionaryAcl) {
        if ($ace -isnot [System.Security.AccessControl.KnownAce]) { $bad += 'an ACE of an unknown kind'; continue }
        if ($ace.AceQualifier -ne [System.Security.AccessControl.AceQualifier]::AccessAllowed) { continue }
        $sid = $ace.SecurityIdentifier.Value
        if (($sid -in $AdminSids) -or ($sid -eq $CreatorOwnerSid) -or ($sid -eq $RunnerSid)) { continue }
        if (($ace.AccessMask -band $FileWriteMask) -ne 0) { $bad += ('{0} 0x{1:X}' -f $sid, $ace.AccessMask) }
    }
    return $bad
}

function Add-ProtectionResult([string]$Label, [string]$Path, [string]$Kind) {
    if (-not (Test-Path -LiteralPath $Path)) { Add-Result "protected: $Label" $false "missing: $Path"; return }
    try {
        $owner = (Get-Acl -LiteralPath $Path).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        $bad = @(Get-WriteViolations $Path $Kind)
        Add-Result "owner is an administrator: $Label" ($owner -in $AdminSids) "owner SID $owner"
        $detail = if ($bad.Count -eq 0) { 'none' } else { $bad -join '; ' }
        Add-Result "no write right for non-administrators: $Label" ($bad.Count -eq 0) $detail
    } catch {
        Add-Result "protected: $Label" $false $_.Exception.Message
    }
}

# The uninstall entries of this product (DisplayName Wren), as registry keys.
function Get-WrenUninstallKeys {
    $keys = @()
    foreach ($root in @('HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        foreach ($key in @(Get-ChildItem -LiteralPath $root -ErrorAction SilentlyContinue)) {
            $name = (Get-ItemProperty -LiteralPath $key.PSPath -Name DisplayName -ErrorAction SilentlyContinue).DisplayName
            if ($name -eq 'Wren') { $keys += $key }
        }
    }
    return , $keys
}

function Get-TrayProcesses {
    return @(Get-Process -Name 'wren' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Program })
}

# The protected items after an install or an upgrade (design 11.4): the folder and each file in
# it, the shortcut, the registry key the MSI writes and the uninstall entry.
function Test-ProtectedItems([string]$When) {
    Write-Output "== Protected items after $When"
    Add-ProtectionResult "folder $ProgramDir ($When)" $ProgramDir 'file'
    foreach ($item in @(Get-ChildItem -LiteralPath $ProgramDir -Recurse -Force -ErrorAction SilentlyContinue)) {
        Add-ProtectionResult "$($item.FullName) ($When)" $item.FullName 'file'
    }
    Add-ProtectionResult "shortcut $ShortcutPath ($When)" $ShortcutPath 'file'
    if (Test-Path -LiteralPath 'HKLM:\SOFTWARE\Wren') {
        Add-ProtectionResult "registry key HKLM Software\Wren ($When)" 'HKLM:\SOFTWARE\Wren' 'key'
    } else {
        Add-Result "registry key HKLM Software\Wren ($When)" $true 'no such key: the MSI writes no registry value of its own'
    }
    $uninstall = @(Get-WrenUninstallKeys)
    foreach ($key in $uninstall) {
        Add-ProtectionResult "uninstall entry $($key.PSChildName) ($When)" ("Registry::" + $key.Name) 'key'
    }
}

# The task as schtasks.exe gives it (XML), or $null when the task is not there. The Task Scheduler's
# COM interface is not used: it held the step on the runner.
function Get-TaskXml {
    $r = Invoke-Limited 'schtasks.exe' @('/Query', '/TN', "\$TaskFolder\$TaskName", '/XML') $ToolLimit 'schtasks-xml'
    if ($r.TimedOut -or $r.Code -ne 0) { return $null }
    $text = [string]$r.Text
    return $text.Substring($text.IndexOf('<'))
}

# The security descriptor the Task Scheduler keeps for a task or a folder, read from its registry
# cache (TaskCache\Tree, value SD, binary, self-relative).
function Get-TaskCacheDescriptor([string]$Node) {
    $key = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree\' + $Node
    $bytes = [byte[]](Get-ItemProperty -LiteralPath $key -Name SD -ErrorAction Stop).SD
    return New-Object System.Security.AccessControl.RawSecurityDescriptor -ArgumentList @($bytes, 0)
}

function Test-TaskProtected([string]$When) {
    Write-Output "== Scheduled task after $When"
    # The folder's descriptor as the Task Scheduler reports it (the text the installer reads).
    try {
        $schedule = New-Object -ComObject Schedule.Service
        $schedule.Connect()
        $folderSddl = $schedule.GetFolder('\').GetFolder($TaskFolder).GetSecurityDescriptor(7)
        Write-Host "   folder $TaskFolder descriptor ($When): $folderSddl"
    } catch {
        Write-Host "   folder $TaskFolder descriptor ($When) could not be read: $($_.Exception.Message)"
    }
    $xmlText = Get-TaskXml
    if ($null -eq $xmlText) { Add-Result "task present ($When)" $false "schtasks reports no task \$TaskFolder\$TaskName"; return }
    try {
        $xml = [xml]$xmlText
        $principal = $xml.Task.Principals.Principal
        $group = [string]$principal.GroupId
        $runLevel = [string]$principal.RunLevel
        Add-Result "task principal is the group Users ($When)" ($group -in @('S-1-5-32-545', 'Users')) "principal GroupId $group"
        Add-Result "task runs least privileged ($When)" ($runLevel -in @('', 'LeastPrivilege', 'Limited')) "RunLevel '$runLevel' (empty means the default, least privilege)"
        $triggers = @($xml.Task.Triggers.ChildNodes | Where-Object { $_.NodeType -eq 'Element' })
        $logon = @($xml.Task.Triggers.LogonTrigger)
        $namedUser = [string]$xml.Task.Triggers.LogonTrigger.UserId
        Add-Result "task trigger: log on of any user ($When)" (($triggers.Count -eq 1) -and ($logon.Count -eq 1) -and ($namedUser -eq '')) "triggers $($triggers.Count); a user named in the logon trigger: '$namedUser'"
        $execs = @($xml.Task.Actions.Exec)
        $command = if ($execs.Count -eq 1) { [string]$execs[0].Command } else { '' }
        Add-Result "task action is the installed program ($When)" (($execs.Count -eq 1) -and ($command -eq $Program)) "action $command (exec count $($execs.Count))"
        $badFolder = @(Get-DaclViolations (Get-TaskCacheDescriptor $TaskFolder))
        $badTask = @(Get-DaclViolations (Get-TaskCacheDescriptor "$TaskFolder\$TaskName"))
        Add-Result "task folder \Wren: no write right for non-administrators ($When)" ($badFolder.Count -eq 0) ($(if ($badFolder.Count) { $badFolder -join '; ' } else { 'none' }))
        Add-Result "task \Wren\Tray: no write right for non-administrators ($When)" ($badTask.Count -eq 0) ($(if ($badTask.Count) { $badTask -join '; ' } else { 'none' }))
    } catch {
        Add-Result "task read ($When)" $false $_.Exception.Message
    }
}

function Test-TaskPresent {
    $r = Invoke-Limited 'schtasks.exe' @('/Query', '/TN', "\$TaskFolder\$TaskName") $ToolLimit 'schtasks-query'
    return ((-not $r.TimedOut) -and ($r.Code -eq 0))
}

# --------------------------------------------------------------------------------------------
Write-Output '== Clean start'
Add-Result 'clean start' (-not (Test-Path -LiteralPath $ProgramDir)) 'the Wren folder is absent before the first install'

Write-Output '== Refusal of a task folder that is not Wren (design 7.1: the folder must be this package''s own)'
$foreignFolder = $false
try {
    $schedule = New-Object -ComObject Schedule.Service
    $schedule.Connect()
    $schedule.GetFolder('\').CreateFolder($TaskFolder, 'D:(A;;FA;;;WD)') | Out-Null
    $foreignFolder = $true
} catch {
    Add-Result 'task folder that is not Wren made for the refusal test' $false $_.Exception.Message
}
if ($foreignFolder) {
    $r = Invoke-Msi @('/i', $MsiA) 'install-foreign-folder.log'
    $leftFiles = Test-Path -LiteralPath $ProgramDir
    Add-Result 'install refuses a task folder that is not Wren' (($r.Code -ne 0) -and (-not $leftFiles)) "exit code $($r.Code); program folder left: $leftFiles (log $($r.Log))"
    try { $schedule.GetFolder('\').DeleteFolder($TaskFolder, 0) } catch { }
    Add-Result 'refusal test removed its task folder' (-not (Test-Path -LiteralPath $TaskFolderFile)) $TaskFolderFile
}

Write-Output '== Silent install of A'
$r = Invoke-Msi @('/i', $MsiA) 'install-a.log'
Add-Result 'silent install A' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"

Add-Result 'program installed' (Test-Path -LiteralPath $Program -PathType Leaf) $Program
Add-Result 'licence installed' (Test-Path -LiteralPath $License -PathType Leaf) $License
$hash = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build' ($hash -eq $ProgramSha256) "installed $hash"
Add-Result 'shortcut installed' (Test-Path -LiteralPath $ShortcutPath -PathType Leaf) $ShortcutPath
if (Test-Path -LiteralPath $ShortcutPath) {
    $bytes = [System.IO.File]::ReadAllBytes($ShortcutPath)
    $needle = [System.Text.Encoding]::Unicode.GetBytes($AppId)
    $found = $false
    for ($i = 0; $i -le $bytes.Length - $needle.Length -and -not $found; $i++) {
        $same = $true
        for ($j = 0; $j -lt $needle.Length; $j++) { if ($bytes[$i + $j] -ne $needle[$j]) { $same = $false; break } }
        if ($same) { $found = $true }
    }
    Add-Result 'shortcut carries the application ID' $found "application ID $AppId (UTF-16 in the link)"
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($ShortcutPath)
    Add-Result 'shortcut target is the program' ($link.TargetPath -eq $Program) "target $($link.TargetPath)"
}
Add-Result 'task exists after install' (Test-TaskPresent) "\$TaskFolder\$TaskName"

Test-ProtectedItems 'install of A'
Test-TaskProtected 'install of A'

Write-Output '== Tray started by the task (the runner has a signed-in session)'
$deadline = (Get-Date).AddSeconds($ToolLimit)
$pidsBefore = @()
while ($true) {
    $pidsBefore = @(Get-TrayProcesses | ForEach-Object { $_.Id })
    if ($pidsBefore.Count -gt 0 -or (Get-Date) -gt $deadline) { break }
    Start-Sleep -Seconds 2
}
Add-Result 'tray process started by the task (for the upgrade test)' ($pidsBefore.Count -ge 1) "pids $($pidsBefore -join ',')"

Write-Output '== Upgrade A to B'
$codeB = Get-ProductCode $MsiB
$r = Invoke-Msi @('/i', $MsiB) 'upgrade-a-to-b.log'
Add-Result 'upgrade A to B' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$stillRunning = @(Get-TrayProcesses | Where-Object { $pidsBefore -contains $_.Id })
Add-Result 'trays of A stopped by the upgrade' ($stillRunning.Count -eq 0) "trays before the upgrade: $($pidsBefore.Count); still running from before: $($stillRunning.Count)"
$hashB = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build after upgrade' ($hashB -eq $ProgramSha256) "installed $hashB"
$logB = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
$doing = @($logB | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
Add-Result 'upgrade ran the custom actions' ($doing.Count -ge 3) ($doing.Count.ToString() + ' Wren actions ran')
Add-Result 'task still registered after upgrade' (Test-TaskPresent) "\$TaskFolder\$TaskName"
$keys = @(Get-WrenUninstallKeys)
Add-Result 'one uninstall entry after upgrade' ($keys.Count -eq 1) "entries $($keys.Count)"
if ($keys.Count -ge 1) {
    $entry = Get-ItemProperty -LiteralPath $keys[0].PSPath
    Add-Result 'uninstall entry: version, publisher' (($entry.DisplayVersion -eq $VersionB) -and ($entry.Publisher -eq $Manufacturer)) "DisplayVersion $($entry.DisplayVersion); Publisher $($entry.Publisher)"
}
Test-ProtectedItems 'upgrade to B'
Test-TaskProtected 'upgrade to B'

Write-Output '== Maintenance run of B without REINSTALL (design 7.1: no install-side custom action)'
$r = Invoke-Msi @('/i', $MsiB) 'maintenance-b.log'
Add-Result 'maintenance run of B exits 0' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$maintLog = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
$ranInMaintenance = @($maintLog | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
Add-Result 'maintenance run ran no Wren custom action' ($ranInMaintenance.Count -eq 0) "Wren actions in the maintenance log: $($ranInMaintenance.Count)"
Add-Result 'maintenance run left the task in place' (Test-TaskPresent) "\$TaskFolder\$TaskName"

Write-Output '== Downgrade attempt (design 7.1: refused by default)'
$r = Invoke-Msi @('/i', $MsiA) 'downgrade-b-to-a.log'
Add-Result 'downgrade attempt is refused' ($r.Code -eq 1603) "exit code $($r.Code) (log $($r.Log))"
$hashAfterDowngrade = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'downgrade left the B files' ($hashAfterDowngrade -eq $ProgramSha256) "installed $hashAfterDowngrade"
Add-Result 'downgrade left the product as B' ((@(Get-WrenUninstallKeys)).Count -eq 1 -and (Test-TaskPresent)) 'one uninstall entry and the task'

Write-Output '== Repair as administrator (custom actions skipped)'
$r = Invoke-Msi @('/fa', $codeB) 'repair-admin.log'
Add-Result 'repair as administrator' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$repairLog = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
$ranInRepair = @($repairLog | Select-String -Pattern 'Doing action: Wren' | ForEach-Object { $_.Line.Trim() })
Add-Result 'repair ran no Wren custom action' ($ranInRepair.Count -eq 0) "Wren actions in the repair log: $($ranInRepair.Count)"
Add-Result 'repair left the program in place' (Test-Path -LiteralPath $Program -PathType Leaf) $Program
Add-Result 'repair left the task in place' (Test-TaskPresent) "\$TaskFolder\$TaskName"
Test-ProtectedItems 'repair'

Write-Output '== Tables of the MSI (B)'
$tables = @{}
$tables.CustomAction = Get-MsiRows $MsiB 'SELECT Action, Type, Source, Target FROM CustomAction' 4
$tables.Sequence = Get-MsiRows $MsiB 'SELECT Action, Sequence, Condition FROM InstallExecuteSequence' 3
$tables.File = Get-MsiRows $MsiB 'SELECT File, Component_, FileName FROM File' 3
$tables.Binary = Get-MsiRows $MsiB 'SELECT Name FROM Binary' 1
$tables.Shortcut = Get-MsiRows $MsiB 'SELECT Shortcut, Component_, Name, Target FROM Shortcut' 4
$tables.Upgrade = Get-MsiRows $MsiB 'SELECT UpgradeCode, VersionMin, VersionMax, Attributes FROM Upgrade' 4
foreach ($row in $tables.CustomAction) { Write-Output ("   CA: " + ($row -join ' | ')) }
foreach ($row in $tables.Sequence) { Write-Output ("   SEQ: " + ($row -join ' | ')) }
foreach ($row in $tables.File) { Write-Output ("   FILE: " + ($row -join ' | ')) }
foreach ($row in $tables.Shortcut) { Write-Output ("   SHORTCUT: " + ($row -join ' | ')) }
$fileNames = @($tables.File | ForEach-Object { $_[2] })
Add-Result 'the File table holds the program and the licence' (($fileNames -contains 'wren.exe') -and ($fileNames -contains 'LICENSE')) "files: $($fileNames -join ', ')"
Add-Result 'one shortcut, from the Shortcut table' ($tables.Shortcut.Count -eq 1) "shortcuts $($tables.Shortcut.Count)"
$expectedCa = @('SetWrenStopTraysRemove', 'WrenStopTraysRemove', 'SetWrenRegisterTask', 'WrenRegisterTask', 'SetWrenStartTask', 'WrenStartTask', 'SetWrenRemoveTask', 'WrenRemoveTask', 'WrenRollbackRegisterTask', 'SetWrenStopTraysRollback', 'WrenStopTraysRollback', 'SetWrenRollbackRemoveTask', 'WrenRollbackRemoveTask')
$caNames = @($tables.CustomAction | ForEach-Object { $_[0] })
$extra = @($caNames | Where-Object { $_ -notin $expectedCa })
Add-Result 'custom actions are exactly the design set' (($extra.Count -eq 0) -and ($caNames.Count -eq $expectedCa.Count)) "custom actions $($caNames.Count); not in the design: $($extra -join ',')"
Add-Result 'one binary: the custom-action DLL' ($tables.Binary.Count -eq 1) "binaries: $(@($tables.Binary | ForEach-Object { $_[0] }) -join ',')"
$uc = @($tables.Upgrade | Where-Object { $_[0] -eq '{76F2E93A-9198-4EF6-8D6D-3FEF78D0D4DB}' })
Add-Result 'upgrade table uses the design upgrade code' ($uc.Count -ge 1) "rows for the upgrade code: $($uc.Count) of $($tables.Upgrade.Count)"
function Get-SeqNo([string]$Action) { $row = @($tables.Sequence | Where-Object { $_[0] -eq $Action }); if ($row.Count -ne 1) { return $null } else { return [int]$row[0][1] } }
foreach ($pair in @(@('WrenRollbackRegisterTask', 'WrenRegisterTask'), @('WrenStopTraysRollback', 'WrenStartTask'), @('WrenRollbackRemoveTask', 'WrenRemoveTask'))) {
    $r1 = Get-SeqNo $pair[0]; $r2 = Get-SeqNo $pair[1]
    Add-Result "rollback $($pair[0]) is before $($pair[1])" (($null -ne $r1) -and ($null -ne $r2) -and ($r1 -lt $r2)) "sequence $r1 and $r2"
}
foreach ($name in @('WrenStopTraysRemove', 'WrenRegisterTask', 'WrenStartTask', 'WrenRemoveTask', 'WrenStopTraysRollback', 'WrenRollbackRemoveTask')) {
    $d = Get-SeqNo $name; $set = Get-SeqNo "Set$name"
    Add-Result "setter of $name is before it" (($null -ne $d) -and ($null -ne $set) -and ($set -lt $d)) "sequence $set and $d"
}
$noRepair = @($tables.Sequence | Where-Object { $_[0] -like '*Wren*' -and $_[2] -notmatch 'REINSTALL' })
Add-Result 'no condition of a Wren action lets a repair through' ($noRepair.Count -eq 0) "rows without NOT REINSTALL: $($noRepair.Count)"
$noMaintenance = @($tables.Sequence | Where-Object { $_[0] -like '*Wren*' -and $_[2] -match '^NOT REMOVE' -and $_[2] -notmatch 'NOT Installed' })
Add-Result 'no install-side Wren action runs on a maintenance run' ($noMaintenance.Count -eq 0) "install-side rows without NOT Installed: $($noMaintenance.Count)"

Write-Output '== Uninstall'
$r = Invoke-Msi @('/x', $codeB) 'uninstall.log'
Add-Result 'silent uninstall' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
Add-Result 'program folder removed' (-not (Test-Path -LiteralPath $ProgramDir)) $ProgramDir
Add-Result 'shortcut removed' (-not (Test-Path -LiteralPath $ShortcutPath)) $ShortcutPath
Add-Result 'task removed' (-not (Test-TaskPresent)) "\$TaskFolder\$TaskName"
Add-Result 'task folder removed' (-not (Test-Path -LiteralPath $TaskFolderFile)) $TaskFolderFile
Add-Result 'uninstall entry removed' ((@(Get-WrenUninstallKeys)).Count -eq 0) "entries left $((@(Get-WrenUninstallKeys)).Count)"
Add-Result 'registry key HKLM Software\Wren removed' (-not (Test-Path -LiteralPath 'HKLM:\SOFTWARE\Wren')) 'HKLM:\SOFTWARE\Wren'
$trays = @(Get-TrayProcesses)
Add-Result 'no tray left after uninstall' ($trays.Count -eq 0) "processes $($trays.Count)"

Write-Output '== Summary'
$failed = @($script:Results | Where-Object { -not $_.Pass })
Write-Output ("checks {0}, failed {1}" -f $script:Results.Count, $failed.Count)
foreach ($f in $failed) { Write-Output ("FAILED: " + $f.Name + ": " + $f.Detail) }
if ($failed.Count -gt 0) { exit 1 }
exit 0
