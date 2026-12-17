<#
.SYNOPSIS
    Instalador verificado (SHA-256) para tetherctl en Windows x86_64.
.PARAMETER Version
    Tag de versión a instalar (por defecto: latest, o ej. v0.4.0).
.PARAMETER InstallDir
    Carpeta destino (por defecto: %LOCALAPPDATA%\Programs\tetherctl o C:\tetherctl con -System).
.PARAMETER System
    Instala en C:\tetherctl y actualiza el PATH del sistema (Machine).
.PARAMETER FromDir
    Instala desde una carpeta local con tetherctl-windows-x86_64.zip y SHA256SUMS.txt.
.PARAMETER Uninstall
    Desinstala tetherctl.exe y limpia la carpeta del PATH sin borrar tether.toml.
.PARAMETER NoPath
    No modifica la variable de entorno PATH.
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = "",
    [switch]$System,
    [string]$FromDir = "",
    [switch]$Uninstall,
    [switch]$NoPath,
    [switch]$Help
)

$ErrorActionPreference = "Stop"
$Repo = "Trsitamskull/tether-ctl"
$ArchiveName = "tetherctl-windows-x86_64.zip"

if ($Help) {
    Get-Help -Detailed $MyInvocation.MyCommand.Path
    exit 0
}

$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -ne "AMD64" -and [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne "X64") {
    throw "Arquitectura no soportada: '$arch'. Solo se publica binario precompilado x86_64."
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
    $binPath = Join-Path $InstallDir "tetherctl.exe"
    if (Test-Path $binPath) {
        Remove-Item $binPath -Force
        Write-Host "Eliminado: $binPath"
    } else {
        Write-Host "No se encontró $binPath (nada que borrar)."
    }

    if (-not $NoPath) {
        $currentPath = [Environment]::GetEnvironmentVariable("Path", $PathScope)
        if ($currentPath) {
            $filtered = ($currentPath -split ";" | Where-Object { $_.Trim() -ne "" -and $_.TrimEnd("\") -ine $InstallDir.TrimEnd("\") }) -join ";"
            if ($filtered -ne $currentPath) {
                [Environment]::SetEnvironmentVariable("Path", $filtered, $PathScope)
                Write-Host "Ruta removida de PATH ($PathScope): $InstallDir"
            }
        }
    }
    Write-Host "Nota: cualquier tether.toml existente se conservó sin cambios."
    exit 0
}

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.ServicePointManager]::SecurityProtocol
} catch {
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
        Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$ArchiveName" -OutFile $ZipPath
        Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    }

    $expectedLine = Get-Content $SumsPath | Where-Object { $_ -match "(?i)\b$([regex]::Escape($ArchiveName))$" } | Select-Object -First 1
    if (-not $expectedLine) {
        throw "No se encontró checksum para $ArchiveName en SHA256SUMS.txt"
    }
    $expectedHash = ($expectedLine -split "\s+")[0].Trim().ToLowerInvariant()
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
    Copy-Item $SrcExe $DestExe -Force
    try { Unblock-File -Path $DestExe -ErrorAction SilentlyContinue } catch {}

    foreach ($docName in @("tether.toml.example", "README.md", "LICENSE")) {
        $srcDoc = Join-Path $ExtractDir $docName
        if (Test-Path $srcDoc) {
            Copy-Item $srcDoc (Join-Path $InstallDir $docName) -Force
        }
    }

    if (-not $NoPath) {
        $currentPath = [Environment]::GetEnvironmentVariable("Path", $PathScope)
        $entries = if ($currentPath) { $currentPath -split ";" | Where-Object { $_.Trim() -ne "" } } else { @() }
        $already = $entries | Where-Object { $_.TrimEnd("\") -ieq $InstallDir.TrimEnd("\") }
        if (-not $already) {
            $newPath = (@($entries) + @($InstallDir)) -join ";"
            [Environment]::SetEnvironmentVariable("Path", $newPath, $PathScope)
            Write-Host "Añadido a PATH ($PathScope): $InstallDir"
        }
    }

    Write-Host "Instalado en: $DestExe"
    & $DestExe --version
} finally {
    Remove-Item $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
