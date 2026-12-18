use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::Archive;
use zip::ZipArchive;

pub const GITHUB_REPO: &str = "Trsitamskull/tether-ctl";
pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const GITHUB_WEB_BASE: &str = "https://github.com";
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_BINARY_BYTES: usize = 64 * 1024 * 1024;
const MAX_SUMS_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub check: bool,
    pub version: Option<String>,
    pub force: bool,
    pub from_dir: Option<PathBuf>,
    pub yes: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub current_version: String,
    pub target_version: String,
    pub installed_version: String,
    pub updated: bool,
    pub dry_run_check: bool,
    pub source: String,
    pub binary_path: String,
    pub sha256: String,
    pub service_restart_hint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    #[serde(default)]
    html_url: String,
}

/// Devuelve `(nombre_archivo_release, nombre_binario_esperado)` para la plataforma actual.
pub fn current_platform_asset() -> Result<(&'static str, &'static str)> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Ok(("tetherctl-linux-x86_64.tar.gz", "tetherctl"))
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Ok(("tetherctl-windows-x86_64.zip", "tetherctl.exe"))
    } else {
        bail!(
            "No existen binarios precompilados en GitHub Releases para '{}-{}' (soportado: linux/x86_64 y windows/x86_64). Compila desde código con `cargo install --git https://github.com/{}.git`.",
            std::env::consts::OS,
            std::env::consts::ARCH,
            GITHUB_REPO
        );
    }
}

/// Normaliza y valida un tag de versión (`0.5.7` -> `v0.5.7`), bloqueando path traversal o caracteres inválidos.
pub fn normalize_and_validate_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("El valor de --version no puede estar vacío.");
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| {
            !(c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        })
    {
        bail!(
            "Tag de versión inválido '{}': solo se permiten caracteres [a-zA-Z0-9._-].",
            trimmed
        );
    }
    if trimmed.starts_with('v') {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("v{trimmed}"))
    }
}

/// Extrae `(major, minor, patch)` desde una versión o tag tipo `v0.5.7`.
pub fn parse_semver(version_or_tag: &str) -> Option<(u64, u64, u64)> {
    let clean = version_or_tag.trim().trim_start_matches('v');
    let core = clean.split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Devuelve `true` cuando `candidate` es estrictamente mayor que `current` según semver.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => current.trim().trim_start_matches('v') != candidate.trim().trim_start_matches('v'),
    }
}

/// Parsea `SHA256SUMS.txt` y devuelve el hash SHA-256 en minúsculas (64 hex) para `asset_name`.
pub fn parse_sha256sums_for_asset(sums_text: &str, asset_name: &str) -> Result<String> {
    for raw_line in sums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let name = name_raw.trim().trim_start_matches('*').trim_start_matches("./");
        if name == asset_name {
            let hash = hash_raw.trim().to_ascii_lowercase();
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!(
                    "Formato de hash SHA-256 inválido en SHA256SUMS.txt para '{}'.",
                    asset_name
                );
            }
            return Ok(hash);
        }
    }
    bail!(
        "No se encontró entrada para '{}' en SHA256SUMS.txt.",
        asset_name
    );
}

