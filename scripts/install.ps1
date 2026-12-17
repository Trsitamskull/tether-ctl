<#
.SYNOPSIS
    Instalador verificado (SHA-256) para tetherctl en Windows x86_64 (PowerShell 5.1 y 7+).
.PARAMETER Version
    Tag de version a instalar (por defecto: latest, o ej. v0.5.0).
.PARAMETER InstallDir
    Carpeta destino (por defecto: %LOCALAPPDATA%\Programs\tetherctl o C:\tetherctl con -System).
.PARAMETER System
    Instala en C:\tetherctl y actualiza el PATH del sistema (Machine). Requiere Administrador.
.PARAMETER FromDir
    Instala offline desde una carpeta local con tetherctl-windows-x86_64.zip y SHA256SUMS.txt.
.PARAMETER IncludeDefenderExclusion
    Anade exclusion de Windows Defender para la carpeta de instalacion (activo por defecto con -System).
.PARAMETER NoDefenderExclusion
    Omite el intento de exclusion en Windows Defender incluso con -System.
.PARAMETER Uninstall
    Desinstala tetherctl.exe y limpia la carpeta del PATH sin borrar tether.toml.
.PARAMETER NoPath
    No modifica la variable de entorno PATH.
.PARAMETER Help
    Muestra esta ayuda.
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = "",
    [switch]$System,
    [string]$FromDir = "",
    [switch]$IncludeDefenderExclusion,
    [switch]$NoDefenderExclusion,
    [switch]$Uninstall,
    [switch]$NoPath,
    [switch]$Help
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Repo = "Trsitamskull/tether-ctl"
$ArchiveName = "tetherctl-windows-x86_64.zip"

function Show-Usage {
    Write-Host @"
Uso: install.ps1 [opciones]

Opciones:
  -Version <tag>             Version a instalar (ej. v0.5.0 o latest). Default: latest
  -InstallDir <ruta>         Carpeta destino (default: %LOCALAPPDATA%\Programs\tetherctl o C:\tetherctl con -System)
  -System                    Instala en C:\tetherctl y registra PATH Machine (requiere PowerShell Administrador)
  -FromDir <ruta>            Instala offline usando tetherctl-windows-x86_64.zip y SHA256SUMS.txt locales
  -IncludeDefenderExclusion  Anade exclusion de Windows Defender para InstallDir (activo por defecto con -System)
  -NoDefenderExclusion       Desactiva la exclusion automatica de Windows Defender
  -Uninstall                 Desinstala tetherctl.exe y limpia PATH sin borrar tether.toml
  -NoPath                    No modifica PATH
  -Help                      Muestra esta ayuda
"@
}

if ($Help) {
    Show-Usage
    exit 0
}

$is64 = ($env:PROCESSOR_ARCHITECTURE -eq "AMD64") -or ($env:PROCESSOR_ARCHITEW6432 -eq "AMD64") -or ([Environment]::Is64BitOperatingSystem)
if (-not $is64) {
    throw "Arquitectura no soportada: solo se publica binario precompilado x86_64 (64 bits)."
}

if ($System) {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "La opcion -System requiere ejecutar PowerShell como Administrador (para C:\tetherctl y PATH Machine)."
    }
}

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if ($System) {
        $InstallDir = "C:\tetherctl"
    } else {
        $baseLocal = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $env:USERPROFILE "AppData\Local" }
        $InstallDir = Join-Path $baseLocal "Programs\tetherctl"
    }
}

$PathScope = if ($System) { "Machine" } else { "User" }

if ($Uninstall) {
    foreach ($file in @("tetherctl.exe", "tetherctl.exe.old")) {
        $p = Join-Path $InstallDir $file
        if (Test-Path $p) {
            Remove-Item $p -Force
            if ($file -eq "tetherctl.exe") {
                Write-Host "Eliminado: $p"
            }
        } elseif ($file -eq "tetherctl.exe") {
            Write-Host "No se encontro $p (nada que borrar)."
        }
    }

    if (-not $NoPath) {
        $currentPath = [Environment]::GetEnvironmentVariable("Path", $PathScope)
        if ($currentPath) {
            $filtered = ($currentPath -split ";" | Where-Object {
                $item = $_.Trim()
                $item -ne "" -and ($item.TrimEnd("\") -ine $InstallDir.TrimEnd("\"))
            }) -join ";"
            if ($filtered -ne $currentPath) {
                [Environment]::SetEnvironmentVariable("Path", $filtered, $PathScope)
                Write-Host "Ruta removida de PATH ($PathScope): $InstallDir"
            }
        }
    }
    Write-Host "Nota: cualquier tether.toml existente se conservo sin cambios."
    exit 0
}

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.ServicePointManager]::SecurityProtocol
} catch {
}

