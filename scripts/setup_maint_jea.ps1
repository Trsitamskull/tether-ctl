[CmdletBinding()]
param(
    [string]$ServiceName = "TetherCtl-Agent",
    [string]$User = "maint",
    [string]$DataDir = "",
    [string]$TetherExe = "C:\tetherctl\tetherctl.exe",
    [switch]$DryRun,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($ServiceName -notmatch '^[a-zA-Z0-9:_.-]+$') {
    throw "Invalid ServiceName '$ServiceName'."
}
if ($User -notmatch '^[a-zA-Z0-9._\\-]+$') {
    throw "Invalid User '$User'."
}

if ([string]::IsNullOrWhiteSpace($DataDir)) {
    $DataDir = Join-Path $env:ProgramData $ServiceName
}
$DataDir = $DataDir.TrimEnd('\')

$ConfigName = "TetherCtlMaint"
$ModuleRoot = Join-Path $env:ProgramFiles "WindowsPowerShell\Modules\TetherCtlMaintTools"
$RoleCapDir = Join-Path $ModuleRoot "RoleCapabilities"
$PsrcPath = Join-Path $RoleCapDir "TetherCtlMaint.psrc"
$Psm1Path = Join-Path $ModuleRoot "TetherCtlMaintTools.psm1"
$Psd1Path = Join-Path $ModuleRoot "TetherCtlMaintTools.psd1"
$PsscPath = Join-Path $DataDir "TetherCtlMaint.pssc"

if ($Uninstall) {
    if ($DryRun) {
        Write-Host "[dry-run] Would unregister JEA endpoint '$ConfigName' and remove '$ModuleRoot' + '$PsscPath'."
        return
    }
    if (Get-PSSessionConfiguration -Name $ConfigName -ErrorAction SilentlyContinue) {
        Unregister-PSSessionConfiguration -Name $ConfigName -Force -NoServiceRestart
        Write-Host "Removed JEA session configuration '$ConfigName'."
    }
    if (Test-Path $PsscPath) { Remove-Item -Force $PsscPath }
    if (Test-Path $ModuleRoot) { Remove-Item -Recurse -Force $ModuleRoot }
    Write-Host "OK: JEA maintenance endpoint uninstalled."
    return
}

$moduleCode = @"
Set-StrictMode -Version Latest
`$script:AllowedDataDir = '$DataDir'
`$script:AllowedService = '$ServiceName'
`$script:AllowedExe     = '$TetherExe'

function Get-TetherStateFiles {
    param([ValidateSet('state','diag','logs','keys')][string]`$Scope = 'state')
    `$sub = switch (`$Scope) {
        'state' { 'state' }
        'diag'  { 'state\diag' }
        'logs'  { 'logs' }
        'keys'  { 'keys' }
    }
    `$target = Join-Path `$script:AllowedDataDir `$sub
    if (Test-Path `$target) {
        Get-ChildItem -LiteralPath `$target -File | Select-Object Name, Length, LastWriteTimeUtc
    }
}

function Get-TetherLogTail {
    param([ValidateRange(1,500)][int]`$Lines = 200)
    `$logFile = Join-Path `$script:AllowedDataDir 'logs\tetherctl.log'
    if (Test-Path -LiteralPath `$logFile) {
        Get-Content -LiteralPath `$logFile -Tail `$Lines
    }
}

function Backup-TetherFile {
    param([ValidateSet('known_hosts','profile_state')][string]`$Target, [string]`$Profile = '')
    if (`$Target -eq 'known_hosts') {
        `$src = Join-Path `$script:AllowedDataDir 'known_hosts'
        if (Test-Path -LiteralPath `$src) {
            Move-Item -LiteralPath `$src -Destination "`$src.bak" -Force
            return "Moved `$src -> `$src.bak"
        }
        return "Not found: `$src"
    }
    if (`$Profile -notmatch '^[a-zA-Z0-9_-]+$') {
        throw "Invalid profile name."
    }
    `$src = Join-Path `$script:AllowedDataDir "state\`$Profile.json"
    if (Test-Path -LiteralPath `$src) {
        Move-Item -LiteralPath `$src -Destination "`$src.bak" -Force
        return "Moved `$src -> `$src.bak"
    }
    return "Not found: `$src"
}

function Remove-TetherTempFile {
    param([ValidateSet('lock','state_bak','known_hosts_bak','log_rotated')][string]`$Kind, [string]`$Profile = '')
    switch (`$Kind) {
        'lock' {
            if (`$Profile -notmatch '^[a-zA-Z0-9_-]+$') { throw 'Invalid profile.' }
            `$p = Join-Path `$script:AllowedDataDir "state\`$Profile.lock"
            if (Test-Path -LiteralPath `$p) { Remove-Item -LiteralPath `$p -Force }
        }
        'state_bak' {
            if (`$Profile -notmatch '^[a-zA-Z0-9_-]+$') { throw 'Invalid profile.' }
            `$p = Join-Path `$script:AllowedDataDir "state\`$Profile.json.bak"
            if (Test-Path -LiteralPath `$p) { Remove-Item -LiteralPath `$p -Force }
        }
        'known_hosts_bak' {
            `$p = Join-Path `$script:AllowedDataDir 'known_hosts.bak'
            if (Test-Path -LiteralPath `$p) { Remove-Item -LiteralPath `$p -Force }
        }
        'log_rotated' {
            foreach (`$idx in 1..3) {
                `$p = Join-Path `$script:AllowedDataDir "logs\tetherctl.log.`$idx"
                if (Test-Path -LiteralPath `$p) { Remove-Item -LiteralPath `$p -Force }
            }
        }
    }
}

