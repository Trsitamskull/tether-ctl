# Capítulo 9 — Manual Maestro para Agentes de IA y Automatización (`tetherctl v0.4.0`)

> **Propósito:** documento técnico autocontenido e inequívoco para que cualquier **agente de IA**, orquestador o operador automatizado pueda **instalar, configurar, operar, diagnosticar, remediar, explicar en TUI y desmontar** `tetherctl` en **Linux (`x86_64`)** y **Windows (`x86_64`)** en todos los escenarios de laboratorio sin necesidad de leer el código fuente.
>
> **Regla de mantenimiento de repositorio:** antes de modificar archivos de `tether-ctl`, lee [`../AGENTS.md`](../AGENTS.md) y [`../MEMORY.md`](../MEMORY.md).

---

## Tabla de contenidos

1. [Reglas operativas obligatorias, códigos de salida y facturación](#1-reglas-operativas-obligatorias-códigos-de-salida-y-facturación)
2. [Instalación exhaustiva en Linux y Windows (online, paquetes nativos, USB offline y fuente)](#2-instalación-exhaustiva-en-linux-y-windows-online-paquetes-nativos-usb-offline-y-fuente)
3. [Esquema completo de `tether.toml` (`deny_unknown_fields`) y variables `TETHER_*`](#3-esquema-completo-de-tethertoml-deny_unknown_fields-y-variables-tether_)
4. [Catálogo detallado de TODOS los comandos y subcomandos CLI](#4-catálogo-detallado-de-todos-los-comandos-y-subcomandos-cli)
5. [Referencia completa de la TUI (`v0.4.0`) — Paneles, 27 comandos de Paleta y Modales](#5-referencia-completa-de-la-tui-v040--paneles-27-comandos-de-paleta-y-modales)
6. [Protocolo JSON-RPC 2.0 (`agent` ↔ `remote`) y esquemas en disco (`0600`)](#6-protocolo-json-rpc-20-agent--remote-y-esquemas-en-disco-0600)
7. [Playbooks completos de todos los casos y laboratorios](#7-playbooks-completos-de-todos-los-casos-y-laboratorios)
   - [Caso 0 — Preparación del VPS Relay (manual y `cloud create`)](#caso-0--preparación-del-vps-relay-manual-y-cloud-create)
   - [Casos 1 a 4 — Matriz completa 2×2 (Linux/Windows Interno ↔ Externo)](#casos-1-a-4--matriz-completa-22-linuxwindows-interno--externo)
   - [Caso 5 (`PRU-005`) — Endpoint Linux preconfigurado en sede remota por Ethernet](#caso-5-pru-005--endpoint-linux-preconfigurado-en-sede-remota-por-ethernet)
   - [Árbol de diagnóstico en 3 niveles, remediaciones y Salvavidas USB offline](#árbol-de-diagnóstico-en-3-niveles-remediaciones-y-salvavidas-usb-offline)
   - [Desmontaje limpio completo](#desmontaje-limpio-completo)
   - [Troubleshooting exhaustivo por síntoma](#troubleshooting-exhaustivo-por-síntoma)
   - [Apéndice del laboratorio (`PRU-005`, datos reales de referencia)](#apéndice-del-laboratorio-pru-005-datos-reales-de-referencia)
8. [Arquitectura de módulos (`src/`) e invariantes no negociables](#8-arquitectura-de-módulos-src-e-invariantes-no-negociables)

---

## 1. Reglas operativas obligatorias, códigos de salida y facturación

### 1.1 Reglas para ejecución autónoma por agentes
1. **Nunca lances `tetherctl` sin subcomando en pipelines/entornos sin TTY** (o añade `--no-tui`): sin subcomando intenta abrir la interfaz interactiva `ratatui` en pantalla completa.
2. **Usa `--json` siempre que esté disponible** (`status`, `health`, `doctor`, `diag collect|show|export|import`, `cloud status|list|reap`, `session start`, y los 21 verbos `remote *`) para parsear resultados de forma determinista.
3. **Pasa `--yes` (y `--force` donde aplique) en acciones destructivas o administrativas:**
   - Local: `cloud destroy --yes [--force]`, `cloud recreate --yes`, `cloud reap --yes`, `clean --yes`, `diag clear --yes`.
   - Remoto (`agent` con `allow_remote_admin = true`): `reload-config`, `set-local-bind`, `set-profile-option`, `restart-profile`, `restart-agent`, `install-service`, `uninstall-service`, `forget-host-key` exigen **`--yes`** (`confirmed: true`); si se omite, el agente responde JSON-RPC `-32002` (`ERR_FORBIDDEN`).
4. **Inspecciona con `--dry-run` antes de `install-service`** en hosts nuevos para validar la definición `systemd` o XML `schtasks` antes de tocar servicios del sistema.
5. **Usa `doctor --profile <p> --skip-network --json`** cuando valides un equipo preconfigurado antes de enviarlo a su red definitiva (valida sintaxis TOML, existencia/permisos de `identity_file` y `known_hosts` sin requerir salida al VPS ni al objetivo interno).
6. **No dupliques servicios `--agent` y `--profile <p>`:** cuando `<p>` figura en `[agent].profiles`, `tetherctl agent` ya arranca y supervisa su túnel automáticamente. Instala únicamente `install-service --agent` (desde `v0.5.0`, `install-service --profile <p>` falla con código `-32002` + `hint: "install-service --agent --system"`, y `run_supervisor` usa `state/<p>.lock` para salir limpio si hay otro supervisor activo).
7. **Prefiere el flujo ergonómico `setup` / `setup-controller` (`v0.5.0`)** sobre secuencias manuales largas de `icacls`/`setx`/`mkdir`/`install-service` cuando exista un `tether.toml` base o configures un controlador nuevo.
8. **Verifica keepalives del VPS en despliegues manuales (`ClientAliveInterval 15`):** siempre que el relay VPS NO haya sido creado con `tetherctl cloud create`, confirma con `sshd -T | grep -i clientalive` que `clientaliveinterval` sea `15` (y `clientalivecountmax 3`, **nunca `0`**). Si queda en `0`, un cambio Ethernet ↔ Wi-Fi o corte ISP deja sesiones `sshd-session` zombis reteniendo `:9000`/`:9010` y bloqueando la reconexión automática del endpoint.
9. **Usa marcadores en cualquier archivo versionado (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<TOKEN>`):** no escribas secretos, contraseñas ni API keys en `tether.toml`, CLI flags ni archivos temporales persistentes; léelos únicamente de variables `TETHER_*`, `--token-file` o del keyring del SO.

### 1.2 Códigos de salida (`ExitCode`)

| Código | Significado exacto |
| --- | --- |
| **`0`** | Comando completado con éxito. `doctor` sin ningún check `FAIL` (`PASS` y `WARN` devuelven `0`). `diag collect` **siempre** devuelve `0` aunque no haya conectividad (registra los fallos en el snapshot sin abortar). |
| **`1`** | Error de configuración (`deny_unknown_fields`), archivo/perfil inexistente, error de red/SSH/API Vultr, rechazo de token (`-32001`), acción prohibida (`-32002`), verificación SHA-256 fallida en `diag import` o `doctor` con al menos un check en estado **`FAIL`**. |
| **`2`** | `tetherctl health --profile <p>` ejecutado correctamente cuando la sonda HTTP/TCP devuelve fallo de conexión o código HTTP de error. |

### 1.3 Regla de facturación Cloud
> **INVARIANT DE COSTO:** apagar un servidor Vultr (`poweroff` / panel Stop) **NO detiene el cobro por hora**; **únicamente destruir** (`cloud destroy` / `cloud reap` / `session stop --destroy`) detiene la facturación. Al concluir un flujo con `[cloud]`, verifica siempre `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether`.

---

## 2. Instalación exhaustiva en Linux y Windows (online, paquetes nativos, USB offline y fuente)

`tetherctl` se compila como **un único binario estático** sin dependencias externas (`russh` en Rust puro; **no requiere Python, Node, Git Bash, Cygwin ni `ssh.exe`**).

### 2.1 Linux (`x86_64`, binario musl estático)

#### Opción A — Script oficial `scripts/install.sh` (verifica `SHA256SUMS.txt`)
Flags soportados:
- `--version <tag>`: instala un tag específico (ej. `v0.4.0`; default `latest`).
- `--dir <ruta>`: carpeta de instalación personalizada.
- `--system`: instala en `/usr/local/bin/tetherctl` (usa `sudo` si `id -u != 0`) y copia `tether.toml.example` a `/usr/local/share/doc/tetherctl/`.
- `--from-dir <ruta>`: instala **offline** leyendo `tetherctl-linux-x86_64.tar.gz` y `SHA256SUMS.txt` locales (soporta finales CRLF/LF y rutas `./` o `*`).
- `--uninstall`: borra el binario de `--dir` (o `~/.local/bin` / `/usr/local/bin` con `--system`) sin tocar `tether.toml`.
- `--yes`: modo no interactivo.

```bash
# 1. Instalación para usuario (~/.local/bin/tetherctl):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --yes

# 2. Instalación global del sistema (OBLIGATORIA si usarás systemd --system):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes

# 3. Actualización segura: sustituye el binario atómicamente (install .new + mv -f), incluso si corre en segundo plano.
# 4. Verificación:
tetherctl --version
```

#### Opción B — Paquetes nativos `.deb` (Ubuntu/Debian), `.rpm` (Fedora/RHEL) y `.tar.gz` manual
```bash
VER="0.4.0" && cd /tmp

# Debian / Ubuntu:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl_${VER}_amd64.deb"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
grep "tetherctl_${VER}_amd64.deb" SHA256SUMS.txt | sha256sum -c -
sudo apt install -y "./tetherctl_${VER}_amd64.deb"

# Fedora / RHEL / Rocky:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl-${VER}-1.x86_64.rpm"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
grep "tetherctl-${VER}-1.x86_64.rpm" SHA256SUMS.txt | sha256sum -c -
sudo dnf install -y "./tetherctl-${VER}-1.x86_64.rpm"

# Manual .tar.gz (Arch / Alpine / openSUSE):
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-linux-x86_64.tar.gz"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt"
grep "tetherctl-linux-x86_64.tar.gz" SHA256SUMS.txt | sha256sum -c -
tar -xzf tetherctl-linux-x86_64.tar.gz && sudo install -m 0755 tetherctl /usr/local/bin/tetherctl
```
Los paquetes `.deb`/`.rpm` instalan el binario en `/usr/bin/tetherctl` (`0755`) y documentación en `/usr/share/doc/tetherctl/`.

#### Opción C — Instalación offline USB o compilación desde fuente (Linux)
```bash
# Offline USB (carpeta con tetherctl-linux-x86_64.tar.gz + SHA256SUMS.txt + install.sh):
sudo sh /media/usb/tetherctl/install.sh --from-dir /media/usb/tetherctl --system --yes

# Compilar desde fuente (Rust >= 1.89):
git clone https://github.com/Trsitamskull/tether-ctl.git && cd tether-ctl
cargo build --release --locked
sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl
```

#### Permisos de llaves y configuración en Linux
```bash
sudo mkdir -p /etc/tetherctl/keys
sudo chmod 700 /etc/tetherctl/keys
sudo chmod 600 /etc/tetherctl/keys/id_ed25519
sudo chmod 600 /etc/tetherctl/tether.toml
```

---

### 2.2 Windows 10 / 11 / Server (`x86_64`, MSVC `+crt-static`)

#### Opción A — Script oficial `scripts/install.ps1` (compatible con **Windows PowerShell 5.1** y **PowerShell 7+**)
Características de robustez integradas en `install.ps1`:
- Escrito en **ASCII puro** (sin problemas de codificación UTF-8 sin BOM en PS 5.1).
- Detecta SO 64-bit incluso si se invoca desde PowerShell 32-bit (`PROCESSOR_ARCHITEW6432`).
- Fija TLS 1.2 + `$ProgressPreference = "SilentlyContinue"` y reintenta descargas hasta 3 veces con backoff.
- Verifica estrictamente `SHA256SUMS.txt` con `Get-FileHash` (aborta si no coincide).
- Permite **actualización en caliente**: si `tetherctl.exe` ya existe o está corriendo, lo mueve a `tetherctl.exe.old` antes de copiar la versión nueva.
- Ejecuta `Unblock-File` automáticamente sobre `tetherctl.exe`.
- Actualiza sin duplicados tanto `PATH` persistente (`User` o `Machine` con `-System`) como `$env:Path` de la sesión actual.

Parámetros de `install.ps1`:
- `-Version <tag>`: `latest` (default) o ej. `v0.4.0`.
- `-InstallDir <ruta>`: carpeta destino (default `%LOCALAPPDATA%\Programs\tetherctl`, o `C:\tetherctl` con `-System`).
- `-System`: instala en `C:\tetherctl` y añade a `PATH Machine` (**valida antes que PowerShell sea Administrador**).
- `-FromDir <ruta>`: instala **offline** desde carpeta con `tetherctl-windows-x86_64.zip` y `SHA256SUMS.txt`.
- `-Uninstall`: elimina `tetherctl.exe` y limpia la ruta del `PATH` conservando cualquier `tether.toml`.
- `-NoPath`: no modifica `PATH`.

#### PowerShell 5.1 / PowerShell 7 / Windows Terminal
> **Regla crítica para agentes al generar comandos de PowerShell:** cuando el operador ya está dentro de `PS C:\...>`, **NUNCA** generes `powershell -Command "$var = ...; & $var ..."` con comillas dobles por fuera, porque el PowerShell padre expande `$var` a cadena vacía antes de pasarlo al hijo (`= : El término '=' no se reconoce`, `Falta un argumento para 'OutFile'`). Usa siempre rutas directas sin variables (`"$env:TEMP\install-tetherctl.ps1"`) o comillas simples `'...'` alrededor de `-Command`.

```powershell
# 1. Instalación por usuario (%LOCALAPPDATA%\Programs\tetherctl):
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex

# 2. Instalación global en C:\tetherctl\ (PowerShell como Administrador — directa, sin variables $s ni comillas anidadas):
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile "$env:TEMP\install-tetherctl.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\install-tetherctl.ps1" -System

# 3. Instalación offline USB (PowerShell como Administrador):
powershell -NoProfile -ExecutionPolicy Bypass -File "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System
```

#### CMD / Símbolo del sistema (`cmd.exe`)
```bat
REM Automático usuario:
powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"

REM Automático global C:\tetherctl\ (CMD como Administrador):
curl.exe -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 -o "%TEMP%\install-tetherctl.ps1" && powershell -NoProfile -ExecutionPolicy Bypass -File "%TEMP%\install-tetherctl.ps1" -System

REM Manual puro CMD (curl.exe + certutil + tar.exe integrados; NUNCA usar setx PATH "%PATH%;..."):
mkdir "%TEMP%\tetherctl-dist" C:\tetherctl 2>nul
curl.exe -fsSL "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-windows-x86_64.zip" -o "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip"
curl.exe -fsSL "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt" -o "%TEMP%\tetherctl-dist\SHA256SUMS.txt"
certutil -hashfile "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip" SHA256
findstr /i "tetherctl-windows-x86_64.zip" "%TEMP%\tetherctl-dist\SHA256SUMS.txt"
tar.exe -xf "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip" -C C:\tetherctl
```

#### Git Bash (`MINGW64` — `install.sh` es solo Linux; usar `MSYS_NO_PATHCONV=1` o ZIP manual)
```bash
MSYS_NO_PATHCONV=1 powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
```

#### Opción B — Endurecimiento obligatorio en Windows (Defender, `icacls` y variables Machine)
Cuando el endpoint interno es Windows y corre con Scheduled Task `S4U` (`--system`) sin sesión interactiva:
```powershell
# 1. Excluir C:\tetherctl de Windows Defender para evitar cuarentena o latencia en el arranque:
Unblock-File -Path "C:\tetherctl\tetherctl.exe"
Add-MpPreference -ExclusionPath "C:\tetherctl"

# 2. Llave Ed25519 sin passphrase en ruta absoluta (NUNCA usar ~ en servicios SYSTEM/S4U):
New-Item -ItemType Directory -Force -Path "C:\tetherctl\keys" | Out-Null
ssh-keygen -t ed25519 -N '""' -f "C:\tetherctl\keys\id_ed25519"
icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"

# 3. Variables de entorno Machine (visibles para servicios S4U tras reinicio):
setx /M TETHER_AGENT_TOKEN "<TOKEN>"
setx /M TETHER_CONFIG "C:\tetherctl\tether.toml"
$env:TETHER_AGENT_TOKEN = "<TOKEN>"
$env:TETHER_CONFIG = "C:\tetherctl\tether.toml"

# 4. Verificar binario:
C:\tetherctl\tetherctl.exe --version
```

#### Opción C — Compilación desde fuente en Windows
```powershell
git clone https://github.com/Trsitamskull/tether-ctl.git && cd tether-ctl
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --locked --target x86_64-pc-windows-msvc
New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
Copy-Item target\x86_64-pc-windows-msvc\release\tetherctl.exe C:\tetherctl\tetherctl.exe
```

---

## 3. Esquema completo de `tether.toml` (`deny_unknown_fields`) y variables `TETHER_*`

Todo bloque en [`src/config.rs`](../src/config.rs) usa `#[serde(deny_unknown_fields)]`: cualquier clave no declarada (`password`, `api_key`, etc.) falla la validación de inmediato.

### 3.1 Semántica exacta de `local_bind` y `remote_bind`

| `mode` | Lado donde corre | Qué es `local_bind` | Qué es `remote_bind` | Equivalente OpenSSH `-N` |
| --- | --- | --- | --- | --- |
| `"reverse"` | Endpoint interno (`agent` + servicio) | **Destino TCP alcanzable desde la red del endpoint interno** (IP o hostname DNS, ej. `<INTERNAL_TARGET_IP>:80` o `<INTERNAL_HOSTNAME>:80`) | Dirección loopback en el VPS donde escucha `sshd` (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<PORT> <user>@<VPS_IP>` |
| `"local"` | Equipo controlador externo | Socket en tu estación local (`127.0.0.1:<LOCAL_BIND_PORT>`) | Socket loopback del VPS que empuja el remoto (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> <user>@<VPS_IP>` |

### 3.2 Todos los campos válidos por sección

#### `[cloud]` (opcional, Vultr API v2)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `provider` | String | `"vultr"` | Solo `"vultr"` soportado actualmente |
| `api_key_env` | String | `"TETHER_VULTR_API_KEY"` | Nombre de var env / entrada keyring `"tetherctl"` |
| `default_region` | String | `"mia"` | Slug de región Vultr |
| `default_plan` | String | `"vc2-1c-1gb"` | Slug de plan Vultr |
| `default_os` | String | `"ubuntu-24.04"` | Imagen de SO (`ubuntu-24.04`, `debian-12`, etc.) |
| `ssh_key_path` | String | `"~/.ssh/id_ed25519.pub"` | Ruta a **llave pública** a subir a Vultr |
| `hourly_rate_usd` | `f64?` | `None` | Tarifa manual opcional USD/hora |

#### `[agent]` (opcional, demonio en el endpoint interno)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `listen` | String | `"127.0.0.1:9010"` | `host:port` válido con puerto > 0 |
| `control_port` | `u16` | `9010` | Puerto > 0 en `127.0.0.1` del VPS |
| `token_env` | String | `"TETHER_AGENT_TOKEN"` | Var env / keyring con el token compartido |
| `ssh_host` / `ssh_port` / `ssh_user` | `"auto"` / `22` / `"root"` | Host/IP, puerto SSH y usuario del VPS |
| `tunnel_ports` | `Vec<u16>` (`[]`, hereda de `profiles`) | Fallback SSH multi-puerto para el canal de control del agente (`v0.5.1`); si se omite, hereda los `tunnel_ports` de `[agent].profiles` |
| `identity_file` / `known_hosts_file` | `String?` / `~/.ssh/known_hosts` | Llave privada (sin `~` en servicios SYSTEM) y archivo `known_hosts` |
| `profiles` | `Vec<String>` | `[]` | Perfiles supervisados como hijos por `agent` |
| `allow_remote_destroy` | `bool` | `false` | Habilita RPC `destroy_cloud` |
| `allow_remote_admin` | `bool` | `false` | Habilita RPCs administrativos (`reload_config`, `set_*`, `restart_*`, `*service`, `forget_host_key`) |
| `remote_admin_allowlist` | `Vec<String>` | Los 7 campos seguros | Debe ser subconjunto de `["local_bind","remote_bind","health_url","tunnel_ports","check_interval_secs","max_failures","keepalive_jitter_secs"]` |
| `audit_log` | `bool` | `true` | Registra acciones remotas en `state/audit.log` (`0600`) |
| `name` | `String?` | `"local-agent"` | Nombre lógico del agente |

#### `[diag]` (opcional, snapshots offline automáticos)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | Habilita captura local en `state/diag/` |
| `on_fail` | `bool` | `true` | Captura automática en fallo de arranque, watchdog o canal de control |
| `max_snapshots` | `usize` | `5` | `>= 1`; rotación por perfil |
| `interval_secs` | `u64` | `60` | `>= 10`; periodo mínimo entre capturas en fallo continuo |
| `include_system_info` | `bool` | `true` | Recolecta red, rutas, DNS, DHCP, servicios y tail de logs sanitizados |
| `max_snapshot_bytes` | `usize` | `262144` | `>= 4096`; tope en bytes por JSON |

#### `[endpoints.<nombre>]` (controlador externo; alias `[remote_endpoints.<nombre>]`)
- `vps_host` / `ssh_host` (obligatorio), `vps_port` / `ssh_port` (`22`), `vps_user` / `ssh_user` (`"root"`), `identity_file` (`None`), `known_hosts_file` (`None`), `control_port` (`9010`), `token_env` (`"TETHER_AGENT_TOKEN"`).

#### `[profiles.<nombre>]`
- **Obligatorios:** `mode` (`"local"` | `"reverse"`), `ssh_host`, `ssh_user`, `local_bind` (`host:port`, soporta hostname), `remote_bind` (`host:port`).
- **Opcionales:** `ssh_port` (`22`), `tunnel_port` (`None`), `tunnel_ports` (`[]`), `identity_file` (`None`), `known_hosts_file` (`None`), `health_url` (`http://<local_bind>/`), `check_interval_secs` (`20`, `> 0`), `max_failures` (`3`, `> 0`), `keepalive_jitter_secs` (`0`), `proxy_command` (`None`), `backend` (`"russh"` | `"openssh"`), `cloud_ttl_hours` (`0`), `auto_destroy_on_stop` (`false`), `max_cost_usd` (`None`), `label_prefix` (`"tether"`), `cloud_region`, `cloud_plan`, `cloud_os`, `remote_agent`, `duckdns_domain`.

### 3.3 Variables de entorno `TETHER_*`
`TETHER_CONFIG` (ruta TOML), `TETHER_PROFILE` (perfil default), `TETHER_LOG` (`error|warn|info|debug|trace`), `TETHER_AGENT_TOKEN` (secreto RPC, prioridad 1), `TETHER_AGENT_TOKEN_FILE` (ruta a archivo `0600`/ACL con el secreto RPC, prioridad 2 si falta `TETHER_AGENT_TOKEN`; usada automáticamente por `setup --standard-paths`), `TETHER_VULTR_API_KEY` (API Vultr v2), `TETHER_OWNER` y `TETHER_PURPOSE` (tags Vultr), `TETHER_DUCKDNS_TOKEN` (DuckDNS), `TETHER_DATA_DIR` (directorio raíz estándar para `state/` y `logs/`, ej. `/var/lib/<service-name>`), `TETHER_LOG_DIR` (directorio explícito para `tetherctl.log`), `TETHER_STATE_DIR` (override legacy directo del directorio `state/`).

---

## 4. Catálogo detallado de TODOS los comandos y subcomandos CLI

**Opciones globales (siempre ANTES del subcomando):**
- `--config <RUTA>` (env `TETHER_CONFIG`, default `tether.toml`)
- `--log <NIVEL>` (env `TETHER_LOG`, default `info`)
- `--no-tui` (desactiva TUI si no se pasa subcomando y muestra tabla plana)

### 4.1 Túneles, preflight, reportes y servicios locales

| Comando y flags exactos | Qué hace internamente | Cuándo usarlo / ejemplo / JSON |
| --- | --- | --- |
| `tetherctl tui` | Lanza TUI interactiva completa | Uso humano interactivo. En scripts **nunca** invocar |
| `tetherctl init [--out tether.toml]` | Wizard interactivo CLI que valida y escribe `tether.toml` | Crear config guiada sin TTY |
| `tetherctl setup [-p <p>] [--token T \| --token-file f] [--key-from k] [--system] [--standard-paths] [--service-name N] [--force] [--yes] [--json]` | Crea dirs, copia/asegura llave (`chmod 600`/`icacls`), inicializa `known_hosts`, persiste env y corre `doctor --skip-network` e instala `--agent` o `--profile`. Con `--standard-paths` usa FHS `/var/lib/<N>/` (`0700`/`0600`) o `C:\ProgramData\<N>\`, escribe `agent.token` + `TETHER_AGENT_TOKEN_FILE` + `TETHER_DATA_DIR`, aplica defaults `keepalive_jitter_secs=15`, `check_interval_secs=60` (watchdog TCP sigue a `20s`) y `tunnel_ports=[443, 8080, 22]` si no fueron sobreescritos, y exige `--force` ante contenido ajeno. `--service-name` valida `[a-zA-Z0-9:_.-]+` (default `tetherctl-agent`) | Despliegue estándar FHS o clásico en 1 comando en endpoint Linux/Windows |
| `tetherctl setup-controller --endpoint E --vps H:P --identity K [--token T \| --token-file f] [--local-bind 127.0.0.1:8080] [--remote-bind 127.0.0.1:9000] [--health-url U] [--web-only] [--install-service] [--system] [--yes] [--json]` | Crea/actualiza `[endpoints.E]` + `[profiles.E-local]` (o solo `[profiles.E-local]` con `--web-only`), imprime la línea `permitopen` para `/root/.ssh/authorized_keys` del VPS, prueba `remote status` si no es `--web-only` y con `--install-service` instala y arranca de inmediato el servicio persistente del perfil `-L` (sin `tmux`) | Configurar controlador Admin o invitado Solo Web (`--web-only`), con persistencia nativa si se pasa `--install-service` |
| `tetherctl up -p <p> [--system] [--yes]` | Supervisa túnel `-L`/`-R` (`-N`) con `state/<p>.lock`, backoff `3..30s` ±20% jitter, watchdog TCP fijo cada `20s` (desacoplado de `check_interval_secs` HTTP) ×3, captura `stderr_tail` y dispara `diag`. Con `--system` instala si falta, inicia servicio OS y muestra tabla tras 5s | Uso directo, arranque en `--system` o `ExecStart` |
| `tetherctl attach -p <p> [--wait] [--timeout 120]` | Verifica vía `direct-tcpip` que `<vps>:<remote_bind>` escucha antes de levantar `-L`. **Corre en primer plano (muere si cierra terminal); para persistencia ante cierre de terminal, suspensión y reinicio usar `install-service -p <p>` o `setup-controller --install-service`** | Uso interactivo puntual en controlador (`mode="local"`). Para sesiones largas/días usar servicio nativo |
| `tetherctl status [-p <p>] [--json] [--tui] [--refresh-secs 2]` | JSON prioriza `profile`, `state`, `control_channel_connected` (con fallback a `state/agent.json`), `http_status`, `tunnel_pid`, `recent_errors` (incluyendo `stderr_tail`) y `restart_count` | Monitoreo periódico: `tetherctl status --json` |
| `tetherctl health -p <p> [--json]` | `GET` a `health_url` capturando solo status HTTP, latencia ms y cabeceras `Server`/`X-Powered-By`/`Content-Type` | Verificación rápida (exit `0` ok / `2` fallo): `tetherctl health -p lab-http --json` |
| `tetherctl doctor -p <p> [--skip-network\|--offline] [--json]` | Checks: `config`, `identity_file`, `agent_token_file` (si existe `TETHER_AGENT_TOKEN_FILE` o `agent.token` hermano, valida `0600`/ACL y no vacío), `known_hosts`, `dns`, `ssh_tcp` (`tunnel_ports`), `reverse_target`, `health_url`, `cloud_ttl`, `cloud_budget` | Preflight online o pre-entrega offline (`--skip-network --json`) |
| `tetherctl report -p <p> [--out file.md] [--json file.json] [--no-probe] [--pru-id ID]` | Genera reporte MD/JSON con `session_started_at`, `session_ended_at`, `effective_uptime`, `reconnect_count`, `tunnel_port_active`, `sanitized_payload_sha256` y `registro_pruebas_row` | Evidencia final: `tetherctl report -p lab-http --pru-id PRU-005 --out r.md --json r.json` |
| `tetherctl clean [-p <p>] [--all] [--yes]` | Borra `state/<p>.json`, `state/cloud-<p>.json` y logs antiguos (nunca toca VPS) | Limpieza final en ambos equipos: `tetherctl clean --all --yes` |
| `tetherctl install-service [-p <p>\|--agent] [--watchdog] [--service-name N] [--system] [--dry-run] [--print-xml] [--force] [--yes] [--json]` | `--dry-run` muestra resumen en 1 línea (`--print-xml` imprime XML/unidad). `--service-name` personaliza la unidad/tarea. Rechaza `-p <p>` si `<p>` está en `[agent].profiles` con `-32002` + `hint: "install-service --agent --system"` salvo `--force` | Persistencia multi-semana: primero `--dry-run`, luego `--system --yes` |
| `tetherctl uninstall-service [-p <p>\|--agent] [--watchdog] [--service-name N] [--system]` | Para, deshabilita y borra servicio `systemd` (incluido drop-in `override.conf`) o tarea programada | Desmontaje del servicio persistente |

### 4.2 Diagnóstico offline (`tetherctl diag ...`)

| Subcomando y flags | Función técnica |
| --- | --- |
| `diag collect -p <p> [--reason boot\|fail\|manual] [--out <dir>] [--json]` | Recolecta snapshot completo sanitizado (`state/diag/<p>-<UTC>.json` + `-latest.json`), rota a `max_snapshots`, recorta a `max_snapshot_bytes`. **Nunca falla sin red** (exit `0`). |
| `diag show [-p <p>] [--latest] [--json]` | Muestra resumen `PASS`/`WARN`/`FAIL`, metadatos host, SHA-256 y `suggested_actions` del último snapshot. |
| `diag export [-p <p>] --out <ruta.tar.gz\|.zip> [--json]` | Empaqueta snapshots `state/diag/`, `state/*.json`, `logs/tetherctl.log`, `state/audit.log`, `README.txt` (checklist 5 min) y `SHA256SUMS.txt`. |
| `diag import --in <archivo> [--json]` | Verifica todos los checksums de `SHA256SUMS.txt` y vuelca `verified_checksums`, `checksum_errors`, `snapshots` y `readme_excerpt`. |
| `diag clear [-p <p>] [--all] [--yes]` | Elimina snapshots locales de `state/diag/`. |

### 4.3 Control y remediación remota (`tetherctl agent` y 21 subcomandos `tetherctl remote ...`)

- **`tetherctl agent`**: demonio multiplataforma que abre JSON-RPC en `[agent].listen`, levanta su propio `-R` al VPS en `control_port` y supervisa `[agent].profiles`.

Si omites `-e/--endpoint` en `remote`, resuelve automáticamente `profile.remote_agent` (o el único endpoint configurado si hay solo uno):

| Categoría | Subcomando exacto y flags | Acción en el endpoint remoto |
| --- | --- | --- |
| **Local** | `remote list [--json]` | Lista `[endpoints.*]` configurados localmente |
| **Lectura / Túnel** | `remote status [-e E] [-p P] [--json]` | Estado del agente y perfiles remotos (`uptime`, `pid`, `active_tunnel_port`) |
| **Lectura / Túnel** | `remote start / stop [-e E] [-p P] [--json]` | Arranca o detiene el perfil de datos en el remoto |
| **Lectura / Túnel** | `remote health [-e E] [-p P] [--json]` | Ejecuta `health` desde dentro del endpoint remoto |
| **Lectura / Túnel** | `remote logs [-e E] [--tail 50] [--json]` | Devuelve últimas `N` líneas sanitizadas de log del remoto |
| **Lectura / Túnel** | `remote report [-e E] [-p P] [--pru-id ID] [--json]` | Genera el reporte MD+JSON completo del remoto |
| **Diagnóstico RPC** | `remote doctor [-e E] [-p P] [--json]` | Corre `run_doctor` **dentro** del endpoint remoto (`PASS/WARN/FAIL`) |
| **Diagnóstico RPC** | `remote diag [-e E] [-p P] [--latest] [--collect] [--json]` | Lee último snapshot remoto o fuerza `collect` al instante |
| **Diagnóstico RPC** | `remote diag pull [-e E] [-p P] --out <dir> [--json]` | Descarga paquete `.tar.gz` remoto vía RPC (`base64`+`sha256`) y lo extrae en `<dir>` |
| **Diagnóstico RPC** | `remote probe-target [-e E] [-p P] [--json]` | Sonda TCP + HTTP whitelisted contra el `local_bind`/`health_url` desde el remoto |
| **Diagnóstico RPC** | `remote network [-e E] [--json]` | Devuelve interfaces, rutas, DNS, `ethtool`, `nmcli` y listeners del remoto |
| **Admin (`allow_remote_admin`)** | `remote set-host [-e E] [-p P] --host <H> [--port <PORT>] [--json]` | Actualiza `ssh_host`/`ssh_port` en `tether.toml` remoto |
| **Admin (`+ --yes`)** | `remote set-local-bind [-e E] [-p P] --bind <H:P> [--health-url <U>] --yes [--json]` | Cambia `local_bind` (ej. DNS ↔ IP fija) y `health_url` en remoto |
| **Admin (`+ --yes`)** | `remote set-profile-option [-e E] [-p P] --key <K> --value <V> --yes [--json]` | Cambia clave permitida en `remote_admin_allowlist` (soporta JSON o string) |
| **Admin (`+ --yes`)** | `remote reload-config [-e E] --yes [--json]` | Valida estrictamente nuevo `tether.toml` remoto y reinicia workers atómicamente |
| **Admin (`+ --yes`)** | `remote restart-profile [-e E] [-p P] --yes [--json]` | Reinicia worker del perfil remoto |
| **Admin (`+ --yes`)** | `remote restart-agent [-e E] --yes [--json]` | Recarga config y fuerza reconexión del canal `-R` del agente |
| **Admin (`+ --yes`)** | `remote install-service / uninstall-service [-e E] [-p P] [--agent] [--system] [--force] --yes [--json]` | Instala (con guardia `-32002` + `hint` salvo `--force`) o desinstala servicio en el remoto |
| **Admin (`+ --yes`)** | `remote forget-host-key [-e E] --host <VPS_IP> --yes [--json]` | Elimina entradas antiguas de `known_hosts` del remoto tras reconstruir VPS |
| **Cloud (`allow_remote_destroy`)** | `remote destroy-cloud [-e E] [-p P] --yes [--json]` | Ordena al remoto destruir su instancia cloud |

### 4.4 Cloud Vultr y Sesiones (`tetherctl cloud ...` y `tetherctl session ...`)

- `cloud create -p <p> [--ttl <h>]`: crea VPS, sube pubkey, abre `tunnel_ports`, deshabilita `ssh.socket`, aplica `restrict,port-forwarding,permitlisten` cubriendo `tunnel_ports` + `remote_bind` + `control_port` (`9010`), aplica tags (`owner`, `profile`, `purpose`) y guarda estado `0600`.
- `cloud destroy -p <p> [--yes] [--force]`: detiene túneles (si `--force`) y destruye VPS.
- `cloud recreate -p <p> [--yes]`: destroy + create devolviendo nueva IP.
- `cloud status [-p <p>] [--json]`: lista estado cloud local, costo estimado y TTL restante.
- `cloud adopt -p <p> --instance-id <UUID>`: importa a estado local un VPS creado manualmente en el panel.
- `cloud list [-p <p>] [--json]`: lista instancias en Vultr filtradas por `label_prefix`.
- `cloud reap [--prefix <pref>] [--yes] [--json]`: muestra o destruye instancias huérfanas con ese prefijo sin estado local.
- `cloud watchdog -p <p>`: daemon cada 5 min destruyendo al vencer `cloud_ttl_hours > 0` o `max_cost_usd`.
- `cloud update-dns -p <p>`: actualiza DuckDNS con IP viva del perfil (`TETHER_DUCKDNS_TOKEN`).
- `session start -p <p> [--fresh] [--ttl <h>] [--json]` y `session stop -p <p> [--destroy]`.

---

## 5. Referencia completa de la TUI (`v0.5.0`) — Paneles, 27 comandos de Paleta y Modales

Cuando un agente asista a un operador humano en consola (`tetherctl` o `tetherctl tui`), esta es la especificación exacta de [`src/tui.rs`](../src/tui.rs):

### 5.1 Disposición de pantalla (5 paneles + 2 barras)
1. **Barra superior (izq/der):** nombre/versión, perfil activo, reloj UTC, costo acumulado, TTL restante, estado HTTP (`OK`/`WARN`/`FAIL`) y spinner (`throbber-widgets-tui`) + toast temporal.
2. **Panel `Perfiles` (izq arriba):** `[RUN]`/`[REC]`/`[STP]`, modo `(L/EFIM)` vs `(R/PERS)`.
3. **Panel `Endpoints (Local/Remotos)` (izq abajo):** `Este equipo` + cada endpoint en `[endpoints.*]` con `[OK]`/`[CAIDO]`, PID y HTTP remoto. Seleccionar un endpoint remoto cambia toda la UI al prefijo **`[REMOTO]`** y dirige las teclas de acción a ese equipo vía RPC.
4. **Panel `Instancia Cloud / Costo y TTL` (der arriba):** `instance_id`, IP, región, plan, tags, tarifa/hora, advertencia de cobro y `Gauge` que vira a amarillo al `75%` y rojo al `90%`.
5. **Panel `Túneles SSH` + `Latencia HTTP` (der medio):** tabla con puerto fallback activo + `Sparkline` de los últimos 60 health checks.
6. **Panel `Logs` (abajo):** stream en vivo sanitizado con filtro (`TODOS`/`INFO`/`WARN`/`ERROR`), búsqueda y scroll teclado/ratón.
7. **Barra inferior contextual:** muestra atajos según el foco actual y modo (`[LOCAL]` vs `[REMOTO]`).

### 5.2 Atajos globales y por panel
- **Navegación:** `Tab` / `Shift+Tab` (cambia panel), `↑`/`↓` o `j`/`k` o rueda del ratón, `Enter` (detalle de perfil), `:` o `Ctrl+P` (Paleta de Comandos), `?` (Ayuda), `q` (salir, con confirmación si hay túneles activos).
- **Operación túnel/salud:** `s` (start), `a` (**`attach`** local con spinner 60s), `x` (stop), `S` (sesión completa), `h` (health check), `r` (refrescar).
- **Diagnóstico y remediación:** `D` (`doctor` Local/Remoto), `g` (**visor `diag` de 4 pestañas** Local/Remoto), `E` (**editor modal de remediación remota**), `L` (logs remotos o foco Logs), `I` (**Asistente de Servicios** con vista previa `--dry-run`).
- **Config, Cloud, Reporte y Pánico:** `n` (wizard nuevo perfil), `e` (editar perfil local), `c` (crear/recrear cloud), `d` (destruir cloud — doble confirmación en Remoto), `u` (DuckDNS), `R` (visor de reporte; dentro: `y`/`c` copiar, `w` guardar `.md`+`.json`), `l`/`/`/`Ctrl+L` (filtro/búsqueda/limpiar logs), `P` (Botón de Pánico).

### 5.3 Todos los 27 comandos exactos de la Paleta (`:` / `Ctrl+P`)
`start` (`s`), `attach` (`a`), `stop` (`x`), `session-start` (`S`), `health` (`h`), `doctor` (`D`), `diag` (`g`), `diag-export` (`-`), `remote-probe` (`-`), `remote-network` (`-`), `remote-edit` (`E`), `remote-reload` (`-`), `remote-restart` (`-`), `remote-restart-agent` (`-`), `service-manager` (`I`), `cloud-create` (`c`), `cloud-destroy` (`d`), `cloud-reap` (`-`), `cloud-dns` (`u`), `remote-logs` (`L`), `report` (`R`), `new-profile` (`n`), `edit-profile` (`e`), `clean` (`-`), `panic` (`P`), `refresh` (`r`), `help` (`?`).

### 5.4 Flujo de modales interactivos clave (`v0.4.0`)
- **`DiagViewer` (`g`):** 4 pestañas navegables con `1-4` o `Tab`/`Shift+Tab`: `[1] Checks` (PASS/WARN/FAIL + SHA-256), `[2] Red & DNS` (`links`, `addrs`, `routes`, `resolv_conf`, `ethtool`, `nmcli`, `dhcp_hints`, `listeners`), `[3] Servicios & Logs` (`agent_state`, `profile_state`, `systemctl`/`schtasks`, `journal`, `logs_tail`), `[4] Acciones sugeridas` (acciones + árbol de 3 niveles). Teclas internas: `e` exporta `.tar.gz` local o ejecuta `diag pull` remoto; `y` copia la pestaña; `j`/`k`/`PgUp`/`PgDn` scroll; `Esc`/`q` cierra.
- **`RemoteAdminEditor` (`E`):** 5 campos (`Perfil remoto`, `local_bind`, `health_url`, `tunnel_ports`, `forget_host_key`). Al pulsar `Enter`, valida formato y abre `ConfirmRemoteAdminBatch` mostrando exactamente qué RPCs (`set_local_bind`, `set_profile_option`, `reload_config`, `forget_host_key`) va a enviar con `confirmed: true` y auditoría en `state/audit.log`.
- **`ServiceWizard` (`I`):** muestra la definición exacta (`render_service_definition`: unidad `systemd` o XML Task Scheduler) equivalente a `--dry-run`. Teclas: `t` rota `Túnel (up)` → `Agente (agent)` → `Cloud Watchdog`; `m` alterna `Sistema (--system)` ↔ `Usuario`; `i`/`Enter` instala (local o RPC `install_service`); `u` desinstala (local o RPC `uninstall_service`).

---

## 6. Protocolo JSON-RPC 2.0 (`agent` ↔ `remote`) y contratos en disco (`0600`)

- **Transporte y framing ([`src/rpc.rs`](../src/rpc.rs)):** TCP loopback (`agent` abre `-R 127.0.0.1:<control_port>:127.0.0.1:<listen>` en el VPS; `remote` abre `-L` al mismo puerto), objetos JSON delimitados por `\n`, máximo `4 MiB` (`MAX_RPC_LINE_BYTES`).
- **Autenticación y límites ([`src/agent.rs`](../src/agent.rs)):**
  - Primer mensaje obligatorio: `hello` con `{"protocol_version":"1.0","token":"<SECRET>"}` (comparación constante).
  - Errores: `-32001` no autorizado; `-32002` prohibido (`allow_remote_admin = false`, `allow_remote_destroy = false`, falta `confirmed: true`, clave fuera de `remote_admin_allowlist`, o rate limit `> 10 acciones/min`); `-32601` método desconocido; `-32602` parámetros/TOML inválido.
  - Métodos soportados: `hello`, `status`, `start`, `stop`, `health`, `logs`, `report`, `doctor`, `diag`, `diag_pull`, `probe_target`, `network`, `set_host`, `reload_config`, `set_local_bind`, `set_profile_option`, `restart_profile`, `restart_agent`, `install_service`, `uninstall_service`, `forget_host_key`, `destroy_cloud`.
- **Contratos en disco (`TETHER_STATE_DIR` o datos locales del SO, escritura atómica `.tmp` + `rename`, permisos `0600`):**
  - `state/agent.json`: `{ name, listen, control_port, ssh_host, connected, pid, last_error, updated_at }`
  - `state/<perfil>.json`: estado completo, `active_tunnel_port`, `control_channel_connected`, `remote_endpoint_name`, `latency_history` (últimos 60), `restart_count`, `session_started_at`, `session_ended_at`
  - `state/diag/<perfil>-<UTC>.json` & `<perfil>-latest.json`: `timestamp`, `profile`, `mode`, `reason`, `tetherctl_version`, `config_sha256`, `host`, `checks`, `network`, `services`, `logs_tail`, `suggested_actions`, `summary_sha256`, `snapshot_sha256`
  - `state/audit.log` (`2 MiB × 3`): líneas JSON `{ timestamp, agent, action, endpoint_peer, params_sanitized, ok, detail }`
  - `logs/tetherctl.log`: rotación `5 MiB × 3`

---

## 7. Playbooks completos de todos los casos y laboratorios

### Caso 0 — Preparación del VPS Relay (manual y `cloud create`)

#### A) VPS ya existente (Ubuntu 24.04/26.04 o Debian, como `root`)
```bash
cat <<'EOF' > /etc/ssh/sshd_config.d/99-tether.conf
Port 22
Port 443
Port <SSH_PORT>
AllowTcpForwarding yes
GatewayPorts no
PermitRootLogin prohibit-password
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
ClientAliveInterval 15
ClientAliveCountMax 3
EOF

systemctl disable --now ssh.socket || true
systemctl enable --now ssh.service
sshd -t
sshd -T | grep -iE 'clientalive|allowtcpforwarding'   # obligatorio: clientaliveinterval 15 (nunca 0)
ufw allow <SSH_PORT>/tcp && ufw allow 443/tcp && ufw reload
systemctl restart ssh || systemctl restart sshd
ss -tlnp | grep sshd
```
*(Si quieres gestionar su destrucción por API al terminar: `tetherctl cloud adopt -p <p> --instance-id <UUID>` → al final `tetherctl cloud destroy -p <p> --yes --force`.)*

#### B) VPS aprovisionado con `tetherctl cloud create`
`cloud-init` deshabilita `ssh.socket`, habilita `tunnel_ports` en `sshd` y `ufw`, y configura `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` cubriendo **`tunnel_ports`**, **`remote_bind`** y **`control_port`** (`9010`).

---

### Casos 1 a 4 — Matriz completa 2×2 (Linux/Windows Interno ↔ Externo)

#### Config base común en el Endpoint Interno (ajusta rutas de llave según SO)
- En **Linux**: `identity_file = "/etc/tetherctl/keys/id_ed25519"`, `known_hosts_file = "/etc/tetherctl/known_hosts"`.
- En **Windows**: `identity_file = "C:\\tetherctl\\keys\\id_ed25519"`, `known_hosts_file = "C:\\tetherctl\\known_hosts"`.

```toml
[agent]
listen = "127.0.0.1:<CONTROL_PORT>"
control_port = <CONTROL_PORT>
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
ssh_user = "root"
identity_file = "<ABS_KEY_PATH>"
known_hosts_file = "<ABS_KNOWN_HOSTS_PATH>"
profiles = ["target-rev"]
allow_remote_destroy = false
allow_remote_admin = true
audit_log = true
name = "endpoint-interno"

[profiles.target-rev]
mode = "reverse"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
tunnel_ports = [8080, 443, 22]
ssh_user = "root"
identity_file = "<ABS_KEY_PATH>"
known_hosts_file = "<ABS_KNOWN_HOSTS_PATH>"
local_bind = "<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>"
remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
```

#### Config base común en el Equipo Externo (Linux o Windows)
```toml
[endpoints.endpoint-interno]
vps_host = "<VPS_IP>"
vps_port = <SSH_PORT>
vps_user = "root"
identity_file = "<KEY_PATH>"
known_hosts_file = "<KNOWN_HOSTS_PATH>"
control_port = <CONTROL_PORT>
token_env = "TETHER_AGENT_TOKEN"

[profiles.salto-local]
mode = "local"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
ssh_user = "root"
identity_file = "<KEY_PATH>"
known_hosts_file = "<KNOWN_HOSTS_PATH>"
local_bind = "127.0.0.1:<LOCAL_BIND_PORT>"
remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
health_url = "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
remote_agent = "endpoint-interno"
```

#### Pasos específicos por combinación
- **Caso 1 (Linux → Linux):**
  - Interno: `install.sh --system --yes` → llaves en `/etc/tetherctl/keys/` → `doctor --profile target-rev` → `install-service --agent --system` (solo `--agent`; ya supervisa `target-rev` por `[agent].profiles`) → drop-in `Environment="TETHER_AGENT_TOKEN=<TOKEN>"` en `tetherctl-agent.service.d/override.conf` (`0600`).
  - Externo: `export TETHER_AGENT_TOKEN="<TOKEN>"` → `remote --endpoint endpoint-interno status --json` → `attach -p salto-local --wait --timeout 120` → `curl -i http://127.0.0.1:<LOCAL_BIND_PORT>/...` → `report -p salto-local --pru-id PRU-001`.
- **Caso 2 (Windows → Linux):**
  - Interno Windows (PowerShell Admin): `install.ps1 -System` → `Unblock-File` + `Add-MpPreference` → `icacls` sobre llave `C:\tetherctl\keys\id_ed25519` (`SYSTEM:(R)` + usuario) → `setx /M TETHER_AGENT_TOKEN` y `setx /M TETHER_CONFIG` → `C:\tetherctl\tetherctl.exe doctor -p target-rev` → `install-service --agent --system` (Scheduled Task `BootTrigger` + `S4U` sin sesión abierta; **no** duplicar `--profile target-rev` si ya está en `[agent].profiles`).
  - Externo Linux: idéntico al Caso 1.
- **Caso 3 (Windows → Windows):**
  - Interno Windows: idéntico al Caso 2.
  - Externo Windows (PowerShell / Windows Terminal): `install.ps1` → `setx TETHER_AGENT_TOKEN "<TOKEN>"` + `$env:TETHER_AGENT_TOKEN = "<TOKEN>"` → `tetherctl.exe doctor -p salto-local` → `tetherctl.exe remote status --json` → `tetherctl.exe attach -p salto-local --wait --timeout 120` → `curl.exe -i http://127.0.0.1:<LOCAL_BIND_PORT>/...`.
- **Caso 4 (Linux → Windows):**
  - Interno Linux: idéntico al Caso 1.
  - Externo Windows: idéntico al Caso 3.
- **Patrón multi-cliente (`1 Interno → N Externos`, aislamiento Admin vs Solo Web):**
  - El agente (`:9010`) y el reverse tunnel (`:9000`) admiten múltiples clientes concurrentes sobre el mismo VPS.
  - **Admin:** usa `setup-controller` normal + `TETHER_AGENT_TOKEN` + llave en VPS con `restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>",permitopen="127.0.0.1:<CONTROL_PORT>"`.
  - **Invitado Solo Web:** usa `setup-controller --web-only` (sin `TETHER_AGENT_TOKEN` ni `[endpoints.*]`) + llave propia en VPS con `restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>"`. Para revocar a un invitado basta eliminar su línea en `/root/.ssh/authorized_keys`.
  - **Multi-sede en el mismo VPS:** usa `remote_bind`/`control_port` distintos por sede (ej. `9000/9010`, `9001/9011`) y `token_env` diferenciados (`TETHER_AGENT_TOKEN_<SEDE>`).
  - **Despliegues a ciegas (`v0.5.1`):** `[agent].tunnel_ports` (ej. `[443, 8080, 22]`) da fallback también al canal de control y `ExecStartPre=-` nunca bloquea el arranque si falta `nc` o red (asegurando `[diag]` offline).

---

### Caso 5 (`PRU-005`) — Endpoint Linux preconfigurado en sede remota por Ethernet

#### Fase 1 — Preparación previa del Linux antes de entregarlo físicamente
```bash
# 1. BIOS: Restore on AC Power Loss = Power On (opcional Wake-on-LAN).
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
sudo timedatectl set-ntp true

# 2. Instalar binario + generar llaves + pre-poblar known_hosts:
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes
sudo mkdir -p /etc/tetherctl/keys && sudo chmod 700 /etc/tetherctl/keys
sudo ssh-keygen -t ed25519 -f /etc/tetherctl/keys/id_ed25519 -N "" -C "tetherctl-sede-remota"
sudo chmod 600 /etc/tetherctl/keys/id_ed25519
sudo ssh-keyscan -p <SSH_PORT> -H <VPS_IP> | sudo tee -a /etc/tetherctl/known_hosts
sudo chmod 644 /etc/tetherctl/known_hosts
# Copiar /etc/tetherctl/keys/id_ed25519.pub a /root/.ssh/authorized_keys del VPS.
```

Escribir `/etc/tetherctl/tether.toml` (`chmod 600`): igual al bloque `[agent]` + `[profiles]` anterior con `profiles = ["lab-remote-linux"]`, `name = "sede-remota"`, más `[diag]` (`enabled = true`, `on_fail = true`, `max_snapshots = 5`, `interval_secs = 60`, `include_system_info = true`, `max_snapshot_bytes = 262144`). Puede usar IP fija (`local_bind = "<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>"`) o hostname DNS interno (`local_bind = "<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>"`).

Validar offline e instalar servicios persistentes:
```bash
sudo chmod 600 /etc/tetherctl/tether.toml
sudo tetherctl --config /etc/tetherctl/tether.toml doctor --profile lab-remote-linux --skip-network --json
sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual

sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system --dry-run
sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
# No duplicar `--profile lab-remote-linux` si ya figura en `[agent].profiles`.

sudo mkdir -p /etc/systemd/system/tetherctl-agent.service.d
printf '[Service]\nEnvironment="TETHER_AGENT_TOKEN=<TOKEN>"\n' | sudo tee /etc/systemd/system/tetherctl-agent.service.d/override.conf >/dev/null
sudo chmod 600 /etc/systemd/system/tetherctl-agent.service.d/override.conf
sudo systemctl daemon-reload && sudo systemctl restart tetherctl-agent.service
```
*(Alternativa estándar FHS `v0.5.2`: `sudo tetherctl --config /tmp/tether.toml setup --standard-paths --service-name tetherctl-lab1 --token-file /tmp/tok --key-from /tmp/id_ed25519 --system --yes` → instala en `/var/lib/tetherctl-lab1/` (`0700`/`0600`) con `TETHER_AGENT_TOKEN_FILE`, defaults `15s`/`60s`/`[443, 8080, 22]` (watchdog TCP fijo a `20s`) y luego valida los 12 checks pre-despliegue ejecutando `sudo scripts/validate_deployment.sh --service-name tetherctl-lab1 --json` antes de enviar el equipo. Limite técnico: el tráfico en el cable sigue siendo SSH `russh`; `--standard-paths` no ofusca protocolo ni sustituye controles NAC/802.1X/EDR.)*
*(Si se usa unidad sin `--system`: `sudo loginctl enable-linger <usuario>`. No hace falta `--watchdog` cuando `cloud_ttl_hours = 0`.)*

#### Fase 2 — Comportamiento al conectar Ethernet en la sede y verificación externa
- Arranque automático: `network-online.target` espera DHCP → `ExecStartPre` verifica `<VPS_IP>:<SSH_PORT>` → `agent` levanta `-R <CONTROL_PORT>` → `lab-remote-linux` levanta `-R <REMOTE_BIND_PORT>` → watchdog/health cada `20s`. Si falla en arranque o tras `max_failures` reintentos, `diag` guarda snapshot sin frenar los reintentos (`3..30s` ±20% jitter).
- Operación desde el externo:
  ```bash
  export TETHER_AGENT_TOKEN="<TOKEN>"
  tetherctl remote --endpoint sede-remota status --json
  tetherctl remote --endpoint sede-remota doctor --profile lab-remote-linux --json
  tetherctl remote --endpoint sede-remota probe-target --profile lab-remote-linux --json
  tetherctl remote --endpoint sede-remota network --json
  tetherctl attach --profile lab-http --wait --timeout 120
  tetherctl health --profile lab-http --json
  tetherctl remote --endpoint sede-remota report --profile lab-remote-linux --pru-id PRU-005 --json
  tetherctl report --profile lab-http --pru-id PRU-005 --out report-PRU-005.md --json report-PRU-005.json
  ```

---

### Árbol de diagnóstico en 3 niveles, remediaciones y Salvavidas USB offline

1. **Nivel 1 — Canal de control vivo (`remote doctor` responde):**
   - `dns_internal` FAIL (`NXDOMAIN`) pero IP fija responde → `remote set-local-bind -p lab-remote-linux --bind <INTERNAL_TARGET_IP>:80 --yes` + `remote reload-config --yes`.
   - IP fija falla pero DNS interno resuelve → `remote set-local-bind -p lab-remote-linux --bind <INTERNAL_HOSTNAME>:80 --yes` + `remote reload-config --yes`.
   - Puerto SSH al VPS bloqueado → `remote set-profile-option -p lab-remote-linux --key tunnel_ports --value '[8080,443,22]' --yes` + `remote reload-config --yes`.
   - `known_hosts` con `KeyChanged` (tras reconstrucción autorizada) → `remote forget-host-key --host <VPS_IP> --yes`.
   - Bind ocupado → `remote restart-profile -p lab-remote-linux --yes`.
   - Servicio caído/token faltante → `remote restart-agent --yes` / `remote install-service ... --yes`.
2. **Nivel 2 — Canal caído, VPS alcanzable:** en el VPS ejecutar `ss -tlnp | grep <CONTROL_PORT>` para confirmar si el agente interno logró salir.
3. **Nivel 3 — Sin canal ni salida (Salvavidas físico USB al recuperar el equipo):**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml diag show --profile lab-remote-linux --latest --json
   sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual
   sudo tetherctl --config /etc/tetherctl/tether.toml diag export --profile lab-remote-linux --out /media/usb/diag-lab-remote-linux.tar.gz
   # En equipo de análisis:
   tetherctl diag import --in /media/usb/diag-lab-remote-linux.tar.gz --json
   ```
   Checklist de los **primeros 5 minutos** tras recuperar el Linux: revisar `link` + `dhcp` (cable/VLAN/802.1X), `dns_internal` + `target_tcp`, `vps_ssh_port` + `known_hosts`, `control_channel` + `logs/tetherctl.log`, y registrar en `registro_pruebas.md` si se usó Nivel 1, 2 o 3.

---

### Desmontaje limpio completo

1. **Desde externo:** `tetherctl remote --endpoint sede-remota stop --profile lab-remote-linux` (y opcionalmente `uninstall-service --yes` si `allow_remote_admin = true`); detener `attach` local.
2. **En endpoint entregado:**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --agent --system
   # Si además existía un servicio suelto de perfil:
   # sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --profile lab-remote-linux --system
   sudo tetherctl clean --all --yes
   sudo tetherctl diag clear --all --yes
   ```
3. **En VPS y secretos:** eliminar llave pública de `/root/.ssh/authorized_keys`, borrar drop-in `override.conf`, rotar `TETHER_AGENT_TOKEN` y destruir VPS efímero (`cloud destroy --yes --force` o panel).

---

### Troubleshooting exhaustivo por síntoma

| Check / Síntoma | Causa | Acción recomendada |
| --- | --- | --- |
| `link` DOWN / sin DHCP | Cable o puerto Ethernet sin enlace | Revisar `diag.network.links`/`ethtool`; requiere atención física |
| `link` UP, `vps_ssh_port` y `target_tcp` timeout | 802.1X o VLAN de invitados | Revisar `diag.network.nmcli`/`dhcp_hints`; autorizar puerto en switch |
| `dns_internal` FAIL | Split-horizon no resuelve en ese segmento | `remote set-local-bind` a `<INTERNAL_TARGET_IP>:80` + `reload-config` |
| `sshd` solo en `22` en Ubuntu 24/26 | `ssh.socket` activo | `systemctl disable --now ssh.socket && systemctl enable --now ssh.service` |
| Agente rechazado `-R 9010` | Falta `permitlisten` para `control_port` | Añadir `permitlisten="127.0.0.1:9010"` en `authorized_keys` del VPS |
| `KeyChanged` en `known_hosts` | VPS recreado con misma IP | Verificar huella y `remote forget-host-key --host <VPS_IP> --yes` |
| `Permission denied` o `~` en `SYSTEM`/`S4U` | Permisos abiertos o expansión `~` en perfil sistema | Usar rutas absolutas (`/etc/tetherctl/...` o `C:\tetherctl\...`), `chmod 600` / `icacls` |
| `ExecStartPre` falla en `systemd` | En `< 0.5.1`, falta `nc` o puerto único bloquea `agent` | En `v0.5.1+`, `ExecStartPre=-` es multi-puerto y no bloqueante (`[diag]` siempre corre); en `< 0.5.1`, instalar `netcat-openbsd` o añadir `ExecStartPre=` en drop-in |
| `Timeout esperando handshake del agente` / `tcpip-forward rechazado` tras cambio Ethernet ↔ Wi-Fi | `ClientAliveInterval 0` en VPS mantuvo sesiones `sshd-session` zombis reteniendo `:9000`/`:9010` | En el VPS: añadir `ClientAliveInterval 15`, `ClientAliveCountMax 3` y `TCPKeepAlive yes`, validar `sshd -t && systemctl reload ssh`, y terminar solo los `sshd-session` zombis que retenían `ss -tlnp \| grep -E ':(9000\|9010)'` |

---

### Apéndice del laboratorio (`PRU-005`, datos reales de referencia)

> **Advertencia:** valores concretos de prueba autorizada. Sustituir por marcadores en repositorios públicos.

| Parámetro | Valor (`PRU-005`) | Notas |
| --- | --- | --- |
| **VPS Relay** | `149.28.100.218` | Ubuntu 26.04 LTS, `sshd` en `22` y `8080`, `ufw allow 8080/tcp` |
| **Portal interno objetivo** | `http://172.31.75.151/visionweb/login.php` (`:80`) | HTTP sin TLS (`:443` rechazado internamente); `HTTP/1.1 200 OK`, `Server: Apache/2.2.26 (Unix)`, `X-Powered-By: PHP/5.1.6` |
| **Hostname interno** | `eliseo.defensoria.gov.co` → `172.31.75.151` | DNS split-horizon interno |
| **Perímetro público** | `170.246.113.163/26` | `:80` y `:443` en timeout desde internet; no es ruta de acceso |
| **Puertos `tetherctl`** | `ssh_port = 8080`, `remote_bind = 127.0.0.1:9000`, `control_port = 9010`, externo `local_bind = 127.0.0.1:8080` | Equivalente a `-R 127.0.0.1:9000:172.31.75.151:80` + `-R 127.0.0.1:9010:127.0.0.1:9010` + `-L 8080:127.0.0.1:9000` |
| **Modo de vida** | `cloud_ttl_hours = 0`, `auto_destroy_on_stop = false` | Persistente; VPS manual adoptable con `cloud adopt` |

<details>
<summary>TOML completos de referencia para PRU-005 (Linux Interno + Fedora Externo)</summary>

```toml
# /etc/tetherctl/tether.toml (Endpoint Linux interno)
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "149.28.100.218"
ssh_port = 8080
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
profiles = ["lab-remote-linux"]
allow_remote_destroy = false
allow_remote_admin = true
audit_log = true
name = "sede-remota"

[diag]
enabled = true
on_fail = true
max_snapshots = 5
interval_secs = 60
include_system_info = true
max_snapshot_bytes = 262144

[profiles.lab-remote-linux]
mode = "reverse"
ssh_host = "149.28.100.218"
ssh_port = 8080
tunnel_ports = [8080, 443, 22]
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
local_bind = "172.31.75.151:80"         # o "eliseo.defensoria.gov.co:80"
remote_bind = "127.0.0.1:9000"
health_url = "http://172.31.75.151/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
```

```toml
# tether.toml (Equipo Externo Fedora)
[endpoints.sede-remota]
vps_host = "149.28.100.218"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[profiles.lab-http]
mode = "local"
ssh_host = "149.28.100.218"
ssh_port = 8080
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
remote_agent = "sede-remota"
```
</details>

---

## 8. Arquitectura de módulos (`src/`) e invariantes no negociables

```text
src/
├── main.rs        # Entrypoint CLI, arranque zero-config en TUI, logger rotativo y despacho
├── cli.rs         # Subcomandos clap (derive) y ayudas --help
├── config.rs      # Esquema TOML estricto (#[serde(deny_unknown_fields)]) y validación
├── rpc.rs         # Framing JSON-RPC 2.0 (4 MiB máx) y comparación constante de token
├── agent.rs       # Daemon agent, canal -R, remediación RPC con rate limit 10/min y audit.log
├── remote.rs      # Cliente remote vía SSH -L y JSON-RPC
├── diag.rs        # Recolector offline Linux/Windows state/diag/, exportación tar.gz/zip y SHA-256
├── cloud.rs       # Trait Provider + VultrProvider, cloud-init endurecido, tags, max_cost_usd, reap, DuckDNS
├── ssh.rs         # russh (-N únicamente), ssh-agent, jitter, ProxyCommand y fallback de tunnel_ports
├── supervisor.rs  # Watchdog anti-zombi, backoff ±20%, attach, wait_for_remote_bind, doctor y clean
├── health.rs      # Sonda HTTP/TCP sin cuerpo ni cookies + sanitización URLs/textos
├── report.rs      # Generador Markdown/JSON + SHA-256 + fila registro_pruebas.md
├── service.rs     # render_service_definition(), systemd (ExecStartPre) y Windows Task Scheduler XML S4U
└── tui.rs         # Interfaz ratatui completa (Paleta 27 cmds, DiagViewer, RemoteAdminEditor, ServiceWizard)
```

- **Invariantes permanentes:** SSH solo `-N` (jamás shell ni exec), solo llave/`ssh-agent` y tokens en env/keyring, `#[serde(deny_unknown_fields)]`, `authorized_keys` cloud con `restrict,port-forwarding,permitlisten`, health/`probe_target` sin cuerpo ni cookies (`Server`/`X-Powered-By`/`Content-Type`), escritura atómica `0600`, logs `5 MiB × 3` y `audit.log` `2 MiB × 3`.

---

**Anterior:** [← Capítulo 8: Troubleshooting y FAQ](08-troubleshooting-y-faq.md) | **Portada:** [README.md →](../README.md)