/// Calcula el digest SHA-256 hexadecimal en minúsculas de un buffer en memoria.
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Compara dos hashes hexadecimales en tiempo constante.
pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let ab = a.trim().to_ascii_lowercase();
    let bb = b.trim().to_ascii_lowercase();
    let a_bytes = ab.as_bytes();
    let b_bytes = bb.as_bytes();
    if a_bytes.len() != b_bytes.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a_bytes.iter().zip(b_bytes.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn validate_archive_relative_path(path: &Path) -> Result<()> {
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!(
                    "Entrada peligrosa detectada en archivo comprimido: '{}'.",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

/// Extrae el binario `expected_bin` de un archivo `.tar.gz` validando rutas seguras y límite de tamaño.
pub fn extract_binary_from_tar_gz(archive_bytes: &[u8], expected_bin: &str) -> Result<Vec<u8>> {
    let gz = GzDecoder::new(Cursor::new(archive_bytes));
    let mut tar = Archive::new(gz);
    let entries = tar
        .entries()
        .context("No se pudieron leer las entradas del archivo .tar.gz")?;

    for entry_res in entries {
        let mut entry = entry_res.context("Entrada corrupta en .tar.gz")?;
        let path = entry.path().context("Ruta inválida en .tar.gz")?.into_owned();
        validate_archive_relative_path(&path)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        if path.file_name().and_then(|s| s.to_str()) == Some(expected_bin) {
            let mut out = Vec::new();
            let mut limited = (&mut entry).take((MAX_BINARY_BYTES + 1) as u64);
            limited
                .read_to_end(&mut out)
                .context("Error leyendo binario desde .tar.gz")?;
            if out.len() > MAX_BINARY_BYTES {
                bail!(
                    "El binario '{}' supera el límite máximo permitido ({} bytes).",
                    expected_bin,
                    MAX_BINARY_BYTES
                );
            }
            if out.is_empty() {
                bail!("El binario '{}' dentro del archivo .tar.gz está vacío.", expected_bin);
            }
            return Ok(out);
        }
    }

    bail!(
        "No se encontró el binario '{}' dentro del archivo .tar.gz.",
        expected_bin
    );
}

/// Extrae el binario `expected_bin` de un archivo `.zip` validando `enclosed_name` y límite de tamaño.
pub fn extract_binary_from_zip(archive_bytes: &[u8], expected_bin: &str) -> Result<Vec<u8>> {
    let mut zip = ZipArchive::new(Cursor::new(archive_bytes))
        .context("No se pudo abrir el archivo .zip descargado")?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).context("Entrada corrupta en .zip")?;
        if file.is_dir() {
            continue;
        }
        let Some(enclosed) = file.enclosed_name() else {
            bail!("Entrada con ruta insegura detectada dentro del .zip.");
        };
        if enclosed.file_name().and_then(|s| s.to_str()) == Some(expected_bin) {
            let mut out = Vec::new();
            let mut limited = (&mut file).take((MAX_BINARY_BYTES + 1) as u64);
            limited
                .read_to_end(&mut out)
                .context("Error leyendo binario desde .zip")?;
            if out.len() > MAX_BINARY_BYTES {
                bail!(
                    "El binario '{}' supera el límite máximo permitido ({} bytes).",
                    expected_bin,
                    MAX_BINARY_BYTES
                );
            }
            if out.is_empty() {
                bail!("El binario '{}' dentro del archivo .zip está vacío.", expected_bin);
            }
            return Ok(out);
        }
    }

    bail!(
        "No se encontró el binario '{}' dentro del archivo .zip.",
        expected_bin
    );
}

fn check_write_permission(target_exe: &Path) -> Result<()> {
    let parent = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Ruta de binario sin directorio padre: {}", target_exe.display()))?;
    let probe = parent.join(format!(".tetherctl.permcheck-{}", std::process::id()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if cfg!(target_os = "windows") {
                bail!(
                    "Sin permisos de escritura en '{}'. Ejecuta `tetherctl update` desde PowerShell como Administrador.",
                    parent.display()
                );
            } else {
                bail!(
                    "Sin permisos de escritura en '{}'. Ejecuta `sudo tetherctl update` si la instalación es global.",
                    parent.display()
                );
            }
        }
        Err(e) => Err(e).with_context(|| {
            format!("No se pudo verificar permiso de escritura en {}", parent.display())
        }),
    }
}

fn run_version_smoke_test(bin_path: &Path, expected_version: Option<&str>) -> Result<String> {
    let output = Command::new(bin_path)
        .arg("--version")
        .output()
        .with_context(|| format!("No se pudo ejecutar prueba --version sobre {}", bin_path.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "El nuevo binario falló `--version` (código {:?}): {}",
            output.status.code(),
            stderr.trim()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !stdout.starts_with("tetherctl ") {
        bail!(
            "Salida inesperada en `--version` del nuevo binario: '{}'",
            stdout
        );
    }
    if let Some(expected) = expected_version {
        let clean = expected.trim().trim_start_matches('v');
        if !clean.is_empty() && !stdout.contains(clean) {
            bail!(
                "La versión reportada por el nuevo binario ('{}') no coincide con el tag esperado ('{}').",
                stdout,
                clean
            );
        }
    }
    Ok(stdout)
}

/// Instala `new_bytes` sobre `target_exe` con archivo temporal, prueba `--version`, swap atómico y rollback.
pub fn install_binary_atomically(
    target_exe: &Path,
    new_bytes: &[u8],
    expected_version: Option<&str>,
) -> Result<String> {
    let parent = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Ruta de destino inválida: {}", target_exe.display()))?;

    let pid = std::process::id();
    let staging = parent.join(format!(".tetherctl.update-{pid}.new"));
    let backup = if cfg!(target_os = "windows") {
        target_exe.with_extension("exe.old")
    } else {
        target_exe.with_extension("bak")
    };

    if cfg!(target_os = "windows") && backup.exists() {
        let _ = fs::remove_file(&backup);
    }

    let _ = fs::remove_file(&staging);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .with_context(|| format!("No se pudo crear archivo temporal {}", staging.display()))?;
        f.write_all(new_bytes)
            .context("Error escribiendo el nuevo binario en staging")?;
        f.sync_all()
            .context("Error sincronizando el nuevo binario a disco")?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o755))
            .context("No se pudieron aplicar permisos 0755 al binario temporal")?;
    }

    let verified_ver = match run_version_smoke_test(&staging, expected_version) {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&staging);
            return Err(e);
        }
    };

    if cfg!(target_os = "windows") {
        let had_existing = target_exe.exists();
        if had_existing {
            fs::rename(target_exe, &backup).with_context(|| {
                format!(
                    "No se pudo mover el binario en uso {} a {}",
                    target_exe.display(),
                    backup.display()
                )
            })?;
        }
        if let Err(e) = fs::rename(&staging, target_exe) {
            let _ = fs::remove_file(&staging);
            if had_existing {
                let _ = fs::rename(&backup, target_exe);
            }
            return Err(e).with_context(|| {
                format!("Fallo al reemplazar {} con el nuevo binario", target_exe.display())
            });
        }
        if let Err(e) = run_version_smoke_test(target_exe, expected_version) {
            let _ = fs::remove_file(target_exe);
            if had_existing {
                let _ = fs::rename(&backup, target_exe);
            }
            return Err(e).context("Rollback automático ejecutado tras fallo posterior al reemplazo");
        }
        // En Windows el .exe viejo puede seguir mapeado si un servicio o proceso actual está ejecutándose;
        // intentar borrarlo en caliente es best-effort y en el próximo arranque/update se limpia.
        let _ = fs::remove_file(&backup);
    } else {
        let had_existing = target_exe.exists();
        if had_existing {
            fs::copy(target_exe, &backup).with_context(|| {
                format!(
                    "No se pudo respaldar {} en {} antes del intercambio atómico",
                    target_exe.display(),
                    backup.display()
                )
            })?;
        }
        if let Err(e) = fs::rename(&staging, target_exe) {
            let _ = fs::remove_file(&staging);
            let _ = fs::remove_file(&backup);
            return Err(e).with_context(|| {
                format!("Fallo al reemplazar atómicamente {}", target_exe.display())
            });
        }
        if let Err(e) = run_version_smoke_test(target_exe, expected_version) {
            if had_existing && backup.exists() {
                let _ = fs::rename(&backup, target_exe);
            }
            return Err(e).context("Rollback automático ejecutado tras fallo posterior al reemplazo");
        }
        if had_existing {
            let _ = fs::remove_file(&backup);
        }
    }

    Ok(verified_ver)
}

