# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 5.1
<#
.SYNOPSIS
  Install tests of the Wren MSI (design sections 7.1 and 11.3 check 7). Run them only on a
  throwaway elevated Windows machine (the hosted runner or a test VM), never on a person's computer.

.DESCRIPTION
  Runs as an administrator (on the hosted runner, the administrator the runner already is). It does
  not log on as any other account: the standard-user property is proved by reading the security
  descriptors of the installed files, the registry key, the shortcut and the scheduled task (design
  11.4 and the "Checks by hand" section of the packaging README covers what this cannot prove).

  The tray checks (a tray started by the task, the gentle stop of the trays by the upgrade and by
  the repair, and the start of a tray again after the repair) need a user signed in on the
  machine. With no interactive session they are skipped, and the summary says so. When a tray
  runs, its owner is recorded, and the log of the upgrade and of the repair must show that every
  tray ended after the stop event; a tray of a standard user that needed the fallback fails.

  Installs version A, checks the installed state, installs A1 (a second build of the same three
  numbers as A, owner decision of 2026-12-02: it must replace A), installs A over A1 (a lower
  fourth number: it must replace A1 as well), upgrades A to B, tries a downgrade, tries a run with
  both REINSTALL and REMOVE (it must be refused), repairs as administrator, tries a repair with a
  task folder that is not the package's
  (it must fail before it changes anything), repairs again with the trays suspended (so that the
  task can be read while the stop waits: it must be disabled), makes a further repair fail and
  roll back, reads the MSI tables and uninstalls, checking that nothing is left. Each run's log must show exactly the Wren custom
  actions of its kind of run. The task must be enabled after each run that keeps it, and the repair
  and the uninstall must disable it before they stop the trays. Every check prints PASS or FAIL
  with its detail. The exit code is 1 when a check fails.

  Every msiexec call has a time limit and writes its own log with /l*v. The last 60 lines of a log
  are printed when the call fails or is ended by the time limit.

.PARAMETER MsiA
  The MSI of the lower version (A).

.PARAMETER MsiA1
  A second build of version A: the same three numbers with a fourth (A1, for example 0.1.0.1).

.PARAMETER MsiB
  The MSI of the higher version (B).

.PARAMETER ProgramSha256
  The SHA-256 of wren.exe as the build made it. The installed program must match it.

.PARAMETER Manufacturer
  The publisher the build was given (for the uninstall entry check).

.PARAMETER VersionA
  The version of MsiA.

.PARAMETER VersionA1
  The version of MsiA1.

.PARAMETER VersionB
  The version of MsiB.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$MsiA,
    [Parameter(Mandatory = $true)][string]$MsiA1,
    [Parameter(Mandatory = $true)][string]$MsiB,
    [Parameter(Mandatory = $true)][string]$ProgramSha256,
    [Parameter(Mandatory = $true)][string]$Manufacturer,
    [Parameter(Mandatory = $true)][string]$VersionA,
    [Parameter(Mandatory = $true)][string]$VersionA1,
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
# The hosted runner gives RUNNER_TEMP; on a test machine the folder is under TEMP.
$TempBase = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$Work = Join-Path $TempBase 'wren-install-tests'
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
$script:Skipped = New-Object System.Collections.Generic.List[object]
$script:Notes = New-Object System.Collections.Generic.List[object]

function Add-Result([string]$Name, [bool]$Pass, [string]$Detail) {
    $script:Results.Add([pscustomobject]@{ Name = $Name; Pass = $Pass; Detail = $Detail }) | Out-Null
    $tag = if ($Pass) { 'PASS' } else { 'FAIL' }
    Write-Output ("{0} {1}: {2}" -f $tag, $Name, $Detail)
}

# A check that did not run. It neither passes nor fails, and the summary lists it.
function Add-Skip([string]$Name, [string]$Reason) {
    $script:Skipped.Add([pscustomobject]@{ Name = $Name; Detail = $Reason }) | Out-Null
    Write-Output ("SKIP {0}: {1}" -f $Name, $Reason)
}

# A finding that does not fail the run but must be read. The summary lists it.
function Add-Note([string]$Name, [string]$Detail) {
    $script:Notes.Add([pscustomobject]@{ Name = $Name; Detail = $Detail }) | Out-Null
    Write-Output ("NOTE {0}: {1}" -f $Name, $Detail)
}

# Starts a program with its output in files of the test folder and waits at most $Seconds.
function Invoke-Limited([string]$FilePath, [string[]]$Arguments, [int]$Seconds, [string]$Name) {
    $out = Join-Path $Work ($Name + '-out.txt')
    $err = Join-Path $Work ($Name + '-err.txt')
    $start = @{ FilePath = $FilePath; PassThru = $true; WindowStyle = 'Hidden'; RedirectStandardOutput = $out; RedirectStandardError = $err }
    # Start-Process joins the arguments with spaces and does not quote them, so an argument with a
    # space in it (a path under TEMP of a user whose name has one) is put in double quotes here.
    $quoted = @($Arguments | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } })
    # Start-Process refuses an empty argument list, so it is passed only when there is one.
    if ($quoted.Count -gt 0) { $start.ArgumentList = $quoted }
    $p = Start-Process @start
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

# The rights of the one rule Windows itself may put on the all-users Start Menu: DELETE (0x10000)
# and DELETE_CHILD (0x40).
$DeleteOnlyMask = 0x10000 -bor 0x40

# The allow rules of a file, folder or registry key that give a non-administrator a right that
# changes it. Inherited and explicit rules count alike. Deny rules and the owner's rights do not.
# With -Shortcut, an inherited rule whose rights are only DELETE and/or DELETE_CHILD, given to one
# account (an account SID S-1-5-21-...-RID with a RID of 1000 or more, not a group such as Users,
# Everyone or Authenticated Users), is given back as a note, not a fault. Windows 11 puts such a
# rule on the all-users Start Menu Programs folder for the accounts made during its first setup,
# and the shortcut inherits it; the MSI does not set it. Such an account can delete the shortcut
# (toasts then lose their application ID until a repair puts it back). It cannot change the file,
# and it cannot put another one in its place only while it has no right to add a file to the
# folder: Add-ProtectionResult reads the folder's rules to check that. Any other write right, a
# rule that is not inherited, or a rule for a group, is a fault.
function Get-WriteViolations([string]$Path, [string]$Kind, [switch]$Shortcut) {
    $acl = Get-Acl -LiteralPath $Path
    $mask = if ($Kind -eq 'key') { $KeyWriteMask } else { $FileWriteMask }
    $bad = @()
    $notes = @()
    foreach ($rule in $acl.Access) {
        if ($rule.AccessControlType -ne 'Allow') { continue }
        $sid = Get-SidText $rule.IdentityReference
        if (($sid -in $AdminSids) -or ($sid -eq $CreatorOwnerSid) -or ($sid -eq $RunnerSid)) { continue }
        $rights = if ($Kind -eq 'key') { [int]$rule.RegistryRights } else { [int]$rule.FileSystemRights }
        if (($rights -band $mask) -eq 0) { continue }
        $text = '{0} ({1}) 0x{2:X}' -f $rule.IdentityReference.Value, $sid, $rights
        if ($Shortcut -and $rule.IsInherited -and (($rights -band (-bnot $DeleteOnlyMask)) -eq 0) -and (Test-AccountSid $sid)) {
            $notes += "$text (inherited, delete only)"
        } else {
            $bad += $text
        }
    }
    return [pscustomobject]@{ Bad = $bad; Notes = $notes }
}

# Whether a SID names one account of this machine or of a domain (S-1-5-21-a-b-c-RID with a RID of
# 1000 or more), not a well-known group or a built-in account.
function Test-AccountSid([string]$Sid) {
    $m = [regex]::Match($Sid, '^S-1-5-21-\d+-\d+-\d+-(\d+)$')
    return ($m.Success -and ([int64]$m.Groups[1].Value -ge 1000))
}