function Invoke-DownloadWithRetry {
    param(
        [string]$Uri,
        [string]$OutFile,
        [int]$MaxAttempts = 3
    )
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            $params = @{
                Uri = $Uri
                OutFile = $OutFile
                TimeoutSec = 120
            }
            if ($PSVersionTable.PSVersion.Major -lt 6) {
                $params["UseBasicParsing"] = $true
            }
            Invoke-WebRequest @params
            return
        } catch {
            if ($attempt -eq $MaxAttempts) {
                throw "Fallo la descarga de $Uri tras $MaxAttempts intentos: $($_.Exception.Message)"
            }
            Start-Sleep -Seconds (2 * $attempt)
        }
    }
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("tetherctl-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $ArchiveName
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    if (-not [string]::IsNullOrWhiteSpace($FromDir)) {
        $srcZip = Join-Path $FromDir $ArchiveName
        $srcSums = Join-Path $FromDir "SHA256SUMS.txt"
        if (-not (Test-Path $srcZip) -or -not (Test-Path $srcSums)) {
            throw "'$FromDir' debe contener $ArchiveName y SHA256SUMS.txt"
        }
        Copy-Item $srcZip $ZipPath -Force
        Copy-Item $srcSums $SumsPath -Force
    } else {
        if ($Version -eq "latest") {
            $BaseUrl = "https://github.com/$Repo/releases/latest/download"
        } else {
            $Tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
            $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
        }
        Write-Host "Descargando $ArchiveName desde $BaseUrl..."
        Invoke-DownloadWithRetry -Uri "$BaseUrl/$ArchiveName" -OutFile $ZipPath
        Invoke-DownloadWithRetry -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    }

    $expectedHash = ""
    foreach ($line in (Get-Content -Path $SumsPath)) {
        $clean = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($clean)) { continue }
        $tokens = $clean -split "\s+"
        if ($tokens.Count -lt 2) { continue }
        $fname = $tokens[1].TrimStart("*").Trim()
        if ($fname.StartsWith("./") -or $fname.StartsWith(".\")) {
            $fname = $fname.Substring(2)
        }
        if ($fname -ieq $ArchiveName -or $fname -ilike "*/$ArchiveName" -or $fname -ilike "*\$ArchiveName") {
            $expectedHash = $tokens[0].Trim().ToLowerInvariant()
            break
        }
    }

    if ([string]::IsNullOrWhiteSpace($expectedHash)) {
        throw "No se encontro checksum para $ArchiveName en SHA256SUMS.txt"
    }

    $actualHash = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedHash -ne $actualHash) {
        throw "Error de integridad SHA-256 para $ArchiveName. Esperado: $expectedHash | Obtenido: $actualHash"
    }
    Write-Host "SHA-256 verificado correctamente: $actualHash"

    $ExtractDir = Join-Path $TmpDir "extracted"
    Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force

    $SrcExe = Join-Path $ExtractDir "tetherctl.exe"
    if (-not (Test-Path $SrcExe)) {
        throw "El archivo ZIP no contiene tetherctl.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DestExe = Join-Path $InstallDir "tetherctl.exe"
    $OldExe = Join-Path $InstallDir "tetherctl.exe.old"

    if (Test-Path $OldExe) {
        Remove-Item $OldExe -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path $DestExe) {
        # En Windows permite actualizar aunque tetherctl.exe este en ejecucion:
        Move-Item -Path $DestExe -Destination $OldExe -Force
    }
    Copy-Item -Path $SrcExe -Destination $DestExe -Force
    if (Test-Path $OldExe) {
        Remove-Item $OldExe -Force -ErrorAction SilentlyContinue
    }

    try { Unblock-File -Path $DestExe -ErrorAction SilentlyContinue } catch {}

    foreach ($docName in @("tether.toml.example", "README.md", "LICENSE")) {
        $srcDoc = Join-Path $ExtractDir $docName
        if (Test-Path $srcDoc) {
            Copy-Item $srcDoc (Join-Path $InstallDir $docName) -Force
        }
    }
    $srcDocsDir = Join-Path $ExtractDir "docs"
    if (Test-Path $srcDocsDir) {
        Copy-Item $srcDocsDir (Join-Path $InstallDir "docs") -Recurse -Force
    }

    $applyDefender = ($IncludeDefenderExclusion -or ($System -and (-not $NoDefenderExclusion))) -and ([string]::IsNullOrWhiteSpace($FromDir) -or $IncludeDefenderExclusion)
    if ($applyDefender) {
        try {
            if (Get-Command Add-MpPreference -ErrorAction SilentlyContinue) {
                Add-MpPreference -ExclusionPath $InstallDir -ErrorAction Stop
                Write-Host "Exclusion de Windows Defender aplicada para: $InstallDir"
            }
        } catch {
            Write-Warning "No se pudo anadir exclusion de Windows Defender para '$InstallDir': $($_.Exception.Message)"
        }
    }

    if (-not $NoPath) {
        $currentPath = [Environment]::GetEnvironmentVariable("Path", $PathScope)
        $entries = if ($currentPath) { $currentPath -split ";" | Where-Object { $_.Trim() -ne "" } } else { @() }
        $already = $entries | Where-Object { $_.TrimEnd("\") -ieq $InstallDir.TrimEnd("\") }
        if (-not $already) {
            $newPath = (@($entries) + @($InstallDir)) -join ";"
            [Environment]::SetEnvironmentVariable("Path", $newPath, $PathScope)
            Write-Host "Anadido a PATH ($PathScope): $InstallDir"
        }
        $sessionEntries = if ($env:Path) { $env:Path -split ";" } else { @() }
        if (-not ($sessionEntries | Where-Object { $_.TrimEnd("\") -ieq $InstallDir.TrimEnd("\") })) {
            $env:Path = "$InstallDir;$env:Path"
        }
    }

    Write-Host "Instalado en: $DestExe"
    & $DestExe --version
    if (-not $NoPath) {
        Write-Host ""
        Write-Host "Si 'tetherctl' aun no se reconoce en esta ventana, copia y pega esta linea:"
        Write-Host '  $env:Path = [Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [Environment]::GetEnvironmentVariable("Path","User")'
    }
} finally {
    Remove-Item $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