fn build_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("tetherctl/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .context("No se pudo inicializar cliente HTTP HTTPS (rustls)")
}

async fn download_limited_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Error de red descargando {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("Descarga fallida desde {url}: HTTP {status}");
    }
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        bail!(
            "El archivo en {url} excede el límite máximo permitido ({} > {} bytes).",
            len,
            max_bytes
        );
    }
    let bytes = resp
        .bytes()
        .await
        .with_context(|| format!("Error leyendo cuerpo desde {url}"))?;
    if bytes.len() > max_bytes {
        bail!(
            "La respuesta de {url} superó el límite máximo ({} > {} bytes).",
            bytes.len(),
            max_bytes
        );
    }
    Ok(bytes.to_vec())
}

async fn check_latest_release_with_bases(
    api_base: &str,
    web_base: &str,
    version_override: Option<&str>,
) -> Result<UpdateCheckResult> {
    let (asset_name, _) = current_platform_asset()?;
    let current = env!("CARGO_PKG_VERSION").to_string();

    if let Some(raw_tag) = version_override {
        let tag = normalize_and_validate_tag(raw_tag)?;
        let clean = tag.trim_start_matches('v').to_string();
        return Ok(UpdateCheckResult {
            update_available: is_newer_version(&current, &clean),
            current_version: current,
            latest_version: clean,
            release_url: format!("{web_base}/{GITHUB_REPO}/releases/tag/{tag}"),
            asset_name: asset_name.to_string(),
        });
    }

    let client = build_http_client()?;
    let api_url = format!("{api_base}/repos/{GITHUB_REPO}/releases/latest");
    let resp = client
        .get(&api_url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .with_context(|| format!("No se pudo consultar GitHub Releases en {api_url}"))?;

    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        bail!(
            "GitHub API devolvió HTTP {status} (posible rate limit). Usa `--version vX.Y.Z` o `--from-dir <carpeta>`."
        );
    }
    if !status.is_success() {
        bail!("GitHub Releases respondió HTTP {status} para {api_url}.");
    }

    let release: GithubReleaseResponse = resp
        .json()
        .await
        .context("No se pudo interpretar el JSON de GitHub Releases")?;
    let tag = normalize_and_validate_tag(&release.tag_name)?;
    let latest_clean = tag.trim_start_matches('v').to_string();
    let release_url = if release.html_url.trim().is_empty() {
        format!("{web_base}/{GITHUB_REPO}/releases/tag/{tag}")
    } else {
        release.html_url
    };

    Ok(UpdateCheckResult {
        update_available: is_newer_version(&current, &latest_clean),
        current_version: current,
        latest_version: latest_clean,
        release_url,
        asset_name: asset_name.to_string(),
    })
}