# The rules of a folder that let a non-administrator add a file to it or change its rules: add
# file (0x2), add subfolder (0x4), write permissions, take ownership, generic write and generic
# all. Rules that only pass down to the items in the folder (inherit only) are left out: they give
# no right on the folder itself.
$FolderAddMask = 0x2 -bor 0x4 -bor 0x40000 -bor 0x80000 -bor 0x40000000 -bor 0x10000000
function Get-FolderAddViolations([string]$Folder) {
    $bad = @()
    foreach ($rule in (Get-Acl -LiteralPath $Folder).Access) {
        if ($rule.AccessControlType -ne 'Allow') { continue }
        if (($rule.PropagationFlags -band [System.Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) { continue }
        $sid = Get-SidText $rule.IdentityReference
        if (($sid -in $AdminSids) -or ($sid -eq $CreatorOwnerSid) -or ($sid -eq $RunnerSid)) { continue }
        $rights = [int]$rule.FileSystemRights
        if (($rights -band $FolderAddMask) -ne 0) { $bad += ('{0} ({1}) 0x{2:X}' -f $rule.IdentityReference.Value, $sid, $rights) }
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

function Add-ProtectionResult([string]$Label, [string]$Path, [string]$Kind, [switch]$Shortcut) {
    if (-not (Test-Path -LiteralPath $Path)) { Add-Result "protected: $Label" $false "missing: $Path"; return }
    try {
        $owner = (Get-Acl -LiteralPath $Path).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        $found = Get-WriteViolations $Path $Kind -Shortcut:$Shortcut
        $bad = @($found.Bad)
        Add-Result "owner is an administrator: $Label" ($owner -in $AdminSids) "owner SID $owner"
        $detail = if ($bad.Count -eq 0) { 'none' } else { $bad -join '; ' }
        Add-Result "no write right for non-administrators: $Label" ($bad.Count -eq 0) $detail
        $notes = @($found.Notes)
        if ($notes.Count -gt 0) {
            # The note holds only while no such account can add a file to the shortcut's folder;
            # otherwise it could delete the shortcut and put another one of the same name there.
            $folder = Split-Path -Parent $Path
            $addBad = @(Get-FolderAddViolations $folder)
            $addDetail = if ($addBad.Count -eq 0) { 'none' } else { $addBad -join '; ' }
            Add-Result "no right to add a file to the shortcut's folder for non-administrators: $Label" ($addBad.Count -eq 0) "$folder`: $addDetail"
            foreach ($note in $notes) {
                Add-Note "delete right set by Windows on the all-users Start Menu: $Label" "$note; can delete the shortcut; cannot change it, and cannot replace it while the folder check above passes"
            }
        }
    } catch {
        Add-Result "protected: $Label" $false $_.Exception.Message
    }
}

# The uninstall entries of this product (DisplayName Wren), as registry keys. They are written to
# the output one by one, so a caller's @(...) holds one item per key and its Count is the number
# of keys (none gives an empty array).
function Get-WrenUninstallKeys {
    $keys = @()
    foreach ($root in @('HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        foreach ($key in @(Get-ChildItem -LiteralPath $root -ErrorAction SilentlyContinue)) {
            $name = (Get-ItemProperty -LiteralPath $key.PSPath -Name DisplayName -ErrorAction SilentlyContinue).DisplayName
            if ($name -eq 'Wren') { $keys += $key }
        }
    }
    return $keys
}

function Get-TrayProcesses {
    return @(Get-Process -Name 'wren' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Program })
}

# The sessions a user is signed in to: those that run explorer.exe (session 0 is the services'
# session and has none). When none is found, quser is asked as well; it lists signed-in users and
# exits with a non-zero code when there are none.
function Get-InteractiveSessions {
    $ids = @(Get-CimInstance -ClassName Win32_Process -Filter "Name = 'explorer.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -ne 0 } | ForEach-Object { [int]$_.SessionId } | Sort-Object -Unique)
    if ($ids.Count -gt 0) { return [pscustomobject]@{ Found = $true; Detail = "explorer.exe in session(s) $($ids -join ',')" } }
    $quser = Join-Path $env:SystemRoot 'System32\quser.exe'
    if (Test-Path -LiteralPath $quser) {
        $r = Invoke-Limited $quser @() $ToolLimit 'quser'
        $lines = @(([string]$r.Text) -split "`r?`n" | Where-Object { $_.Trim() -ne '' })
        if ((-not $r.TimedOut) -and ($r.Code -eq 0) -and ($lines.Count -gt 1)) {
            return [pscustomobject]@{ Found = $true; Detail = "quser lists $($lines.Count - 1) session(s), no explorer.exe seen" }
        }
        return [pscustomobject]@{ Found = $false; Detail = "no explorer.exe outside session 0; quser exit code $($r.Code)" }
    }
    return [pscustomobject]@{ Found = $false; Detail = 'no explorer.exe outside session 0; no quser on this machine' }
}

# The SIDs that are direct members of the local Administrators group (S-1-5-32-544). A member
# through a nested group is not seen; on a test machine the accounts are local ones. $null when the
# group cannot be read.
function Get-AdministratorSids {
    try {
        $name = (New-Object System.Security.Principal.SecurityIdentifier 'S-1-5-32-544').Translate([System.Security.Principal.NTAccount]).Value.Split('\')[-1]
        $group = [ADSI]"WinNT://./$name,group"
        $sids = @()
        foreach ($member in @($group.Invoke('Members'))) {
            $bytes = [byte[]]$member.GetType().InvokeMember('objectSid', 'GetProperty', $null, $member, $null)
            $sids += (New-Object System.Security.Principal.SecurityIdentifier -ArgumentList @($bytes, 0)).Value
        }
        return , $sids
    } catch {
        return $null
    }
}

# For each tray: its process id, session, owner SID and whether the owner is an administrator
# ('yes', 'no' or 'unknown'). Only SIDs are printed, no account names.
function Get-TrayOwners([int[]]$Pids) {
    $admins = Get-AdministratorSids
    $owners = @()
    foreach ($id in $Pids) {
        $sid = ''
        $session = ''
        try {
            $proc = Get-CimInstance -ClassName Win32_Process -Filter "ProcessId = $id" -ErrorAction Stop
            $session = [string]$proc.SessionId
            $sid = [string](Invoke-CimMethod -InputObject $proc -MethodName GetOwnerSid -ErrorAction Stop).Sid
        } catch { }
        $admin = if ($sid -eq '' -or $null -eq $admins) { 'unknown' } elseif ($sid -in $admins) { 'yes' } else { 'no' }
        $owners += [pscustomobject]@{ Pid = $id; Session = $session; Sid = $sid; Admin = $admin }
    }
    return $owners
}

# The process ids an outcome line of the stop action names in an MSI log, for example
# "stop: 2 tray(s) ended after the stop event, process ids 5260 5464".
function Get-StopOutcomePids([string[]]$LogLines, [string]$What) {
    $ids = @()
    foreach ($line in $LogLines) {
        $m = [regex]::Match($line, 'stop: \d+ tray\(s\) ' + [regex]::Escape($What) + ', process ids ([0-9 ]+)')
        if ($m.Success) { $ids += @($m.Groups[1].Value.Trim() -split ' +' | ForEach-Object { [int]$_ }) }
    }
    return $ids
}

# How the trays that ran before a run stopped (design 5.3): the stop action writes one line for the
# trays that ended after the stop event and one for those the fallback ended. $When names the run.
function Add-GentleStopResults([string[]]$LogLines, $Owners, [string]$When) {
    $gentle = @(Get-StopOutcomePids $LogLines 'ended after the stop event')
    $fallback = @(Get-StopOutcomePids $LogLines 'ended by the fallback')
    $parts = @()
    $standardFallback = @()
    $notGentle = @()
    foreach ($o in $Owners) {
        $how = if ($gentle -contains $o.Pid) { 'stop event' } elseif ($fallback -contains $o.Pid) { 'fallback' } else { 'no line in the log' }
        $parts += "tray $($o.Pid) (administrator: $($o.Admin)): $how"
        if ($how -ne 'stop event') { $notGentle += $o.Pid }
        # An owner whose group could not be read counts as a standard user here.
        if ($how -eq 'fallback' -and $o.Admin -ne 'yes') { $standardFallback += $o.Pid }
    }
    Add-Result "no tray of a standard user needed the fallback ($When)" ($standardFallback.Count -eq 0) ($parts -join '; ')
    Add-Result "every tray ended after the stop event ($When)" ($notGentle.Count -eq 0) ($parts -join '; ')
    if (@($Owners | Where-Object { $_.Admin -ne 'yes' }).Count -eq 0) {
        Add-Note "gentle stop of a standard user's tray not shown ($When)" 'every tray that ran belongs to an administrator; sign in a standard user to prove it'
    }
}

# Waits up to the tool limit for the trays the task starts, and gives their process ids.
function Wait-Trays {
    $deadline = (Get-Date).AddSeconds($ToolLimit)
    while ($true) {
        $ids = @(Get-TrayProcesses | ForEach-Object { $_.Id })
        if ($ids.Count -gt 0 -or (Get-Date) -gt $deadline) { return $ids }
        Start-Sleep -Seconds 2
    }
}

# The Wren custom actions of each kind of run, as the sequence table must hold them: the
# condition each one has, and so the only kind of run on which it runs (design 7.1).
$CondInstall = 'NOT REMOVE AND NOT REINSTALL AND NOT Installed'
$CondRepair = 'REINSTALL AND Installed AND NOT REMOVE'
# The uninstall rows need NOT REINSTALL as well: a run with both REINSTALL and REMOVE is refused
# before the costing (WrenRefuseReinstallWithRemove), since it may be a repair in fact.
$CondUninstall = 'REMOVE="ALL" AND NOT REINSTALL'
$InstallActions = @('WrenRollbackRegisterTask', 'SetWrenRegisterTask', 'WrenRegisterTask', 'SetWrenStopTraysRollback', 'WrenStopTraysRollback', 'SetWrenStartTask', 'WrenStartTask')
# The repair checks the task folder first (owner decision of 2026-12-02).
$RepairActions = @('SetWrenCheckTaskFolderRepair', 'WrenCheckTaskFolderRepair', 'SetWrenRepairStartRollback', 'WrenRepairStartRollback', 'SetWrenRepairEnableRollback', 'WrenRepairEnableRollback', 'SetWrenDisableTaskRepair', 'WrenDisableTaskRepair', 'SetWrenStopTraysRepair', 'WrenStopTraysRepair', 'SetWrenRepairRegisterRollback', 'WrenRepairRegisterRollback', 'SetWrenRegisterTaskRepair', 'WrenRegisterTaskRepair', 'SetWrenRepairStopRollback', 'WrenRepairStopRollback', 'SetWrenStartTaskRepair', 'WrenStartTaskRepair')
$UninstallActions = @('SetWrenRemoveEnableRollback', 'WrenRemoveEnableRollback', 'SetWrenDisableTaskRemove', 'WrenDisableTaskRemove', 'SetWrenStopTraysRemove', 'WrenStopTraysRemove', 'SetWrenRollbackRemoveTask', 'WrenRollbackRemoveTask', 'SetWrenRemoveTask', 'WrenRemoveTask')
# The restart actions (owner decision of 2026-12-02) run on every kind of run, by the UI level.
# Every run of this test is silent (/qn), so WrenSuppressRestart runs once in each execute sequence
# (twice in an upgrade, also the one between two builds of one version: once for the new package
# and once in the old one's uninstall) and
# WrenAllowRestartPrompt never runs.
# Each process loosens REBOOT only for an administrator who is not SYSTEM (S-1-5-18); a UserSID
# that is not set suppresses. In the UI sequence (msiexec) WrenSuppressRestart also leaves the
# package's default alone, so that the service can still clear it.
$CondSuppressRestart = 'NOT (UILevel = 5 AND AdminUser AND UserSID AND UserSID <> "S-1-5-18" AND NOT REBOOTPROMPT)'
$CondAllowRestart = 'UILevel = 5 AND AdminUser AND UserSID AND UserSID <> "S-1-5-18" AND NOT REBOOTPROMPT AND REBOOT = "ReallySuppressByPackage"'
$CondSuppressRestartUi = $CondSuppressRestart + ' AND REBOOT <> "ReallySuppressByPackage"'
$CondAllowRestartUi = $CondAllowRestart
# The disable of the task and the rollback that enables it again run only when rollback is on:
# only a rollback enables the task after a failed run.
$DisableActions = @('SetWrenRepairEnableRollback', 'WrenRepairEnableRollback', 'SetWrenDisableTaskRepair', 'WrenDisableTaskRepair',
    'SetWrenRemoveEnableRollback', 'WrenRemoveEnableRollback', 'SetWrenDisableTaskRemove', 'WrenDisableTaskRemove')

# The Wren actions (and their setters) a run's log shows as run, one name per "Doing action" line,
# so an action that ran twice is there twice. A skipped action is logged as "Skipping action", so it
# is not counted.
function Get-WrenActionsRun([string[]]$LogLines) {
    $names = @()
    foreach ($line in $LogLines) {
        $m = [regex]::Match($line, 'Doing action: ((?:Set)?Wren\w*)')
        if ($m.Success) { $names += $m.Groups[1].Value }
    }
    return $names
}

# Passes when the log of a run shows each expected Wren action exactly as many times as it is in
# $Expected (once, unless the list names it twice) and no other. An action in $Optional may run once
# or not at all. $Marker names a standard action the log must show as run as well, so that a
# missing or empty log does not pass a run that expects no Wren action.
function Add-ExactActions([string]$Name, [string[]]$LogLines, [string[]]$Expected, [string]$Marker = 'InstallInitialize', [string[]]$Optional = @()) {
    $lines = @($LogLines)
    $markerLines = @($lines | Where-Object { $_ -match ('Doing action: ' + [regex]::Escape($Marker) + '\b') })
    if ($markerLines.Count -eq 0) {
        Add-Result $Name $false "the log has no line 'Doing action: $Marker' ($($lines.Count) lines read): it is missing or the run did not get that far"
        return
    }
    $ran = @(Get-WrenActionsRun $lines)
    $want = @($Expected)
    $missing = @($want | Sort-Object -Unique | Where-Object { $_ -notin $ran })
    $extra = @($ran | Where-Object { ($_ -notin $want) -and ($_ -notin $Optional) } | Sort-Object -Unique)
    $wrongCount = @()
    foreach ($group in @($ran | Group-Object)) {
        $wanted = @($want | Where-Object { $_ -eq $group.Name }).Count
        if ($wanted -eq 0 -and $group.Name -in $Optional) { $wanted = 1 }
        if ($wanted -gt 0 -and $group.Count -ne $wanted) { $wrongCount += "$($group.Name) x$($group.Count) (expected x$wanted)" }
    }
    $detail = "expected $($want.Count), ran $($ran.Count); missing: $($missing -join ',') ; not expected: $($extra -join ',') ; wrong number of runs: $($wrongCount -join ',')"
    Add-Result $Name (($missing.Count -eq 0) -and ($extra.Count -eq 0) -and ($wrongCount.Count -eq 0)) $detail
}

# The index of the first line that matches $Pattern, or -1.
function Get-FirstLineIndex([string[]]$LogLines, [string]$Pattern) {
    $lines = @($LogLines)
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -cmatch $Pattern) { return $i }
    }
    return -1
}

# The task is disabled before the trays are stopped (owner decision of 2026-12-02): the log of the
# run has one line "disable: task disabled", and it comes before the first line of the stop.
function Add-DisableBeforeStop([string[]]$LogLines, [string]$When) {
    $lines = @($LogLines)
    $disabled = @($lines | Where-Object { $_ -cmatch '\bdisable: task disabled' })
    $atDisable = Get-FirstLineIndex $lines '\bdisable: task disabled'
    $atStop = Get-FirstLineIndex $lines '\bstop: '
    $ok = ($disabled.Count -eq 1) -and ($atDisable -ge 0) -and ($atStop -ge 0) -and ($atDisable -lt $atStop)
    Add-Result "task disabled before the stop of the trays ($When)" $ok "'disable: task disabled' lines $($disabled.Count), first at line $atDisable; first 'stop:' line at $atStop"
}

# Whether \Wren\Tray is there and enabled, from the task XML schtasks gives. A Settings element
# with no Enabled element means enabled, the default of the Task Scheduler.
function Get-TaskEnabledState {
    $xmlText = Get-TaskXml
    if ($null -eq $xmlText) { return [pscustomobject]@{ Enabled = $false; Detail = "schtasks reports no task \$TaskFolder\$TaskName" } }
    try {
        $value = [string]([xml]$xmlText).Task.Settings.Enabled
        $enabled = ($value -eq '') -or ($value -eq 'true')
        return [pscustomobject]@{ Enabled = $enabled; Detail = "Settings/Enabled '$value'" }
    } catch {
        return [pscustomobject]@{ Enabled = $false; Detail = "task XML could not be read: $($_.Exception.Message)" }
    }
}

function Add-TaskEnabledResult([string]$When) {
    $state = Get-TaskEnabledState
    Add-Result "task enabled ($When)" $state.Enabled $state.Detail
}

# Sets the last-write time of a file through FILE_WRITE_ATTRIBUTES only, which a running program's
# file allows. Gives 0 or the Win32 error code.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class WrenTestFileTime {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetFileTime(SafeFileHandle file, IntPtr creation, IntPtr lastAccess, ref long lastWrite);
    public static int SetLastWrite(string path, DateTime utc) {
        // FILE_WRITE_ATTRIBUTES; share read, write and delete; open an existing file.
        using (SafeFileHandle file = CreateFileW(path, 0x100, 7, IntPtr.Zero, 3, 0, IntPtr.Zero)) {
            if (file.IsInvalid) { return Marshal.GetLastWin32Error(); }
            long time = utc.ToFileTimeUtc();
            if (!SetFileTime(file, IntPtr.Zero, IntPtr.Zero, ref time)) { return Marshal.GetLastWin32Error(); }
            return 0;
        }
    }
}
'@

# The protected items after an install or an upgrade (design 11.4): the folder and each file in
# it, the shortcut, the registry key the MSI writes and the uninstall entry.
function Test-ProtectedItems([string]$When) {
    Write-Output "== Protected items after $When"
    Add-ProtectionResult "folder $ProgramDir ($When)" $ProgramDir 'file'
    foreach ($item in @(Get-ChildItem -LiteralPath $ProgramDir -Recurse -Force -ErrorAction SilentlyContinue)) {
        Add-ProtectionResult "$($item.FullName) ($When)" $item.FullName 'file'
    }
    Add-ProtectionResult "shortcut $ShortcutPath ($When)" $ShortcutPath 'file' -Shortcut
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
Add-ExactActions 'install ran exactly the install actions' (Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue) ($InstallActions + @('WrenSuppressRestart'))
Add-TaskEnabledResult 'install of A'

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

Write-Output '== Tray started by the task (needs a user signed in on the machine)'
$interactive = Get-InteractiveSessions
$pidsBefore = @()
$owners = @()
if (-not $interactive.Found) {
    Add-Note 'no interactive session' "$($interactive.Detail); the tray checks are skipped"
    Add-Skip 'tray process started by the task' 'nobody is signed in, so the task starts no tray'
} else {
    Write-Output "   interactive session: $($interactive.Detail)"
    $pidsBefore = @(Wait-Trays)
    Add-Result 'tray process started by the task (for the upgrade test)' ($pidsBefore.Count -ge 1) "pids $($pidsBefore -join ',')"
    $owners = @(Get-TrayOwners $pidsBefore)
    foreach ($o in $owners) {
        Write-Output "   tray $($o.Pid): session $($o.Session), owner SID $($o.Sid), owner is an administrator: $($o.Admin)"
    }
}

# A build of the same three-number version over another (owner decision of 2026-12-02: builds of
# one version replace each other, in either order). Windows Installer compares only the first three
# numbers, so A1 is the same version as A. The package allows same-version upgrades, so the new
# build removes the installed one like an older release: the log shows the install actions of the
# new build and the uninstall actions of the old one, and one product is left. $Pids and $Owners
# are the trays that run before the run. The trays the new build started are put in the script's
# $pidsBefore and $owners, not returned: the checks write to the output, which a caller would catch.
function Test-SameVersionRun([string]$Msi, [string]$Label, [string]$LogName, [string]$WantVersion, [int[]]$Pids, $Owners) {
    Write-Output "== A second build of the same version: $Label (owner decision of 2026-12-02: it replaces the installed build)"
    $run = Invoke-Msi @('/i', $Msi) $LogName
    Add-Result "install of $Label" ($run.Code -eq 0) "exit code $($run.Code) (log $($run.Log))"
    $log = @(Get-Content -LiteralPath $run.Log -ErrorAction SilentlyContinue)
    Add-ExactActions "$Label ran exactly the install actions of the new build and the uninstall actions of the old one" $log ($InstallActions + $UninstallActions + @('WrenSuppressRestart', 'WrenSuppressRestart'))
    Add-DisableBeforeStop $log "$Label, the uninstall of the old build"
    $entries = @(Get-WrenUninstallKeys)
    Add-Result "one uninstall entry after $Label" ($entries.Count -eq 1) "entries $($entries.Count)"
    if ($entries.Count -ge 1) {
        $entry = Get-ItemProperty -LiteralPath $entries[0].PSPath
        Add-Result "uninstall entry: version of the new build after $Label" ($entry.DisplayVersion -eq $WantVersion) "DisplayVersion $($entry.DisplayVersion) (expected $WantVersion)"
    }
    Add-Result "task present after $Label" (Test-TaskPresent) "\$TaskFolder\$TaskName"
    Add-TaskEnabledResult $Label
    $installed = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
    Add-Result "program bytes match the build after $Label" ($installed -eq $ProgramSha256) "installed $installed"
    $newPids = @()
    $newOwners = @()
    if (-not $interactive.Found) {
        Add-Skip "trays of the old build stopped ($Label)" 'nobody is signed in, so no tray ran'
        Add-Skip "a tray runs again after $Label" 'nobody is signed in, so the task starts no tray'
    } else {
        if (@($Pids).Count -eq 0) {
            Add-Skip "trays of the old build stopped ($Label)" "no tray ran before $Label (see the tray start check)"
        } else {
            $stillRunning = @(Get-TrayProcesses | Where-Object { $Pids -contains $_.Id })
            Add-Result "trays of the old build stopped ($Label)" ($stillRunning.Count -eq 0) "trays before: $(@($Pids).Count); still running from before: $($stillRunning.Count)"
            Add-GentleStopResults $log $Owners $Label
        }
        # A tray the new build's start began: one that did not run before, in each session that had a tray.
        $deadline = (Get-Date).AddSeconds($ToolLimit)
        while ($true) {
            $newPids = @(Get-TrayProcesses | Where-Object { $Pids -notcontains $_.Id } | ForEach-Object { $_.Id })
            if ($newPids.Count -gt 0 -or (Get-Date) -gt $deadline) { break }
            Start-Sleep -Seconds 2
        }
        $newOwners = @(Get-TrayOwners $newPids)
        $newSessions = @($newOwners | ForEach-Object { $_.Session } | Where-Object { $_ -ne '' } | Sort-Object -Unique)
        $wantSessions = @($Owners | ForEach-Object { $_.Session } | Where-Object { $_ -ne '' } | Sort-Object -Unique)
        $lacking = @($wantSessions | Where-Object { $newSessions -notcontains $_ })
        Add-Result "a tray runs again after $Label" (($newPids.Count -ge 1) -and ($lacking.Count -eq 0)) "new trays $($newPids -join ',') in session(s) $($newSessions -join ','); sessions with a tray before: $($wantSessions -join ','); without a new tray: $($lacking -join ',')"
        foreach ($o in $newOwners) {
            Write-Output "   tray after $Label $($o.Pid): session $($o.Session), owner SID $($o.Sid), owner is an administrator: $($o.Admin)"
        }
    }
    $script:pidsBefore = @($newPids)
    $script:owners = @($newOwners)
}

# A1 over A: a higher fourth number over a lower one. This passes whether or not the installer sees
# the fourth number, so the next run is the one that shows it is ignored.
Test-SameVersionRun $MsiA1 'A1 over A' 'same-version-a-to-a1.log' $VersionA1 $pidsBefore $owners
# A over A1: a lower fourth number over a higher one. Were the fourth number compared, A would be
# refused as a downgrade here (its removal row ends at A's three numbers, its detect row starts above
# them); the decision is that it replaces A1.
# The trays of A are then the ones the upgrade to B must stop.
Test-SameVersionRun $MsiA 'A over A1' 'same-version-a1-to-a.log' $VersionA $pidsBefore $owners

Write-Output '== Upgrade A to B'
$codeB = Get-ProductCode $MsiB
$r = Invoke-Msi @('/i', $MsiB) 'upgrade-a-to-b.log'
Add-Result 'upgrade A to B' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
# With no tray before the upgrade there is nothing to stop, so the check is skipped, not passed.
if ($pidsBefore.Count -eq 0) {
    Add-Skip 'trays of A stopped by the upgrade' 'no tray ran before the upgrade (see the tray start check)'
} else {
    $stillRunning = @(Get-TrayProcesses | Where-Object { $pidsBefore -contains $_.Id })
    Add-Result 'trays of A stopped by the upgrade' ($stillRunning.Count -eq 0) "trays before the upgrade: $($pidsBefore.Count); still running from before: $($stillRunning.Count)"
}
$hashB = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build after upgrade' ($hashB -eq $ProgramSha256) "installed $hashB"
$logB = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue

# How the trays stopped (design 5.3): the old release's uninstall, inside the upgrade, writes one
# line for the trays that ended after the stop event and one for those the fallback ended.
if (-not $interactive.Found) {
    Add-Skip 'trays ended after the stop event (gentle stop, upgrade)' 'nobody is signed in, so no tray ran'
} elseif ($pidsBefore.Count -eq 0) {
    Add-Skip 'trays ended after the stop event (gentle stop, upgrade)' 'no tray ran before the upgrade (see the tray start check)'
} else {
    Add-GentleStopResults $logB $owners 'upgrade'
}
# The upgrade runs the install actions of B and, inside RemoveExistingProducts, the uninstall
# actions of A, whose log lines are in the same log.
Add-ExactActions 'upgrade ran exactly the install actions of B and the uninstall actions of A' $logB ($InstallActions + $UninstallActions + @('WrenSuppressRestart', 'WrenSuppressRestart'))
# A is built from this source, so its uninstall disables the task before it stops the trays; B
# then registers it again, enabled.
Add-DisableBeforeStop $logB 'upgrade, the uninstall of A'
Add-TaskEnabledResult 'upgrade to B'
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
Add-ExactActions 'maintenance run ran no Wren custom action but the restart action' $maintLog @('WrenSuppressRestart')
Add-Result 'maintenance run left the task in place' (Test-TaskPresent) "\$TaskFolder\$TaskName"

Write-Output '== Downgrade attempt (design 7.1: refused by default)'
$r = Invoke-Msi @('/i', $MsiA) 'downgrade-b-to-a.log'
Add-Result 'downgrade attempt is refused' ($r.Code -eq 1603) "exit code $($r.Code) (log $($r.Log))"
# The refusal comes before InstallInitialize, so the log must show FindRelatedProducts instead.
# The restart action stands before CostInitialize; whether it runs before the refusal depends on
# where WiX places the refusal, so it may run once.
Add-ExactActions 'downgrade attempt ran no Wren custom action but the restart action' (Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue) @() 'FindRelatedProducts' @('WrenSuppressRestart')
$hashAfterDowngrade = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'downgrade left the B files' ($hashAfterDowngrade -eq $ProgramSha256) "installed $hashAfterDowngrade"
Add-Result 'downgrade left the product as B' ((@(Get-WrenUninstallKeys)).Count -eq 1 -and (Test-TaskPresent)) 'one uninstall entry and the task'

Write-Output '== A run with both REINSTALL and REMOVE (refused: it may be a repair in fact)'
# The installer evaluates REINSTALL after REMOVE, and a later one may reset what an earlier one set,
# so such a run may reinstall the product while REMOVE still reads ALL. The package refuses it
# before the costing, for every user: the run ends with 1603 and changes nothing.
$bothSession = Get-InteractiveSessions
$traysBeforeBoth = @()
if ($bothSession.Found) { $traysBeforeBoth = @(Wait-Trays | Sort-Object) }
$r = Invoke-Msi @('/i', $codeB, 'REINSTALL=ALL', 'REMOVE=ALL') 'reinstall-with-remove.log'
Add-Result 'a run with both REINSTALL and REMOVE is refused (1603)' ($r.Code -eq 1603) "exit code $($r.Code) (log $($r.Log))"
# The refusal comes before CostInitialize and InstallInitialize, so the log must show
# FindRelatedProducts as run instead.
Add-ExactActions 'the run with both ran no Wren action but the restart action and the refusal' (Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue) @('WrenSuppressRestart', 'WrenRefuseReinstallWithRemove') 'FindRelatedProducts'
$hashBoth = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'the run with both left the B files' ($hashBoth -eq $ProgramSha256) "installed $hashBoth"
Add-Result 'the run with both left the product as B' ((@(Get-WrenUninstallKeys)).Count -eq 1 -and (Test-TaskPresent)) 'one uninstall entry and the task'
Add-TaskEnabledResult 'refused run with both REINSTALL and REMOVE'
if ($traysBeforeBoth.Count -eq 0) {
    Add-Skip 'the trays are the same processes after the refused run with both' "no tray ran before it ($($bothSession.Detail))"
} else {
    $traysAfterBoth = @(Get-TrayProcesses | ForEach-Object { $_.Id } | Sort-Object)
    Add-Result 'the trays are the same processes after the refused run with both' (($traysAfterBoth -join ',') -eq ($traysBeforeBoth -join ',')) "before $($traysBeforeBoth -join ','); after $($traysAfterBoth -join ',')"
}

Write-Output '== Repair as administrator (design 7.1: the repair stops the trays and starts them again)'
# The trays that run before the repair: those the upgrade's start began.
$repairSession = Get-InteractiveSessions
$pidsBeforeRepair = @()
$ownersRepair = @()
if ($repairSession.Found) {
    $pidsBeforeRepair = @(Wait-Trays)
    $ownersRepair = @(Get-TrayOwners $pidsBeforeRepair)
    foreach ($o in $ownersRepair) {
        Write-Output "   tray before the repair $($o.Pid): session $($o.Session), owner SID $($o.Sid), owner is an administrator: $($o.Admin)"
    }
}
# The installed program gets an old last-write time first, so the checks after the repair show
# that the repair copied wren.exe again (a copy put off to the next restart leaves the old time).
$MarkerTime = [datetime]::SpecifyKind([datetime]'2001-01-01T00:00:00', 'Utc')
$markCode = [WrenTestFileTime]::SetLastWrite($Program, $MarkerTime)
Add-Result 'old last-write time put on wren.exe before the repair' ($markCode -eq 0) "Win32 code $markCode"
# REBOOT is not given on the command line: the repair must rely on the package's own default and
# its action WrenSuppressRestart, which keeps every run without the full window suppressed
# (msiexec does not turn /norestart into REBOOT on a repair). Should that not work, this throwaway
# machine restarts here, and the run ends without a summary: that is a failure.
$r = Invoke-Msi @('/fa', $codeB) 'repair-admin.log'
Add-Result 'repair as administrator exits 0' ($r.Code -eq 0) "exit code $($r.Code) (3010, a restart needed, fails too; log $($r.Log))"
$repairLog = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
Add-ExactActions 'repair ran exactly the repair actions' $repairLog ($RepairActions + @('WrenSuppressRestart'))
Add-DisableBeforeStop $repairLog 'repair'
$restartLines = @($repairLog | Select-String -Pattern 'requires a system restart|ReplacedInUseFiles' | ForEach-Object { $_.Line.Trim() })
Add-Result 'repair needs no restart' ($restartLines.Count -eq 0) ($(if ($restartLines.Count) { $restartLines -join ' | ' } else { 'no restart line in the log' }))
# The repair's own task action wrote its outcome; its rollback did not run, so there is one line.
$registered = @($repairLog | Select-String -Pattern '\bregister: done' | ForEach-Object { $_.Line.Trim() })
Add-Result 'repair registered the task (one "register: done" line)' ($registered.Count -eq 1) "lines $($registered.Count)"

if (-not $repairSession.Found) {
    Add-Skip 'trays stopped by the repair' "nobody is signed in, so no tray ran ($($repairSession.Detail))"
    Add-Skip 'a tray runs again after the repair' 'nobody is signed in, so the task starts no tray'
} else {
    if ($pidsBeforeRepair.Count -eq 0) {
        Add-Skip 'trays stopped by the repair' 'no tray ran before the repair (see the tray start check)'
    } else {
        $stillRunning = @(Get-TrayProcesses | Where-Object { $pidsBeforeRepair -contains $_.Id })
        Add-Result 'trays stopped by the repair' ($stillRunning.Count -eq 0) "trays before the repair: $($pidsBeforeRepair.Count); still running from before: $($stillRunning.Count)"
        Add-GentleStopResults $repairLog $ownersRepair 'repair'
    }
    # A tray the repair's start began: a process of the program that did not run before the repair,
    # in each session that had a tray before it (in any session when none had).
    $deadline = (Get-Date).AddSeconds($ToolLimit)
    while ($true) {
        $newPids = @(Get-TrayProcesses | Where-Object { $pidsBeforeRepair -notcontains $_.Id } | ForEach-Object { $_.Id })
        if ($newPids.Count -gt 0 -or (Get-Date) -gt $deadline) { break }
        Start-Sleep -Seconds 2
    }
    $newOwners = @(Get-TrayOwners $newPids)
    $newSessions = @($newOwners | ForEach-Object { $_.Session } | Where-Object { $_ -ne '' } | Sort-Object -Unique)
    $wantSessions = @($ownersRepair | ForEach-Object { $_.Session } | Where-Object { $_ -ne '' } | Sort-Object -Unique)
    $lacking = @($wantSessions | Where-Object { $newSessions -notcontains $_ })
    $started = @($repairLog | Select-String -Pattern '\bstart: done' | ForEach-Object { $_.Line.Trim() })
    $detail = "new trays $($newPids -join ',') in session(s) $($newSessions -join ','); sessions with a tray before: $($wantSessions -join ','); without a new tray: $($lacking -join ','); start lines in the log: $($started.Count)"
    Add-Result 'a tray runs again after the repair' (($newPids.Count -ge 1) -and ($lacking.Count -eq 0)) $detail
    Add-Result 'repair started the task (one "start: done" line)' ($started.Count -eq 1) "lines $($started.Count)"
}

$hashRepair = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
Add-Result 'program bytes match the build after repair' ($hashRepair -eq $ProgramSha256) "installed $hashRepair"
$timeRepair = if (Test-Path -LiteralPath $Program) { (Get-Item -LiteralPath $Program).LastWriteTimeUtc } else { $MarkerTime }
Add-Result 'repair copied wren.exe again (the old last-write time is gone)' (($markCode -eq 0) -and ($timeRepair -ne $MarkerTime)) "last-write time $($timeRepair.ToString('o')) (marker $($MarkerTime.ToString('o')))"
Add-Result 'task registered after the repair' (Test-TaskPresent) "\$TaskFolder\$TaskName"
Add-TaskEnabledResult 'repair'
Test-ProtectedItems 'repair'
Test-TaskProtected 'repair'

Write-Output '== Repair with a task folder that is not the package''s (owner decision of 2026-12-02: it fails before it changes anything)'
# The folder \Wren gets one more entry in its list (Everyone may read), so the package no longer
# counts it as its own; the task in it is left as it is. The repair must end with 1603 at its first
# Wren action, the check of the folder, before the disable and the stop: its log has no disable,
# stop, start or enable line, and the trays are the same processes as before. The package's own
# list is put back afterwards, also when the run fails in another way.
$PackageFolderSddl = 'D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;AU)'
$foreignSddl = $PackageFolderSddl + '(A;;FR;;;WD)'
$foreignSession = Get-InteractiveSessions
$traysBeforeForeign = @()
if ($foreignSession.Found) { $traysBeforeForeign = @(Wait-Trays | Sort-Object) }
$folderChanged = $false
$foreignRun = $null
try {
    try {
        $schedule = New-Object -ComObject Schedule.Service
        $schedule.Connect()
        $schedule.GetFolder('\').GetFolder($TaskFolder).SetSecurityDescriptor($foreignSddl, 0)
        $folderChanged = $true
    } catch {
        Add-Result 'task folder made foreign for the repair test' $false $_.Exception.Message
    }
    if ($folderChanged) {
        $foreignRun = Invoke-Msi @('/fa', $codeB) 'repair-foreign-folder.log'
    }
} finally {
    if ($folderChanged) {
        $restored = $false
        $restoredDetail = ''
        try {
            $schedule = New-Object -ComObject Schedule.Service
            $schedule.Connect()
            $folder = $schedule.GetFolder('\').GetFolder($TaskFolder)
            $folder.SetSecurityDescriptor($PackageFolderSddl, 0)
            $restoredDetail = [string]$folder.GetSecurityDescriptor(7)
            $restored = (($restoredDetail.StartsWith('O:BA') -or $restoredDetail.StartsWith('O:SY')) -and ($restoredDetail -notmatch ';WD\)'))
        } catch {
            $restoredDetail = $_.Exception.Message
        }
        Add-Result 'the package''s list put back on the task folder' $restored "descriptor $restoredDetail"
    }
}
if ($null -ne $foreignRun) {
    Add-Result 'repair with a foreign task folder fails (1603)' ($foreignRun.Code -eq 1603) "exit code $($foreignRun.Code) (log $($foreignRun.Log))"
    $foreignLog = @(Get-Content -LiteralPath $foreignRun.Log -ErrorAction SilentlyContinue)
    $checkLines = @($foreignLog | Where-Object { $_ -cmatch '\bcheck: the task folder is not the package' })
    Add-Result 'the check of the task folder refused it (one line)' ($checkLines.Count -eq 1) "lines $($checkLines.Count)"
    $changed = @($foreignLog | Where-Object { $_ -cmatch '\b(disable|stop|start|enable|register): ' } | ForEach-Object { $_.Trim() })
    Add-Result 'no disable, stop, start, enable or register line in the log of the refused repair' ($changed.Count -eq 0) ($(if ($changed.Count) { $changed -join ' | ' } else { 'none' }))
    Add-TaskEnabledResult 'refused repair'
    $hashForeign = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
    Add-Result 'program bytes match the build after the refused repair' ($hashForeign -eq $ProgramSha256) "installed $hashForeign"
    if ($traysBeforeForeign.Count -eq 0) {
        Add-Skip 'the trays are the same processes after the refused repair' "no tray ran before it ($($foreignSession.Detail))"
    } else {
        $traysAfterForeign = @(Get-TrayProcesses | ForEach-Object { $_.Id } | Sort-Object)
        $same = (($traysAfterForeign -join ',') -eq ($traysBeforeForeign -join ','))
        Add-Result 'the trays are the same processes after the refused repair' $same "before $($traysBeforeForeign -join ','); after $($traysAfterForeign -join ',')"
    }
}

Write-Output '== Repair with the trays held (owner decision of 2026-12-02: the task is disabled during the stop)'
# The log line "disable: task disabled" does not show that the task really was disabled, and the
# registration after the files enables it anyway. Here every tray is suspended before a repair, so
# it cannot answer the stop event, and the stop waits its 10 seconds before the fallback ends it.
# The task is read in that time: it must be disabled. The trays are resumed only after msiexec has
# ended, in case the fallback did not end them. This needs a tray, so a signed-in user.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WrenTestSuspend {
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);
    [DllImport("ntdll.dll")]
    static extern int NtSuspendProcess(IntPtr process);
    [DllImport("ntdll.dll")]
    static extern int NtResumeProcess(IntPtr process);
    // Gives the NTSTATUS of the call (0 is success), or -1 when the process cannot be opened.
    public static int Suspend(int pid) { return Call(pid, true); }
    public static int Resume(int pid) { return Call(pid, false); }
    static int Call(int pid, bool suspend) {
        // PROCESS_SUSPEND_RESUME.
        IntPtr process = OpenProcess(0x0800, false, pid);
        if (process == IntPtr.Zero) { return -1; }
        try { return suspend ? NtSuspendProcess(process) : NtResumeProcess(process); }
        finally { CloseHandle(process); }
    }
}
'@
$heldSession = Get-InteractiveSessions
$heldPids = @()
if ($heldSession.Found) { $heldPids = @(Wait-Trays) }
if ($heldPids.Count -eq 0) {
    Add-Skip 'task disabled while the repair waits for the held trays' "no tray runs ($($heldSession.Detail))"
} else {
    # A tray of another user is opened with the debug privilege, which an elevated administrator
    # holds but does not have on.
    try { [System.Diagnostics.Process]::EnterDebugMode() } catch { }
    $suspendCodes = @($heldPids | ForEach-Object { [WrenTestSuspend]::Suspend($_) })
    $suspended = @($suspendCodes | Where-Object { $_ -eq 0 }).Count
    Add-Result 'every tray suspended before the held repair' ($suspended -eq $heldPids.Count) "trays $($heldPids -join ','); status $($suspendCodes -join ',')"
    $heldLog = Join-Path $Work 'repair-held.log'
    $heldArgs = @('/fa', $codeB, '/qn', '/norestart', '/l*v', ('"' + $heldLog + '"'))
    $heldMsi = $null
    $seenDisabled = $false
    $lastState = 'not read'
    $resumeCodes = @()
    # The trays stay suspended until msiexec has ended. The stop event is a manual-reset event and
    # stays set while the stop waits, so a tray resumed earlier would see it and end by itself, and
    # the fallback would not be shown. The finally resumes them in every case; a tray the fallback
    # ended can no longer be opened, which gives -1 and is no fault.
    try {
        $heldMsi = Start-Process -FilePath 'msiexec.exe' -ArgumentList $heldArgs -PassThru -WindowStyle Hidden
        # The handle is taken at once: without it Windows PowerShell may give no exit code later.
        $null = $heldMsi.Handle
        # Poll until the task reads disabled, msiexec ends, or the time limit is reached.
        $deadline = (Get-Date).AddSeconds($MsiexecLimit)
        while ((-not $heldMsi.HasExited) -and ((Get-Date) -lt $deadline)) {
            $state = Get-TaskEnabledState
            $lastState = $state.Detail
            if ($state.Detail -ceq "Settings/Enabled 'false'") { $seenDisabled = $true; break }
            Start-Sleep -Milliseconds 300
        }
        if (-not $heldMsi.WaitForExit($MsiexecLimit * 1000)) {
            try { $heldMsi.Kill() } catch { }
            Add-Result 'held repair ended in its time limit' $false "log $heldLog"
        }
    } finally {
        $resumeCodes = @($heldPids | ForEach-Object { [WrenTestSuspend]::Resume($_) })
    }
    Add-Result 'task disabled while the repair waits for the held trays' $seenDisabled "last state read: $lastState; resume status after msiexec ended $($resumeCodes -join ',')"
    $heldCode = if (($null -ne $heldMsi) -and $heldMsi.HasExited) { $heldMsi.ExitCode } else { -1 }
    Add-Result 'held repair exits 0' ($heldCode -eq 0) "exit code $heldCode (log $heldLog)"
    $heldLines = @(Get-Content -LiteralPath $heldLog -ErrorAction SilentlyContinue)
    Add-DisableBeforeStop $heldLines 'held repair'
    # The held trays did not answer the stop event, so the fallback ended them.
    $byFallback = @(Get-StopOutcomePids $heldLines 'ended by the fallback')
    $notByFallback = @($heldPids | Where-Object { $byFallback -notcontains $_ })
    Add-Result 'the held trays were ended by the fallback' ($notByFallback.Count -eq 0) "held $($heldPids -join ','); ended by the fallback $($byFallback -join ',')"
    Add-TaskEnabledResult 'held repair'
}

Write-Output '== Failed repair (owner decision of 2026-12-02: a failed repair leaves the task enabled)'
# The repair is made to fail at InstallFiles, after the disable and the stop: SYSTEM, which the
# installer service runs as, is denied writing and deleting the installed LICENSE, so the installer
# can neither replace it nor move it aside. The run must end with 1603 and roll back, and the
# rollback must enable the task before it starts the trays again. The rule is removed afterwards.
# icacls changes only the discretionary list (Set-Acl would write the owner as well).
$failSession = Get-InteractiveSessions
$icacls = Join-Path $env:SystemRoot 'System32\icacls.exe'
$deny = Invoke-Limited $icacls @($License, '/deny', '*S-1-5-18:(W,D)') $ToolLimit 'icacls-deny'
$denied = (-not $deny.TimedOut) -and ($deny.Code -eq 0)
if (-not $denied) {
    Add-Result 'deny rule put on LICENSE for the failed repair' $false "icacls exit code $($deny.Code) (time limit reached: $($deny.TimedOut))"
} else {
    $r = Invoke-Msi @('/fa', $codeB) 'repair-failed.log'
    $undeny = Invoke-Limited $icacls @($License, '/remove:d', '*S-1-5-18') $ToolLimit 'icacls-remove'
    Add-Result 'deny rule removed from LICENSE after the failed repair' ((-not $undeny.TimedOut) -and ($undeny.Code -eq 0)) "icacls exit code $($undeny.Code)"
    $failLog = @(Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue)
    # Without a failure this part proves nothing, so a run that did not fail is a failed check.
    Add-Result 'the repair failed as the test set it up (1603)' ($r.Code -eq 1603) "exit code $($r.Code) (log $($r.Log))"
    if ($r.Code -eq 1603) {
        Add-DisableBeforeStop $failLog 'failed repair'
        $atDisable = Get-FirstLineIndex $failLog '\bdisable: task disabled'
        $atEnable = Get-FirstLineIndex $failLog '\benable: task enabled'
        $enableLines = @($failLog | Where-Object { $_ -cmatch '\benable: task enabled' })
        Add-Result 'the rollback enabled the task (one "enable: task enabled" line after the disable)' (($enableLines.Count -eq 1) -and ($atDisable -ge 0) -and ($atEnable -gt $atDisable)) "lines $($enableLines.Count); disable at line $atDisable, enable at line $atEnable"
    }
    Add-TaskEnabledResult 'failed repair'
    $hashFailed = if (Test-Path -LiteralPath $Program) { (Get-FileHash -LiteralPath $Program -Algorithm SHA256).Hash } else { '' }
    Add-Result 'program bytes match the build after the failed repair' ($hashFailed -eq $ProgramSha256) "installed $hashFailed"
    if ($failSession.Found) {
        $trays = @(Wait-Trays)
        Add-Result 'a tray runs again after the failed repair' ($trays.Count -ge 1) "pids $($trays -join ',')"
    } else {
        Add-Skip 'a tray runs again after the failed repair' 'nobody is signed in, so the task starts no tray'
    }
}

Write-Output '== Tables of the MSI (B)'
$tables = @{}
$tables.CustomAction = Get-MsiRows $MsiB 'SELECT Action, Type, Source, Target FROM CustomAction' 4
$tables.Sequence = Get-MsiRows $MsiB 'SELECT Action, Sequence, Condition FROM InstallExecuteSequence' 3
$tables.UiSequence = Get-MsiRows $MsiB 'SELECT Action, Sequence, Condition FROM InstallUISequence' 3
$tables.File = Get-MsiRows $MsiB 'SELECT File, Component_, FileName FROM File' 3
$tables.Binary = Get-MsiRows $MsiB 'SELECT Name FROM Binary' 1
$tables.Shortcut = Get-MsiRows $MsiB 'SELECT Shortcut, Component_, Name, Target FROM Shortcut' 4
$tables.Upgrade = Get-MsiRows $MsiB 'SELECT UpgradeCode, VersionMin, VersionMax, Attributes FROM Upgrade' 4
foreach ($row in $tables.CustomAction) { Write-Output ("   CA: " + ($row -join ' | ')) }
foreach ($row in $tables.Sequence) { Write-Output ("   SEQ: " + ($row -join ' | ')) }
foreach ($row in @($tables.UiSequence | Where-Object { $_[0] -like '*Wren*' })) { Write-Output ("   UI SEQ: " + ($row -join ' | ')) }
foreach ($row in $tables.File) { Write-Output ("   FILE: " + ($row -join ' | ')) }
foreach ($row in $tables.Shortcut) { Write-Output ("   SHORTCUT: " + ($row -join ' | ')) }
$fileNames = @($tables.File | ForEach-Object { $_[2] })
Add-Result 'the File table holds the program and the licence' (($fileNames -contains 'wren.exe') -and ($fileNames -contains 'LICENSE')) "files: $($fileNames -join ', ')"
Add-Result 'one shortcut, from the Shortcut table' ($tables.Shortcut.Count -eq 1) "shortcuts $($tables.Shortcut.Count)"
# Each custom action: its type, its source and its target. 51 sets a property (the program path
# from the installer's own folder property); 3073 is a deferred DLL action that runs as SYSTEM and
# fails the run when it fails; 3137 is the same whose result is ignored; 3393 is a rollback that
# runs as SYSTEM, result ignored.
$ProgramValue = '[ProgramFiles64Folder]Wren\wren.exe'
$expectedCa = [ordered]@{
    'SetWrenStopTraysRemove'        = @('51', 'WrenStopTraysRemove', $ProgramValue)
    'WrenStopTraysRemove'           = @('3073', 'WrenMsiCa', 'WrenStopTrays')
    'SetWrenRegisterTask'           = @('51', 'WrenRegisterTask', $ProgramValue)
    'WrenRegisterTask'              = @('3073', 'WrenMsiCa', 'WrenRegisterTask')
    'SetWrenStartTask'              = @('51', 'WrenStartTask', $ProgramValue)
    'WrenStartTask'                 = @('3137', 'WrenMsiCa', 'WrenStartTask')
    'SetWrenRemoveTask'             = @('51', 'WrenRemoveTask', $ProgramValue)
    'WrenRemoveTask'                = @('3073', 'WrenMsiCa', 'WrenRemoveTask')
    'WrenRollbackRegisterTask'      = @('3393', 'WrenMsiCa', 'WrenRollbackRegisterTask')
    'SetWrenStopTraysRollback'      = @('51', 'WrenStopTraysRollback', $ProgramValue)
    'WrenStopTraysRollback'         = @('3393', 'WrenMsiCa', 'WrenStopTrays')
    'SetWrenRollbackRemoveTask'     = @('51', 'WrenRollbackRemoveTask', $ProgramValue)
    'WrenRollbackRemoveTask'        = @('3393', 'WrenMsiCa', 'WrenRollbackRemoveTask')
    'SetWrenStopTraysRepair'        = @('51', 'WrenStopTraysRepair', $ProgramValue)
    'WrenStopTraysRepair'           = @('3073', 'WrenMsiCa', 'WrenStopTrays')
    'SetWrenRegisterTaskRepair'     = @('51', 'WrenRegisterTaskRepair', $ProgramValue)
    'WrenRegisterTaskRepair'        = @('3073', 'WrenMsiCa', 'WrenRegisterTask')
    'SetWrenStartTaskRepair'        = @('51', 'WrenStartTaskRepair', $ProgramValue)
    'WrenStartTaskRepair'           = @('3137', 'WrenMsiCa', 'WrenStartTask')
    'SetWrenRepairStartRollback'    = @('51', 'WrenRepairStartRollback', $ProgramValue)
    'WrenRepairStartRollback'       = @('3393', 'WrenMsiCa', 'WrenStartTask')
    'SetWrenRepairRegisterRollback' = @('51', 'WrenRepairRegisterRollback', $ProgramValue)
    'WrenRepairRegisterRollback'    = @('3393', 'WrenMsiCa', 'WrenRollbackRemoveTask')
    'SetWrenRepairStopRollback'     = @('51', 'WrenRepairStopRollback', $ProgramValue)
    'WrenRepairStopRollback'        = @('3393', 'WrenMsiCa', 'WrenStopTrays')
    # The disable before the stop and the enable of its rollback (owner decision of 2026-12-02).
    'SetWrenRemoveEnableRollback'   = @('51', 'WrenRemoveEnableRollback', $ProgramValue)
    'WrenRemoveEnableRollback'      = @('3393', 'WrenMsiCa', 'WrenEnableTask')
    'SetWrenDisableTaskRemove'      = @('51', 'WrenDisableTaskRemove', $ProgramValue)
    'WrenDisableTaskRemove'         = @('3073', 'WrenMsiCa', 'WrenDisableTask')
    'SetWrenRepairEnableRollback'   = @('51', 'WrenRepairEnableRollback', $ProgramValue)
    'WrenRepairEnableRollback'      = @('3393', 'WrenMsiCa', 'WrenEnableTask')
    'SetWrenDisableTaskRepair'      = @('51', 'WrenDisableTaskRepair', $ProgramValue)
    'WrenDisableTaskRepair'         = @('3073', 'WrenMsiCa', 'WrenDisableTask')
    # The check of the task folder, first on a repair (owner decision of 2026-12-02).
    'SetWrenCheckTaskFolderRepair'  = @('51', 'WrenCheckTaskFolderRepair', $ProgramValue)
    'WrenCheckTaskFolderRepair'     = @('3073', 'WrenMsiCa', 'WrenCheckTaskFolder')
    # Two 51 that set or clear REBOOT (an empty value removes it; [WrenNoValue] is never set), and
    # 19 that ends the run with an error: immediate, as no one.
    'WrenSuppressRestart'           = @('51', 'REBOOT', 'ReallySuppress')
    'WrenAllowRestartPrompt'        = @('51', 'REBOOT', '[WrenNoValue]')
    'WrenRefuseRepairWithoutAdministrator' = @('19', '', 'A repair of [ProductName] needs an administrator.')
    'WrenRefuseReinstallWithRemove' = @('19', '', '[ProductName] cannot be repaired and removed in one run. Run a repair or an uninstall on its own.')
}
$caNames = @($tables.CustomAction | ForEach-Object { $_[0] })
$extra = @($caNames | Where-Object { $_ -notin $expectedCa.Keys })
Add-Result 'custom actions are exactly the design set' (($extra.Count -eq 0) -and ($caNames.Count -eq $expectedCa.Count)) "custom actions $($caNames.Count) of $($expectedCa.Count); not in the design: $($extra -join ',')"
$wrongCa = @()
foreach ($name in $expectedCa.Keys) {
    $row = @($tables.CustomAction | Where-Object { $_[0] -eq $name })
    $want = $expectedCa[$name]
    if ($row.Count -ne 1) { $wrongCa += "$name missing"; continue }
    $have = @($row[0][1], $row[0][2], $row[0][3])
    if (($have[0] -ne $want[0]) -or ($have[1] -ne $want[1]) -or ($have[2] -ne $want[2])) { $wrongCa += "$name is $($have -join ' | ')" }
}
Add-Result 'every custom action has its design type, source and target' ($wrongCa.Count -eq 0) ($(if ($wrongCa.Count) { $wrongCa -join '; ' } else { 'all as expected' }))
# No run of the package restarts the computer by itself, and the Restart Manager is not used: the
# package's own step stops the trays (design 5.3). The default REBOOT starts with R, which Windows
# Installer reads as ReallySuppress; its full text marks it as the package's own.
$props = Get-MsiRows $MsiB "SELECT Property, Value FROM Property WHERE Property='REBOOT' OR Property='MSIRESTARTMANAGERCONTROL' OR Property='MSIUSEREALADMINDETECTION'" 2
$reboot = @($props | Where-Object { $_[0] -eq 'REBOOT' } | ForEach-Object { $_[1] })
$rmControl = @($props | Where-Object { $_[0] -eq 'MSIRESTARTMANAGERCONTROL' } | ForEach-Object { $_[1] })
$realAdmin = @($props | Where-Object { $_[0] -eq 'MSIUSEREALADMINDETECTION' } | ForEach-Object { $_[1] })
Add-Result 'the package sets REBOOT=ReallySuppressByPackage' (($reboot.Count -eq 1) -and ($reboot[0] -ceq 'ReallySuppressByPackage')) "REBOOT '$($reboot -join ',')'"
Add-Result 'the package sets MSIRESTARTMANAGERCONTROL=Disable' (($rmControl.Count -eq 1) -and ($rmControl[0] -eq 'Disable')) "MSIRESTARTMANAGERCONTROL '$($rmControl -join ',')'"
# AdminUser, which the refusal of a repair reads, must come from the user's real rights.
Add-Result 'the package sets MSIUSEREALADMINDETECTION=1' (($realAdmin.Count -eq 1) -and ($realAdmin[0] -eq '1')) "MSIUSEREALADMINDETECTION '$($realAdmin -join ',')'"
Add-Result 'one binary: the custom-action DLL' ($tables.Binary.Count -eq 1) "binaries: $(@($tables.Binary | ForEach-Object { $_[0] }) -join ',')"
$uc = @($tables.Upgrade | Where-Object { $_[0] -eq '{76F2E93A-9198-4EF6-8D6D-3FEF78D0D4DB}' })
Add-Result 'upgrade table uses the design upgrade code' ($uc.Count -ge 1) "rows for the upgrade code: $($uc.Count) of $($tables.Upgrade.Count)"
function Get-SeqNo([string]$Action) { $row = @($tables.Sequence | Where-Object { $_[0] -eq $Action }); if ($row.Count -ne 1) { return $null } else { return [int]$row[0][1] } }
foreach ($pair in @(@('WrenRollbackRegisterTask', 'WrenRegisterTask'), @('WrenStopTraysRollback', 'WrenStartTask'), @('WrenRollbackRemoveTask', 'WrenRemoveTask'),
        @('WrenRepairStartRollback', 'WrenStopTraysRepair'), @('WrenRepairRegisterRollback', 'WrenRegisterTaskRepair'), @('WrenRepairStopRollback', 'WrenStartTaskRepair'),
        @('WrenRemoveEnableRollback', 'WrenDisableTaskRemove'), @('WrenRepairEnableRollback', 'WrenDisableTaskRepair'))) {
    $r1 = Get-SeqNo $pair[0]; $r2 = Get-SeqNo $pair[1]
    Add-Result "rollback $($pair[0]) is before $($pair[1])" (($null -ne $r1) -and ($null -ne $r2) -and ($r1 -lt $r2)) "sequence $r1 and $r2"
}
foreach ($name in @('WrenStopTraysRemove', 'WrenRegisterTask', 'WrenStartTask', 'WrenRemoveTask', 'WrenStopTraysRollback', 'WrenRollbackRemoveTask',
        'WrenStopTraysRepair', 'WrenRegisterTaskRepair', 'WrenStartTaskRepair', 'WrenRepairStartRollback', 'WrenRepairRegisterRollback', 'WrenRepairStopRollback',
        'WrenRemoveEnableRollback', 'WrenDisableTaskRemove', 'WrenRepairEnableRollback', 'WrenDisableTaskRepair', 'WrenCheckTaskFolderRepair')) {
    $d = Get-SeqNo $name; $set = Get-SeqNo "Set$name"
    Add-Result "setter of $name is before it" (($null -ne $d) -and ($null -ne $set) -and ($set -lt $d)) "sequence $set and $d"
}
# The repair's stop runs in the script between RemoveExistingProducts and InstallFiles; the task
# and the start of the repair run after InstallFiles, the start last.
$seqRep = Get-SeqNo 'RemoveExistingProducts'; $seqFiles = Get-SeqNo 'InstallFiles'
$seqStop = Get-SeqNo 'WrenStopTraysRepair'; $seqReg = Get-SeqNo 'WrenRegisterTaskRepair'; $seqStart = Get-SeqNo 'WrenStartTaskRepair'
$placed = ($null -ne $seqRep) -and ($null -ne $seqFiles) -and ($null -ne $seqStop) -and ($null -ne $seqReg) -and ($null -ne $seqStart) -and
    ($seqRep -lt $seqStop) -and ($seqStop -lt $seqFiles) -and ($seqFiles -lt $seqReg) -and ($seqReg -lt $seqStart)
Add-Result 'repair: stop after RemoveExistingProducts and before InstallFiles, task and start after InstallFiles' $placed "RemoveExistingProducts $seqRep, stop $seqStop, InstallFiles $seqFiles, task $seqReg, start $seqStart"
# The disable comes before the stop, on a repair and on an uninstall; the rollback that enables the
# task comes after the repair's rollback that starts the trays, so that on a rollback (which runs in
# the reverse order) the task is enabled before that start.
$seqDisRep = Get-SeqNo 'WrenDisableTaskRepair'; $seqEnRep = Get-SeqNo 'WrenRepairEnableRollback'; $seqStartRb = Get-SeqNo 'WrenRepairStartRollback'
$seqDisRem = Get-SeqNo 'WrenDisableTaskRemove'; $seqStopRem = Get-SeqNo 'WrenStopTraysRemove'
$disablePlaced = ($null -ne $seqDisRep) -and ($null -ne $seqEnRep) -and ($null -ne $seqStartRb) -and ($null -ne $seqDisRem) -and ($null -ne $seqStopRem) -and ($null -ne $seqStop) -and
    ($seqStartRb -lt $seqEnRep) -and ($seqEnRep -lt $seqDisRep) -and ($seqDisRep -lt $seqStop) -and ($seqDisRem -lt $seqStopRem)
Add-Result 'disable before the stop; the enable rollback after the start rollback' $disablePlaced "repair: start rollback $seqStartRb, enable rollback $seqEnRep, disable $seqDisRep, stop $seqStop; uninstall: disable $seqDisRem, stop $seqStopRem"
# The check of the task folder is the repair's first Wren action in the script: after
# RemoveExistingProducts (so after InstallInitialize, as a deferred action must be) and before the
# setter of the start rollback, so that no rollback of the repair is recorded when it fails.
$seqCheck = Get-SeqNo 'WrenCheckTaskFolderRepair'; $seqSetStartRb = Get-SeqNo 'SetWrenRepairStartRollback'
$repairSeqs = @($RepairActions | Where-Object { $_ -ne 'SetWrenCheckTaskFolderRepair' -and $_ -ne 'WrenCheckTaskFolderRepair' } | ForEach-Object { Get-SeqNo $_ })
$checkFirst = ($null -ne $seqCheck) -and ($null -ne $seqRep) -and ($null -ne $seqSetStartRb) -and ($seqRep -lt $seqCheck) -and ($seqCheck -lt $seqSetStartRb) -and
    (@($repairSeqs | Where-Object { ($null -eq $_) -or ($_ -le $seqCheck) }).Count -eq 0)
Add-Result 'repair: the check of the task folder comes first, before any rollback is recorded' $checkFirst "RemoveExistingProducts $seqRep, check $seqCheck, setter of the start rollback $seqSetStartRb"
# Builds of the same three-number version replace each other (owner decision of 2026-12-02): the
# upgrade row that removes products (not only-detect, 0x2) includes its highest version (0x200).
$removeRows = @($tables.Upgrade | Where-Object { $_[0] -eq '{76F2E93A-9198-4EF6-8D6D-3FEF78D0D4DB}' -and (([int]$_[3] -band 0x2) -eq 0) })
$inclusive = ($removeRows.Count -eq 1) -and (([int]$removeRows[0][3] -band 0x200) -ne 0) -and ($removeRows[0][2] -eq $VersionB)
Add-Result 'upgrade row removes the same three-number version (VersionMax inclusive)' $inclusive "rows that remove: $($removeRows.Count); $(@($removeRows | ForEach-Object { $_ -join ' | ' }) -join '; ')"
# The restart actions, the refusal for a user who is not an administrator and the refusal of a run
# with both REINSTALL and REMOVE come before CostInitialize, so before any action that runs as
# SYSTEM; REBOOT is settled before a refusal ends the run.
$seqSuppress = Get-SeqNo 'WrenSuppressRestart'; $seqAllow = Get-SeqNo 'WrenAllowRestartPrompt'; $seqRefuse = Get-SeqNo 'WrenRefuseRepairWithoutAdministrator'
$seqRefuseBoth = Get-SeqNo 'WrenRefuseReinstallWithRemove'; $seqCost = Get-SeqNo 'CostInitialize'
$early = ($null -ne $seqSuppress) -and ($null -ne $seqAllow) -and ($null -ne $seqRefuse) -and ($null -ne $seqRefuseBoth) -and ($null -ne $seqCost) -and
    ($seqSuppress -lt $seqAllow) -and ($seqAllow -lt $seqRefuse) -and ($seqRefuse -lt $seqRefuseBoth) -and ($seqRefuseBoth -lt $seqCost)
Add-Result 'restart actions and both refusals, all before CostInitialize' $early "suppress $seqSuppress, allow prompt $seqAllow, refusal $seqRefuse, refusal of REINSTALL with REMOVE $seqRefuseBoth, CostInitialize $seqCost"
# Each Wren action has exactly the condition of its kind of run, so it runs on that kind only:
# first install and upgrade, repair, or uninstall. A maintenance run (no REINSTALL, no REMOVE) and a
# downgrade attempt meet none of them.
$wantCond = @{}
foreach ($a in $InstallActions) { $wantCond[$a] = $CondInstall }
foreach ($a in $RepairActions) { $wantCond[$a] = $CondRepair }
foreach ($a in $UninstallActions) { $wantCond[$a] = $CondUninstall }
foreach ($a in $DisableActions) { $wantCond[$a] = $wantCond[$a] + ' AND NOT RollbackDisabled' }
# The restart actions (owner decision of 2026-12-02) and the refusal of a repair by a user who is
# not an administrator (owner decision of 2026-12-01).
$wantCond['WrenSuppressRestart'] = $CondSuppressRestart
$wantCond['WrenAllowRestartPrompt'] = $CondAllowRestart
# The refusal of a repair has no NOT REMOVE, so that it covers a run with REMOVE as well.
$wantCond['WrenRefuseRepairWithoutAdministrator'] = 'REINSTALL AND Installed AND NOT AdminUser'
$wantCond['WrenRefuseReinstallWithRemove'] = 'REINSTALL AND REMOVE'
$condBad = @()
foreach ($row in @($tables.Sequence | Where-Object { $_[0] -like '*Wren*' })) {
    if (-not $wantCond.ContainsKey($row[0])) { $condBad += "$($row[0]) is not expected in the sequence"; continue }
    if ($row[2] -cne $wantCond[$row[0]]) { $condBad += "$($row[0]) has '$($row[2])'" }
}
foreach ($a in $wantCond.Keys) {
    if (@($tables.Sequence | Where-Object { $_[0] -eq $a }).Count -ne 1) { $condBad += "$a is not in the sequence once" }
}
Add-Result 'each Wren action runs only on its kind of run (exact conditions)' ($condBad.Count -eq 0) ($(if ($condBad.Count) { $condBad -join '; ' } else { "install $($InstallActions.Count), repair $($RepairActions.Count), uninstall $($UninstallActions.Count) rows as expected" }))
# The UI sequence (msiexec, with the reduced and the full window) holds only the two restart
# actions, with their conditions there, both before CostInitialize.
$wantUi = @{ 'WrenSuppressRestart' = $CondSuppressRestartUi; 'WrenAllowRestartPrompt' = $CondAllowRestartUi }
$uiBad = @()
$uiWren = @($tables.UiSequence | Where-Object { $_[0] -like '*Wren*' })
foreach ($row in $uiWren) {
    if (-not $wantUi.ContainsKey($row[0])) { $uiBad += "$($row[0]) is not expected in the UI sequence"; continue }
    if ($row[2] -cne $wantUi[$row[0]]) { $uiBad += "$($row[0]) has '$($row[2])'" }
}
$uiSeq = @{}
foreach ($row in $tables.UiSequence) { $uiSeq[$row[0]] = [int]$row[1] }
foreach ($a in $wantUi.Keys) {
    if (@($uiWren | Where-Object { $_[0] -eq $a }).Count -ne 1) { $uiBad += "$a is not in the UI sequence once"; continue }
    if ((-not $uiSeq.ContainsKey('CostInitialize')) -or ($uiSeq[$a] -ge $uiSeq['CostInitialize'])) { $uiBad += "$a is not before CostInitialize" }
}
Add-Result 'UI sequence: only the restart actions, exact conditions, before CostInitialize' ($uiBad.Count -eq 0) ($(if ($uiBad.Count) { $uiBad -join '; ' } else { 'as expected' }))

Write-Output '== Uninstall'
$r = Invoke-Msi @('/x', $codeB) 'uninstall.log'
Add-Result 'silent uninstall' ($r.Code -eq 0) "exit code $($r.Code) (log $($r.Log))"
$uninstallLog = Get-Content -LiteralPath $r.Log -ErrorAction SilentlyContinue
Add-ExactActions 'uninstall ran exactly the uninstall actions' $uninstallLog ($UninstallActions + @('WrenSuppressRestart'))
Add-DisableBeforeStop $uninstallLog 'uninstall'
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
Write-Output ("checks {0}, failed {1}, skipped {2}, notes {3}" -f $script:Results.Count, $failed.Count, $script:Skipped.Count, $script:Notes.Count)
foreach ($f in $failed) { Write-Output ("FAILED: " + $f.Name + ": " + $f.Detail) }
foreach ($s in $script:Skipped) { Write-Output ("SKIPPED (not proved by this run): " + $s.Name + ": " + $s.Detail) }
foreach ($n in $script:Notes) { Write-Output ("NOTE: " + $n.Name + ": " + $n.Detail) }
if ($failed.Count -gt 0) { exit 1 }
exit 0