function Invoke-TetherRepair {
    param([string]`$Profile = '', [switch]`$ResetKnownHosts)
    `$cfg = Join-Path `$script:AllowedDataDir 'tether.toml'
    `$args = @('--config', `$cfg, 'repair', '--yes', '--json')
    if (`$Profile -match '^[a-zA-Z0-9_-]+$') { `$args += @('--profile', `$Profile) }
    if (`$ResetKnownHosts) { `$args += '--reset-known-hosts' }
    & `$script:AllowedExe @args
}

function Invoke-TetherRotateLog {
    `$cfg = Join-Path `$script:AllowedDataDir 'tether.toml'
    & `$script:AllowedExe --config `$cfg rotate-log --json
}

function Invoke-TetherUpdate {
    param([switch]`$CheckOnly, [string]`$Version = '', [switch]`$Force)
    `$args = @('update', '--json')
    if (`$CheckOnly) {
        `$args += '--check'
    } else {
        `$args += '--yes'
    }
    if (`$Version -and (`$Version -match '^v?[a-zA-Z0-9._-]+$')) {
        `$args += @('--version', `$Version)
    } elseif (`$Version) {
        throw 'Invalid version tag format.'
    }
    if (`$Force) { `$args += '--force' }
    & `$script:AllowedExe @args
}

function Get-TetherServiceStatus {
    Get-ScheduledTask -TaskName 'TetherCtl*' -ErrorAction SilentlyContinue | Select-Object TaskName, State
    Get-Process -Name 'tetherctl' -ErrorAction SilentlyContinue | Select-Object Id, ProcessName, StartTime
}

function Restart-TetherServiceTask {
    Stop-ScheduledTask -TaskName `$script:AllowedService -ErrorAction SilentlyContinue
    Start-ScheduledTask -TaskName `$script:AllowedService
    Get-ScheduledTask -TaskName `$script:AllowedService | Select-Object TaskName, State
}

Export-ModuleMember -Function Get-TetherStateFiles,Get-TetherLogTail,Backup-TetherFile,Remove-TetherTempFile,Invoke-TetherRepair,Invoke-TetherRotateLog,Invoke-TetherUpdate,Get-TetherServiceStatus,Restart-TetherServiceTask
"@

if ($DryRun) {
    Write-Host "[dry-run] Windows JEA configuration plan:"
    Write-Host "  - SessionName:  $ConfigName"
    Write-Host "  - User:         $User"
    Write-Host "  - LanguageMode: ConstrainedLanguage (RunAsVirtualAccount = True)"
    Write-Host "  - DataDir:      $DataDir"
    Write-Host "  - ModulePath:   $ModuleRoot"
    Write-Host "  - PSSC:         $PsscPath"
    Write-Host "  - Allowed cmds: Get-TetherStateFiles, Get-TetherLogTail, Backup-TetherFile, Remove-TetherTempFile, Invoke-TetherRepair, Invoke-TetherRotateLog, Invoke-TetherUpdate, Get-TetherServiceStatus, Restart-TetherServiceTask"
    return
}

New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
New-Item -ItemType Directory -Force -Path $RoleCapDir | Out-Null

Set-Content -LiteralPath $Psm1Path -Value $moduleCode -Encoding ASCII
New-ModuleManifest -Path $Psd1Path -RootModule 'TetherCtlMaintTools.psm1' -ModuleVersion '0.5.7' -FunctionsToExport @(
    'Get-TetherStateFiles',
    'Get-TetherLogTail',
    'Backup-TetherFile',
    'Remove-TetherTempFile',
    'Invoke-TetherRepair',
    'Invoke-TetherRotateLog',
    'Invoke-TetherUpdate',
    'Get-TetherServiceStatus',
    'Restart-TetherServiceTask'
)

New-PSRoleCapabilityFile -Path $PsrcPath `
    -ModulesToImport 'TetherCtlMaintTools' `
    -VisibleFunctions @(
        'Get-TetherStateFiles',
        'Get-TetherLogTail',
        'Backup-TetherFile',
        'Remove-TetherTempFile',
        'Invoke-TetherRepair',
        'Invoke-TetherRotateLog',
        'Invoke-TetherUpdate',
        'Get-TetherServiceStatus',
        'Restart-TetherServiceTask'
    )

New-PSSessionConfigurationFile -Path $PsscPath `
    -SessionType RestrictedRemoteServer `
    -LanguageMode ConstrainedLanguage `
    -RunAsVirtualAccount `
    -RoleDefinitions @{ $User = @{ RoleCapabilities = 'TetherCtlMaint' } }

if (Get-PSSessionConfiguration -Name $ConfigName -ErrorAction SilentlyContinue) {
    Unregister-PSSessionConfiguration -Name $ConfigName -Force -NoServiceRestart
}
Register-PSSessionConfiguration -Name $ConfigName -Path $PsscPath -Force

Write-Host "OK: JEA endpoint '$ConfigName' registered for '$User' scoped to '$DataDir'."
Write-Host "Connect with: Enter-PSSession -ComputerName localhost -ConfigurationName $ConfigName -Credential $User"