/// Consulta GitHub Releases para comprobar si existe una versión más reciente que la instalada.
pub async fn check_latest_release(version_override: Option<&str>) -> Result<UpdateCheckResult> {
    check_latest_release_with_bases(GITHUB_API_BASE, GITHUB_WEB_BASE, version_override).await
}

fn build_service_restart_hint(target_exe: &Path) -> Option<String> {
    if cfg!(target_os = "windows") {
        Some(
            "Si tienes un servicio/agente activo, reinícialo con PowerShell Admin: Restart-ScheduledTask -TaskName TetherCtl-Agent".to_string(),
        )
    } else if target_exe.starts_with("/usr/") {
        Some(
            "Si tienes servicios activos, reinícialos con: sudo systemctl restart tetherctl-agent.service (o tu unidad --system)".to_string(),
        )
    } else {
        Some(
            "Si tienes un servicio de usuario activo, reinícialo con: systemctl --user restart tetherctl-<perfil>.service".to_string(),
        )
    }
}

async fn run_update_with_bases_and_target(
    opts: UpdateOptions,
    api_base: &str,
    web_base: &str,
    target_exe: &Path,
    confirm_fn: impl FnOnce(&str) -> Result<()>,
) -> Result<UpdateReport> {
    let (asset_name, expected_bin) = current_platform_asset()?;
    let current = env!("CARGO_PKG_VERSION").to_string();

    if let Some(dir) = opts.from_dir.as_ref() {
        let sums_path = dir.join("SHA256SUMS.txt");
        let archive_path = dir.join(asset_name);
        if !sums_path.is_file() {
            bail!(
                "No se encontró '{}' en --from-dir '{}'.",
                sums_path.display(),
                dir.display()
            );
        }
        if !archive_path.is_file() {
            bail!(
                "No se encontró '{}' en --from-dir '{}'.",
                archive_path.display(),
                dir.display()
            );
        }

        let sums_text = fs::read_to_string(&sums_path)
            .with_context(|| format!("No se pudo leer {}", sums_path.display()))?;
        let expected_sha = parse_sha256sums_for_asset(&sums_text, asset_name)?;
        let archive_meta = fs::metadata(&archive_path)?;
        if archive_meta.len() > MAX_ARCHIVE_BYTES as u64 {
            bail!(
                "El archivo '{}' supera el límite máximo permitido ({} bytes).",
                archive_path.display(),
                MAX_ARCHIVE_BYTES
            );
        }
        let archive_bytes = fs::read(&archive_path)
            .with_context(|| format!("No se pudo leer {}", archive_path.display()))?;
        let actual_sha = compute_sha256_hex(&archive_bytes);
        if !constant_time_eq_hex(&expected_sha, &actual_sha) {
            bail!(
                "Error de verificación SHA-256 para '{}': esperado {}, obtenido {}.",
                asset_name,
                expected_sha,
                actual_sha
            );
        }

        if opts.check {
            return Ok(UpdateReport {
                current_version: current,
                target_version: opts
                    .version
                    .as_deref()
                    .unwrap_or("offline")
                    .trim_start_matches('v')
                    .to_string(),
                installed_version: env!("CARGO_PKG_VERSION").to_string(),
                updated: false,
                dry_run_check: true,
                source: dir.display().to_string(),
                binary_path: target_exe.display().to_string(),
                sha256: actual_sha,
                service_restart_hint: None,
            });
        }

        check_write_permission(target_exe)?;
        if !opts.yes {
            confirm_fn(&format!(
                "¿Actualizar '{}' desde '{}' (SHA-256 verificado)?",
                target_exe.display(),
                dir.display()
            ))?;
        }

        let bin_bytes = if asset_name.ends_with(".tar.gz") {
            extract_binary_from_tar_gz(&archive_bytes, expected_bin)?
        } else {
            extract_binary_from_zip(&archive_bytes, expected_bin)?
        };
        let expected_ver = opts
            .version
            .as_deref()
            .map(normalize_and_validate_tag)
            .transpose()?;
        let installed_line =
            install_binary_atomically(target_exe, &bin_bytes, expected_ver.as_deref())?;
        let installed_clean = installed_line
            .split_whitespace()
            .nth(1)
            .unwrap_or(&installed_line)
            .to_string();

        return Ok(UpdateReport {
            current_version: current,
            target_version: installed_clean.clone(),
            installed_version: installed_clean,
            updated: true,
            dry_run_check: false,
            source: dir.display().to_string(),
            binary_path: target_exe.display().to_string(),
            sha256: actual_sha,
            service_restart_hint: build_service_restart_hint(target_exe),
        });
    }

    let check = check_latest_release_with_bases(
        api_base,
        web_base,
        opts.version.as_deref(),
    )
    .await?;

    if opts.check {
        return Ok(UpdateReport {
            current_version: check.current_version.clone(),
            target_version: check.latest_version.clone(),
            installed_version: check.current_version,
            updated: false,
            dry_run_check: true,
            source: check.release_url,
            binary_path: target_exe.display().to_string(),
            sha256: String::new(),
            service_restart_hint: None,
        });
    }

    if !opts.force && !check.update_available {
        return Ok(UpdateReport {
            current_version: check.current_version.clone(),
            target_version: check.latest_version,
            installed_version: check.current_version,
            updated: false,
            dry_run_check: false,
            source: check.release_url,
            binary_path: target_exe.display().to_string(),
            sha256: String::new(),
            service_restart_hint: None,
        });
    }

    check_write_permission(target_exe)?;
    if !opts.yes {
        confirm_fn(&format!(
            "¿Descargar e instalar tetherctl v{} sobre '{}'?",
            check.latest_version,
            target_exe.display()
        ))?;
    }

    let tag = normalize_and_validate_tag(&check.latest_version)?;
    let download_base = format!("{web_base}/{GITHUB_REPO}/releases/download/{tag}");
    let client = build_http_client()?;

    let sums_url = format!("{download_base}/SHA256SUMS.txt");
    let sums_bytes = download_limited_bytes(&client, &sums_url, MAX_SUMS_BYTES).await?;
    let sums_text = String::from_utf8(sums_bytes)
        .context("SHA256SUMS.txt no contiene texto UTF-8 válido")?;
    let expected_sha = parse_sha256sums_for_asset(&sums_text, asset_name)?;

    let archive_url = format!("{download_base}/{asset_name}");
    let archive_bytes = download_limited_bytes(&client, &archive_url, MAX_ARCHIVE_BYTES).await?;
    let actual_sha = compute_sha256_hex(&archive_bytes);
    if !constant_time_eq_hex(&expected_sha, &actual_sha) {
        bail!(
            "Error de verificación SHA-256 al descargar '{}': esperado {}, obtenido {}.",
            asset_name,
            expected_sha,
            actual_sha
        );
    }

    let bin_bytes = if asset_name.ends_with(".tar.gz") {
        extract_binary_from_tar_gz(&archive_bytes, expected_bin)?
    } else {
        extract_binary_from_zip(&archive_bytes, expected_bin)?
    };
    let verified_line = install_binary_atomically(
        target_exe,
        &bin_bytes,
        Some(&check.latest_version),
    )?;
    let installed_clean = verified_line
        .split_whitespace()
        .nth(1)
        .unwrap_or(&check.latest_version)
        .to_string();

    Ok(UpdateReport {
        current_version: check.current_version,
        target_version: check.latest_version,
        installed_version: installed_clean,
        updated: true,
        dry_run_check: false,
        source: archive_url,
        binary_path: target_exe.display().to_string(),
        sha256: actual_sha,
        service_restart_hint: build_service_restart_hint(target_exe),
    })
}

/// Ejecuta `tetherctl update` sobre el ejecutable actualmente en ejecución.
pub async fn run_update(
    opts: UpdateOptions,
    confirm_fn: impl FnOnce(&str) -> Result<()>,
) -> Result<UpdateReport> {
    let target_exe = std::env::current_exe()
        .context("No se pudo determinar la ruta del ejecutable actual")?;
    run_update_with_bases_and_target(
        opts,
        GITHUB_API_BASE,
        GITHUB_WEB_BASE,
        &target_exe,
        confirm_fn,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn build_sample_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let buf = Vec::new();
        let gz = GzEncoder::new(buf, Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, *data).unwrap();
        }
        let gz = tar.into_inner().unwrap();
        gz.finish().unwrap()
    }

    fn build_sample_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn semver_and_tag_validation_work_and_reject_traversal() {
        assert_eq!(normalize_and_validate_tag("0.5.7").unwrap(), "v0.5.7");
        assert_eq!(normalize_and_validate_tag(" v0.6.0 ").unwrap(), "v0.6.0");
        assert!(normalize_and_validate_tag("../v0.5.7").is_err());
        assert!(normalize_and_validate_tag("v0.5/../../etc").is_err());
        assert!(normalize_and_validate_tag("").is_err());

        assert!(is_newer_version("0.5.6", "0.5.7"));
        assert!(is_newer_version("0.5.6", "v0.6.0"));
        assert!(!is_newer_version("0.5.7", "0.5.7"));
        assert!(!is_newer_version("0.5.7", "0.5.6"));
    }

    #[test]
    fn sha256sums_parser_matches_exact_asset_and_rejects_mismatch() {
        let sums = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  tetherctl-windows-x86_64.zip
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *./tetherctl-linux-x86_64.tar.gz
";
        assert_eq!(
            parse_sha256sums_for_asset(sums, "tetherctl-windows-x86_64.zip").unwrap(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            parse_sha256sums_for_asset(sums, "tetherctl-linux-x86_64.tar.gz").unwrap(),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert!(parse_sha256sums_for_asset(sums, "missing.tar.gz").is_err());
        assert!(parse_sha256sums_for_asset("not-a-hash  tetherctl-linux-x86_64.tar.gz", "tetherctl-linux-x86_64.tar.gz").is_err());
        assert!(constant_time_eq_hex(
            "AABBCC",
            "aabbcc"
        ));
        assert!(!constant_time_eq_hex("aabb", "aabc"));
    }

    #[test]
    fn tar_gz_and_zip_extractors_extract_binary_and_block_traversal() {
        let payload = b"#!/bin/sh\necho tetherctl 9.9.9\n";
        let tgz = build_sample_tar_gz(&[("README.md", b"doc"), ("bin/tetherctl", payload)]);
        assert_eq!(extract_binary_from_tar_gz(&tgz, "tetherctl").unwrap(), payload);

        let zip_bytes = build_sample_zip(&[("README.md", b"doc"), ("tetherctl.exe", payload)]);
        assert_eq!(extract_binary_from_zip(&zip_bytes, "tetherctl.exe").unwrap(), payload);

        assert!(extract_binary_from_tar_gz(&tgz, "missing").is_err());
        assert!(extract_binary_from_zip(&zip_bytes, "missing.exe").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn offline_from_dir_update_verifies_sha256_swaps_atomically_and_rejects_bad_hash() {
        let tmp = std::env::temp_dir().join(format!("tetherctl-upd-offline-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let (asset_name, bin_name) = current_platform_asset().unwrap();
        let target_exe = tmp.join(bin_name);
        fs::write(&target_exe, "#!/bin/sh\necho \"tetherctl 0.5.6\"\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target_exe, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let new_script = b"#!/bin/sh\necho \"tetherctl 9.9.9\"\n";
        let archive = build_sample_tar_gz(&[(bin_name, new_script)]);
        let real_sha = compute_sha256_hex(&archive);

        let feed_dir = tmp.join("feed");
        fs::create_dir_all(&feed_dir).unwrap();
        fs::write(feed_dir.join(asset_name), &archive).unwrap();

        // 1. Corrupt SHA256SUMS.txt must fail before modifying target_exe.
        fs::write(
            feed_dir.join("SHA256SUMS.txt"),
            format!("{}  {asset_name}\n", "0".repeat(64)),
        )
        .unwrap();
        let bad_err = run_update_with_bases_and_target(
            UpdateOptions {
                check: false,
                version: None,
                force: false,
                from_dir: Some(feed_dir.clone()),
                yes: true,
            },
            GITHUB_API_BASE,
            GITHUB_WEB_BASE,
            &target_exe,
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(bad_err.to_string().contains("SHA-256"));
        assert!(String::from_utf8_lossy(&fs::read(&target_exe).unwrap()).contains("0.5.6"));

        // 2. Broken binary failing `--version` must fail smoke test without touching target_exe.
        let broken_script = b"#!/bin/sh\nexit 2\n";
        let broken_archive = build_sample_tar_gz(&[(bin_name, broken_script)]);
        let broken_sha = compute_sha256_hex(&broken_archive);
        fs::write(feed_dir.join(asset_name), &broken_archive).unwrap();
        fs::write(feed_dir.join("SHA256SUMS.txt"), format!("{broken_sha}  {asset_name}\n")).unwrap();
        let smoke_err = run_update_with_bases_and_target(
            UpdateOptions {
                check: false,
                version: None,
                force: false,
                from_dir: Some(feed_dir.clone()),
                yes: true,
            },
            GITHUB_API_BASE,
            GITHUB_WEB_BASE,
            &target_exe,
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(smoke_err.to_string().contains("--version"));
        assert!(String::from_utf8_lossy(&fs::read(&target_exe).unwrap()).contains("0.5.6"));

        // 3. Valid SHA256 + passing `--version` swaps atomically.
        fs::write(feed_dir.join(asset_name), &archive).unwrap();
        fs::write(feed_dir.join("SHA256SUMS.txt"), format!("{real_sha}  {asset_name}\n")).unwrap();
        let rep = run_update_with_bases_and_target(
            UpdateOptions {
                check: false,
                version: Some("v9.9.9".to_string()),
                force: true,
                from_dir: Some(feed_dir),
                yes: true,
            },
            GITHUB_API_BASE,
            GITHUB_WEB_BASE,
            &target_exe,
            |_| Ok(()),
        )
        .await
        .unwrap();
        assert!(rep.updated);
        assert_eq!(rep.installed_version, "9.9.9");
        assert_eq!(rep.sha256, real_sha);
        assert!(String::from_utf8_lossy(&fs::read(&target_exe).unwrap()).contains("9.9.9"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn mock_http_check_and_download_flow_verifies_release_and_sha256() {
        let (asset_name, bin_name) = current_platform_asset().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        // Construir un archivo válido con contenido de prueba para validar check HTTP y descarga+SHA256.
        let fake_payload = b"mock-binary-for-sha-check";
        let archive = if asset_name.ends_with(".tar.gz") {
            build_sample_tar_gz(&[(bin_name, fake_payload)])
        } else {
            build_sample_zip(&[(bin_name, fake_payload)])
        };
        let archive_sha = compute_sha256_hex(&archive);
        let sums = format!("{archive_sha}  {asset_name}\n");
        let latest_json = format!(
            r#"{{"tag_name":"v9.9.9","html_url":"{base_url}/Trsitamskull/tether-ctl/releases/tag/v9.9.9"}}"#
        );

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut stream, _)) = listener.accept().await {
                    let sums_c = sums.clone();
                    let archive_c = archive.clone();
                    let latest_c = latest_json.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, ctype, body): (&str, &str, Vec<u8>) = if path.ends_with("/releases/latest") {
                            ("200 OK", "application/json", latest_c.into_bytes())
                        } else if path.ends_with("/SHA256SUMS.txt") {
                            ("200 OK", "text/plain", sums_c.into_bytes())
                        } else if path.ends_with(asset_name) {
                            ("200 OK", "application/octet-stream", archive_c)
                        } else {
                            ("404 Not Found", "text/plain", b"not found".to_vec())
                        };
                        let hdr = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes()).await;
                        let _ = stream.write_all(&body).await;
                    });
                }
            }
        });

        // 1. Verify `--check` parses latest version from mock GitHub API.
        let check = check_latest_release_with_bases(&base_url, &base_url, None)
            .await
            .unwrap();
        assert_eq!(check.latest_version, "9.9.9");
        assert!(check.update_available);

        // 2. Verify download + SHA256SUMS verification succeeds cleanly via HTTP client.
        let client = build_http_client().unwrap();
        let fetched_sums = String::from_utf8(
            download_limited_bytes(
                &client,
                &format!("{base_url}/Trsitamskull/tether-ctl/releases/download/v9.9.9/SHA256SUMS.txt"),
                MAX_SUMS_BYTES,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let parsed = parse_sha256sums_for_asset(&fetched_sums, asset_name).unwrap();
        let fetched_archive = download_limited_bytes(
            &client,
            &format!("{base_url}/Trsitamskull/tether-ctl/releases/download/v9.9.9/{asset_name}"),
            MAX_ARCHIVE_BYTES,
        )
        .await
        .unwrap();
        assert!(constant_time_eq_hex(&parsed, &compute_sha256_hex(&fetched_archive)));
        assert!(download_limited_bytes(&client, &format!("{base_url}/nope"), MAX_SUMS_BYTES).await.is_err());

        server.abort();
    }
}
