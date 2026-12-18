# Capítulo 9 — Manual Maestro para Agentes de IA y Automatización (`tetherctl v0.5.6`)

> **Propósito:** documento técnico autocontenido, determinista e inequívoco para que cualquier **agente de IA**, orquestador o ingeniero de operaciones pueda **instalar, preconfigurar, operar, diagnosticar, remediar, asistir en TUI, validar, auditar y desmontar** `tetherctl` en **Linux (`x86_64`)** y **Windows (`x86_64`)** — así como mantener su código fuente cumpliendo CI estricta — sin necesidad de inspeccionar `src/`.
>
> **Regla obligatoria de repositorio:** antes de editar cualquier código o documentación en `tether-ctl`, lee [`../AGENTS.md`](../AGENTS.md) y [`../MEMORY.md`](../MEMORY.md).

---

## Tabla de contenidos

1. [Reglas operativas obligatorias, matriz de procesos, secretos y códigos de salida](#1-reglas-operativas-obligatorias-matriz-de-procesos-secretos-y-códigos-de-salida)
2. [Instalación exhaustiva (`v0.5.2`) y estándares FHS/ProgramData (`setup --standard-paths`)](#2-instalación-exhaustiva-v052-y-estándares-fhsprogramdata-setup---standard-paths)
3. [Esquema completo de `tether.toml` (`deny_unknown_fields`), variables `TETHER_*` y precedencia](#3-esquema-completo-de-tethertoml-deny_unknown_fields-variables-tether_-y-precedencia)
4. [Catálogo completo de comandos CLI y contratos exactos `--json`](#4-catálogo-completo-de-comandos-cli-y-contratos-exactos---json)
5. [Referencia completa de la TUI (`v0.5.6`) — Paneles, 27 comandos de Paleta y Modales](#5-referencia-completa-de-la-tui-v056--paneles-27-comandos-de-paleta-y-modales)
6. [Protocolo JSON-RPC 2.0 completo (22 métodos) y contratos en disco (`0600`)](#6-protocolo-json-rpc-20-completo-22-métodos-y-contratos-en-disco-0600)
7. [Playbooks completos de laboratorio, despliegue a ciegas, `1 Interno -> N Externos` y troubleshooting](#7-playbooks-completos-de-laboratorio-despliegue-a-ciegas-1-interno---n-externos-y-troubleshooting)
8. [Arquitectura de módulos (`src/` y `scripts/`), invariantes de seguridad y guía para agentes desarrolladores](#8-arquitectura-de-módulos-src-y-scripts-invariantes-de-seguridad-y-guía-para-agentes-desarrolladores)

---

## 1. Reglas operativas obligatorias, matriz de procesos, secretos y códigos de salida

### 1.1 Reglas de oro para ejecución autónoma por agentes

1. **Nunca lances `tetherctl` sin subcomando en pipelines o shells sin TTY** (o pasa `--no-tui`): sin subcomando abre la interfaz interactiva `ratatui` a pantalla completa (`alternate screen`).
2. **Usa `--json` siempre que exista** (`status`, `health`, `doctor`, `diag collect|show|export|import`, `cloud status|list|reap`, `session start`, `setup`, `setup-controller`, `install-service --dry-run`, `update`, `scripts/validate_deployment.sh`, y los 22 subcomandos `remote *`) para evitar parsing frágil de tablas humanas.
3. **Pasa `--yes` (y `--force` solo cuando corresponda) en acciones destructivas o administrativas:**
   - **Local:** `setup --system --yes`, `install-service --system --yes`, `cloud destroy --yes [--force]`, `cloud recreate --yes`, `cloud reap --yes`, `clean --yes`, `diag clear --yes`.
   - **Remoto (`[agent].allow_remote_admin = true`):** `reload-config`, `set-local-bind`, `set-profile-option`, `restart-profile`, `restart-agent`, `install-service`, `uninstall-service`, `forget-host-key`, `remote update` (cuando `!check`) requieren **`--yes`** (`confirmed: true`); sin él el agente responde JSON-RPC `-32002` (`ERR_FORBIDDEN`).
4. **Preflight con `--dry-run` antes de tocar servicios OS:** ejecuta `install-service ... --dry-run` (resumen en 1 línea) o `--dry-run --print-xml` (unidad `systemd` / XML completo de Windows Task Scheduler) para validar rutas absolutas antes de instalar.
5. **Validación offline pre-envío con `--skip-network`:** en equipos preconfigurados que aún no están en la red final del sitio destino, usa `doctor --profile <p> --skip-network --json` (alias `--offline`). Valida `config`, `identity_file`, `agent_token_file` (si existe `agent.token` o `TETHER_AGENT_TOKEN_FILE`) y presencia local de `known_hosts` sin exigir red.
6. **Prohibido duplicar supervisores `--agent` + `--profile <p>`:** `tetherctl agent` arranca y supervisa automáticamente todo perfil incluido en `[agent].profiles`. Instalar además `install-service --profile <p>` provoca colisión de puertos `remote_bind` y sobrescritura de `state/<p>.json`. Desde `v0.5.0`, `install-service --profile <p>` bloquea esa colisión con código `-32002` + `hint: "install-service --agent --system"` (salvo `--force`), `setup` instala automáticamente solo `--agent` y limpia servicios redundantes, y `run_supervisor` protege cada perfil con `state/<p>.lock`.
7. **Prefiere `setup` / `setup-controller` sobre comandos manuales dispersos:**
   - Endpoint interno estándar FHS/ACL (`v0.5.2`): `tetherctl --config <src.toml> setup --standard-paths --service-name <N> --token-file <f> --key-from <k> --system --yes`
   - Controlador externo (`v0.5.2`): `tetherctl setup-controller --endpoint <E> --vps <VPS_IP>:<PORT> --identity <k> [--web-only] [--install-service] [--system]`
8. **Para persistencia en el controlador externo, usa `--install-service` (NO `tmux` ni `nohup`):** `attach` corre en primer plano y muere si se cierra la terminal. Cuando el usuario necesite que el salto local `-L` sobreviva a **cerrar terminales, suspensión/despertar y reinicios**, instala el perfil del controlador con `setup-controller --install-service` o `install-service --profile <e>-local` (en Linux activa automáticamente `loginctl enable-linger $USER` cuando es servicio de usuario; su `run_supervisor` detecta saltos de reloj tras suspensión y reconecta solo con el watchdog TCP de 20s).
9. **Verifica keepalives del `sshd` del VPS en despliegues manuales:** si el VPS no se creó con `tetherctl cloud create`, exige `ClientAliveInterval 15` y `ClientAliveCountMax 3` (confirmar con `sshd -T | grep -i clientalive`). Con `ClientAliveInterval 0`, cualquier cambio Ethernet ↔ Wi-Fi o microcorte ISP deja sesiones `sshd-session` zombis reteniendo `127.0.0.1:<REMOTE_BIND_PORT>` y `<CONTROL_PORT>` en el VPS y bloqueando reconexiones (`ExitOnForwardFailure`).
10. **Precedencia y almacenamiento de secretos (no negociable):** jamás escribas tokens, contraseñas ni API keys en `tether.toml`, flags `--token` cuando haya `--token-file`, logs ni reportes. Orden estricto de resolución de token del agente: **`TETHER_AGENT_TOKEN`** (o `token_env` configurado) > **`TETHER_AGENT_TOKEN_FILE`** (o `{token_env}_FILE`) > **keyring del SO** (`servicio="tetherctl"`).
11. **Reglas de shells en Windows PowerShell:** cuando el usuario ya esté dentro de `PS C:\...>`, **NUNCA** emitas `powershell -Command "$var = ...; & $var ..."` con comillas dobles externas (el PowerShell padre expande `$var` a vacío antes de invocar al hijo). Usa rutas directas sin variables (`"$env:TEMP\install-tetherctl.ps1"`) o comillas simples `'...'` alrededor de `-Command`. Y en CMD **nunca** uses `setx PATH "%PATH%;..."` (trunca a 1024 caracteres y mezcla ámbitos).
12. **Privacidad en documentación y artefactos versionados:** usa siempre marcadores (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<TOKEN>`, `<SSH_PORT>`) en configuraciones compartidas y ejemplos generales; datos concretos de laboratorio van únicamente en la subsección Apéndice explícito.

### 1.2 Matriz exacta de procesos y comportamiento ante eventos

En toda topología `tetherctl` estándar intervienen **dos procesos independientes** (uno en el endpoint interno y otro en el equipo controlador externo) enlazados a través del `sshd` del VPS relay:

```text
[Endpoint Interno] ──(-R control_port + -R remote_bind)──> [VPS Relay loopback] <──(-L local_bind)── [Controlador Externo]
  tetherctl agent                                             127.0.0.1:9010                          tetherctl attach (terminal)
  + worker reverse                                            127.0.0.1:9000                          O install-service / up (servicio OS)
```

| Evento | Endpoint Interno (`agent` como servicio OS) | VPS Relay (`sshd` con `ClientAliveInterval 15`) | Controlador Externo con `attach` (primer plano) | Controlador Externo con `install-service` / `--install-service` |
| --- | --- | --- | --- | --- |
| **Cerrar terminal / salir de la TUI (`q`)** | **Sobrevive** (`systemd` o Task Scheduler `S4U`). | Sin impacto. | **Muere el `-L` local** (el `-R` del interno en el VPS sigue vivo). | **Sobrevive** (`systemd --user` + linger, `--system` o Task Scheduler). |
| **Suspensión y despertar del equipo** | Cae mientras duerme; al despertar el watchdog TCP (20s) + detección de salto de reloj relanzan `-R` automáticamente. | Sin impacto; `ClientAliveInterval 15` limpia la sesión vieja en `<= 45s`. | Si la suspensión dura > 45s el TCP muere y el `attach` reconecta si sigue vivo, pero muere si cerró terminal. | **Sobrevive y reconecta solo** al despertar (salto de reloj + watchdog 20s + backoff `3..30s` ±20% jitter). |
| **Cambio de interfaz Ethernet ↔ Wi-Fi o corte de red** | Handshake (20s) / `tcpip_forward` (15s) abortan cuelgues; reconecta con backoff al volver la red. | Con `ClientAliveInterval 15`, libera `:9000`/`:9010` en `<= 45s` evitando colisión. | Watchdog reconecta automáticamente tras volver el `-R 9000`. | Watchdog reconecta automáticamente tras volver el `-R 9000`. |
| **Reinicio completo del equipo** | **Arranca solo** antes de login (`BootTrigger`/`S4U` o `multi-user.target` + `ExecStartPre=-`). | Si reinicia el VPS, `agent` y perfil reintentan con backoff hasta que `sshd` vuelva. | **No vuelve solo**; requiere reabrir terminal y correr `attach`. | **Arranca solo** (`systemd --user` con `Linger=yes`, `--system`, o Task Scheduler). |

### 1.3 Códigos de salida (`ExitCode`)

| Código | Significado exacto |
| --- | --- |
| **`0`** | Ejecución exitosa. En `doctor`, ningún check dio `FAIL` (`PASS` y `WARN` retornan `0`). En `diag collect`, **siempre retorna `0`** incluso sin red/DNS/VPS (persiste el diagnóstico offline sin abortar). En `run_supervisor`, si el lockfile `state/<p>.lock` detecta otro supervisor vivo, sale limpio con `0`. En `scripts/validate_deployment.sh`, los 12 checks pasaron (`overall: "PASS"`). |
| **`1`** | Error de sintaxis/esquema TOML (`deny_unknown_fields`), archivo/perfil inexistente, error de red/SSH/API Vultr, rechazo de token (`-32001`), acción bloqueada/conflicto de servicio duplicado (`-32002`), verificación SHA-256 fallida en `diag import`, `doctor` con >= 1 `FAIL`, o `validate_deployment.sh` con >= 1 `FAIL`. |
| **`2`** | `tetherctl health --profile <p>` ejecutado sin errores de config cuando el target no responde por TCP o devuelve error de conexión HTTP. |

### 1.4 Invariante de facturación Cloud

> **INVARIANT DE COSTO:** apagar un servidor Vultr (`poweroff` o panel Stop) **NO detiene el cobro por hora**; **únicamente destruir la instancia** (`cloud destroy --yes [--force]`, `cloud reap --yes` o `session stop --destroy`) detiene la facturación. Al concluir cualquier prueba con `[cloud]`, el agente debe ejecutar `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether --json` para confirmar que no quedan instancias activas ni huérfanas.

---

## 2. Instalación exhaustiva (`v0.5.2`) y estándares FHS/ProgramData (`setup --standard-paths`)

`tetherctl` es **un único binario estático** sin dependencias externas (`russh` en Rust puro; **no requiere Python, Node, Git Bash, Cygwin ni `ssh.exe`**).

### 2.1 Linux (`x86_64`, binario musl estático)

#### Opción A — Script oficial `scripts/install.sh` (verifica `SHA256SUMS.txt` + reemplazo atómico)
Flags soportados: `--version <tag>` (default `latest`), `--dir <ruta>`, `--system` (instala en `/usr/local/bin/tetherctl` y plantilla en `/usr/local/share/doc/tetherctl/`), `--from-dir <ruta>` (offline USB), `--uninstall`, `--yes`.

```bash
# 1. Instalación por usuario (~/.local/bin/tetherctl):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --yes

# 2. Instalación global del sistema (recomendada para servicios systemd --system):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes

# 3. Verificación:
tetherctl --version
```

#### Opción B — Paquetes nativos `.deb` / `.rpm` y `.tar.gz` manual
```bash
VER="0.5.2" && cd /tmp

# Debian / Ubuntu / Linux Mint:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl_${VER}_amd64.deb"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
grep "tetherctl_${VER}_amd64.deb" SHA256SUMS.txt | sha256sum -c -
sudo apt install -y "./tetherctl_${VER}_amd64.deb"

# Fedora / RHEL / Rocky:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl-${VER}-1.x86_64.rpm"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
grep "tetherctl-${VER}-1.x86_64.rpm" SHA256SUMS.txt | sha256sum -c -
sudo dnf install -y "./tetherctl-${VER}-1.x86_64.rpm"

# Manual .tar.gz:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-linux-x86_64.tar.gz"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt"
grep "tetherctl-linux-x86_64.tar.gz" SHA256SUMS.txt | sha256sum -c -
tar -xzf tetherctl-linux-x86_64.tar.gz && sudo install -m 0755 tetherctl /usr/local/bin/tetherctl
```

#### Opción C — Offline USB o compilación desde fuente (Linux)
```bash
# Offline USB:
sudo sh /media/usb/tetherctl/install.sh --from-dir /media/usb/tetherctl --system --yes

# Compilar desde fuente (Rust >= 1.89):
git clone https://github.com/Trsitamskull/tether-ctl.git && cd tether-ctl
cargo build --release --locked
sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl
```

---

### 2.2 Windows 10 / 11 / Server (`x86_64`, MSVC `+crt-static`)

#### Opción A — Script oficial `scripts/install.ps1` (PS 5.1 y PS 7+)
Características integradas: ASCII puro, detección WoW64 (`PROCESSOR_ARCHITEW6432`), TLS 1.2 + retry ×3, verificación estricta `SHA256SUMS.txt`, reemplazo en caliente (`tetherctl.exe.old`), `Unblock-File`, exclusión de Windows Defender con `-System` (controlable con `-IncludeDefenderExclusion` / `-NoDefenderExclusion`), actualización sin duplicados de `PATH` persistente (`User`/`Machine`) y `$env:Path` activo + impresión de one-liner de refresco para la sesión padre.

Parámetros: `-Version`, `-InstallDir`, `-System` (instala en `C:\tetherctl`), `-FromDir`, `-Uninstall`, `-NoPath`, `-IncludeDefenderExclusion`, `-NoDefenderExclusion`.

```powershell
# 1. Instalación por usuario (%LOCALAPPDATA%\Programs\tetherctl):
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex

# 2. Instalación global en C:\tetherctl\ (PowerShell como Administrador — directa, sin variables intermedias):
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile "$env:TEMP\install-tetherctl.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\install-tetherctl.ps1" -System

# Si la sesión PowerShell padre no ve aún `tetherctl` en PATH tras -System:
$env:Path = "C:\tetherctl;" + $env:Path

# 3. Instalación offline USB (PowerShell como Administrador):
powershell -NoProfile -ExecutionPolicy Bypass -File "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System
```

```bat
REM CMD usuario:
powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"

REM CMD global C:\tetherctl\ (Administrador):
curl.exe -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 -o "%TEMP%\install-tetherctl.ps1" && powershell -NoProfile -ExecutionPolicy Bypass -File "%TEMP%\install-tetherctl.ps1" -System
```

```bash
# Git Bash (MINGW64):
MSYS_NO_PATHCONV=1 powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
```

---

### 2.3 Estándares FHS/ProgramData y hardening (`tetherctl setup --standard-paths`)

Cuando un laboratorio requiere seguir convenciones FHS en Linux o `ProgramData` en Windows, aislar credenciales en archivos con ACL estricta en lugar de variables de entorno inline en `systemctl cat` y reducir la cadencia de sondas HTTP:

```bash
# Linux (--system):
sudo tetherctl --config /tmp/tether.toml setup \
  --standard-paths \
  --service-name tetherctl-lab1 \
  --token-file /tmp/agent.token.src \
  --key-from /tmp/id_ed25519 \
  --system --yes --json

# Windows (PowerShell Administrador):
C:\tetherctl\tetherctl.exe --config C:\temp\tether.toml setup `
  --standard-paths `
  --service-name tetherctl-lab1 `
  --token-file C:\temp\agent.token.src `
  --key-from C:\temp\id_ed25519 `
  --system --yes --json
```

#### Disposición exacta en disco al usar `--standard-paths --system`

| Artefacto | Linux (`--system`) | Permisos Linux | Windows (`--system`) | ACL Windows |
| --- | --- | --- | --- | --- |
| Servicio OS | `/etc/systemd/system/<service-name>.service` | `0644` | Tarea programada `<service-name>` (`S4U`, `BootTrigger`) | SYSTEM / Admin |
| Directorio raíz (`TETHER_DATA_DIR`) | `/var/lib/<service-name>/` | `0700` | `C:\ProgramData\<service-name>\` | Exclusión Defender |
| Config reescrita | `/var/lib/<service-name>/tether.toml` | **`0600`** | `C:\ProgramData\<service-name>\tether.toml` | `SYSTEM:(F)`, `Administrators:(F)` |
| Llave SSH privada | `/var/lib/<service-name>/keys/id_ed25519` | **`0600`** | `C:\ProgramData\<service-name>\keys\id_ed25519` | `SYSTEM:(R)`, `Administrators:(R)` / usuario |
| Huellas SSH | `/var/lib/<service-name>/known_hosts` | `0644` | `C:\ProgramData\<service-name>\known_hosts` | Estándar |
| Archivo de token (`TETHER_AGENT_TOKEN_FILE`) | `/var/lib/<service-name>/agent.token` | **`0600`** | `C:\ProgramData\<service-name>\agent.token` | `SYSTEM:(F)`, `Administrators:(F)` |
| Estado / `diag` / `audit.log` | `/var/lib/<service-name>/state/` | `0700` (`0600` archivos) | `C:\ProgramData\<service-name>\state\` | Restringida |
| Logs rotativos (`5 MiB × 3`) | `/var/lib/<service-name>/logs/tetherctl.log` | `0700` | `C:\ProgramData\<service-name>\logs\tetherctl.log` | Estándar |
| Marcador de idempotencia | `/var/lib/<service-name>/.tetherctl-managed` | `0600` | `C:\ProgramData\<service-name>\.tetherctl-managed` | Estándar |
| Variables del servicio | `/etc/systemd/system/<service-name>.service.d/override.conf` (`TETHER_CONFIG`, `TETHER_DATA_DIR`, `TETHER_AGENT_TOKEN_FILE`) | **`0600`** | Ámbito `Machine`: `TETHER_CONFIG`, `TETHER_DATA_DIR`, `TETHER_AGENT_TOKEN_FILE` | Registry `Machine` |

*(Si se ejecuta `--standard-paths` sin `--system`, el directorio base usa `dirs::data_local_dir()/<service-name>/` y drop-in `systemd/user/<service-name>.service.d/override.conf`.)*

#### Reglas de `--service-name`, protección `--force` y defaults operativos
- **Validación estricta de `--service-name` (`src/service.rs::validate_service_name`):**
  - Default cuando `--standard-paths` está activo: `tetherctl-agent`.
  - Permitidos únicamente `[a-zA-Z0-9:_.-]+`, longitud `1..=128`, **no** puede empezar con `.` o `-`, **no** puede contener `..`, `/` ni `\`, ni espacios.
  - Aplica también a `install-service --service-name <N>` y `uninstall-service --service-name <N>`. Permite aislar múltiples laboratorios en el mismo equipo (`tetherctl-lab1`, `tetherctl-lab2`).
- **Idempotencia y guardia de colisión:**
  - Si `/var/lib/<service-name>/` ya contiene `.tetherctl-managed`, reejecutar `setup --standard-paths` es 100% idempotente (conserva `agent.token` previo si no se pasa nuevo `--token`/`--token-file`, reaplica ACLs y reemplaza la unidad limpiamente).
  - Si el directorio existe y tiene archivos sin `.tetherctl-managed`, **`setup` falla explícitamente** exigiendo `--force` o elegir otro `--service-name`.
- **Defaults operativos aplicados solo cuando el perfil origen no los fijó (`apply_standard_paths_defaults`):**
  - `keepalive_jitter_secs = 15` (antes `0`).
  - `check_interval_secs = 60` (antes `20`). **Nota técnica crítica:** el **watchdog TCP anti-zombi sigue fijo a `20s`** (`min(check_interval_secs, 20)` en `run_supervisor`); únicamente las sondas HTTP `health_url` pasan a cada `60s`, reduciendo tráfico HTTP ~66% sin degradar recuperación de túnel caído.
  - `tunnel_ports = [443, 8080, 22]` (si no se especificaron ni `tunnel_ports` ni `tunnel_port`), priorizando `443` outbound.

#### Tabla honesta de límites: qué cambia y qué NO cambia con `--standard-paths`

| Aspecto | ¿Cambia con `--standard-paths`? | Realidad técnica para el agente |
| --- | --- | --- |
| Rutas FHS/`ProgramData`, ACL `0600` y unidad con `--service-name` | **Sí** | Aísla configuración, llaves, estado y logs en `/var/lib/<N>/` o `C:\ProgramData\<N>\`. |
| Ocultamiento del token respecto a `systemctl cat` | **Sí** | `override.conf` apunta a `TETHER_AGENT_TOKEN_FILE=/var/lib/<N>/agent.token` (`0600`). |
| Patrón temporal HTTP y keepalive | **Sí** | Jitter `15s` y sonda HTTP cada `60s` (watchdog TCP mantiene `20s`). |
| **Protocolo de red (`russh` SSH)** | **NO** | **El tráfico en el cable sigue siendo SSH.** Cualquier DPI o firewall con inspección L7 identifica el flujo como SSH aunque vaya por `:443`. `--standard-paths` NO es ofuscación de protocolo. |
| **Inventario, NAC/802.1X, EDR y credenciales objetivo** | **NO** | Un host nuevo sigue sujeto a políticas NAC/802.1X, telemetría EDR y requiere credenciales legítimas para el servicio web inspeccionado. |
| **Fuera de alcance en `v0.5.2` (trabajo futuro)** | **N/A** | Capa de transporte TLS/WebSocket (`stunnel`/`wstunnel`), renombrado del binario en `Cargo.toml`, y `auto_disconnect_minutes`. |

---

## 3. Esquema completo de `tether.toml` (`deny_unknown_fields`), variables `TETHER_*` y precedencia

Todo bloque en [`src/config.rs`](../src/config.rs) usa `#[serde(deny_unknown_fields)]`: cualquier clave desconocida (`password`, `api_key`, etc.) aborta la carga/recarga de inmediato sin modificar la configuración activa.

### 3.1 Semántica exacta de `local_bind` y `remote_bind`

| `mode` | Lado donde corre | Qué es `local_bind` | Qué es `remote_bind` | Equivalente OpenSSH `-N` |
| --- | --- | --- | --- | --- |
| `"reverse"` | Endpoint interno (`agent` + servicio) | **Destino TCP alcanzable desde el endpoint interno** (IP o hostname DNS, ej. `<INTERNAL_TARGET_IP>:80` o `<INTERNAL_HOSTNAME>:80`) | Bind loopback en el VPS (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<PORT> <user>@<VPS_IP>` |
| `"local"` | Equipo controlador externo | Socket local en el controlador (`127.0.0.1:<LOCAL_BIND_PORT>`) | Bind loopback del VPS expuesto por el remoto (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> <user>@<VPS_IP>` |

### 3.2 Todos los campos válidos por sección

#### `[cloud]` (opcional, Vultr API v2)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `provider` | String | `"vultr"` | Solo `"vultr"` soportado |
| `api_key_env` | String | `"TETHER_VULTR_API_KEY"` | Nombre de var env o cuenta en keyring `"tetherctl"` |
| `default_region` | String | `"mia"` | Región Vultr |
| `default_plan` | String | `"vc2-1c-1gb"` | Plan Vultr |
| `default_os` | String | `"ubuntu-24.04"` | Imagen SO (`ubuntu-24.04`, `debian-12`, etc.) |
| `ssh_key_path` | String | `"~/.ssh/id_ed25519.pub"` | Ruta a **llave pública** subida a Vultr |
| `hourly_rate_usd` | `f64?` | `None` | Tarifa manual USD/hora (opcional) |

#### `[agent]` (opcional, demonio en el endpoint interno)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `listen` | String | `"127.0.0.1:9010"` | `host:port` válido con puerto > 0 |
| `control_port` | `u16` | `9010` | Puerto > 0 en `127.0.0.1` del VPS para `-R` del agente |
| `token_env` | String | `"TETHER_AGENT_TOKEN"` | Nombre lógico de env var/keyring; también habilita `<token_env>_FILE` y `TETHER_AGENT_TOKEN_FILE` |
| `ssh_host` / `ssh_port` / `ssh_user` | `"auto"` / `22` / `"root"` | Host/IP, puerto SSH y usuario del VPS |
| `tunnel_ports` | `Vec<u16>` | `[]` (hereda de `profiles`) | Lista ordenada de failover SSH para el canal de control (`v0.5.1`). Si `[]`, hereda los `tunnel_ports` de `[agent].profiles` sin duplicar el `ssh_port` del agente |
| `identity_file` / `known_hosts_file` | `String?` / `~/.ssh/known_hosts` | Llave privada (sin `~` en servicios `SYSTEM`/`root`) y archivo `known_hosts` |
| `profiles` | `Vec<String>` | `[]` | Perfiles hijos supervisados automáticamente por `agent` |
| `allow_remote_destroy` | `bool` | `false` | Habilita RPC `destroy_cloud` |
| `allow_remote_admin` | `bool` | `false` | Habilita RPCs administrativos con auditoría |
| `remote_admin_allowlist` | `Vec<String>` | Los 7 campos seguros | Debe ser subconjunto estricto de: `["local_bind", "remote_bind", "health_url", "tunnel_ports", "check_interval_secs", "max_failures", "keepalive_jitter_secs"]`. **Nunca** permite modificar `identity_file`, `ssh_user`, `token_env`, `proxy_command` ni `allow_remote_admin` |
| `audit_log` | `bool` | `true` | Registra toda acción administrativa en `state/audit.log` (`0600`, rotación `2 MiB × 3`) |
| `name` | `String?` | `"local-agent"` | Nombre lógico del agente en `status` / `audit.log` |

#### `[diag]` (opcional, snapshots offline automáticos)
| Campo | Tipo | Default | Reglas / Descripción |
| --- | --- | --- | --- |
| `enabled` | `bool` | `true` | Activa captura local en `state/diag/` |
| `on_fail` | `bool` | `true` | Captura automática en fallo de arranque, watchdog o canal de control (sin frenar reintentos) |
| `max_snapshots` | `usize` | `5` | `>= 1`; rotación por perfil |
| `interval_secs` | `u64` | `60` | `>= 10`; mínimo entre capturas en fallo continuo |
| `include_system_info` | `bool` | `true` | Incluye `links`, `addrs`, `routes`, `ethtool`, `resolv_conf`, `nmcli`, `dhcp_hints`, `listeners`, `systemctl`/`schtasks` y últimas líneas de log sanitizadas |
| `max_snapshot_bytes` | `usize` | `262144` | `>= 4096`; tope por archivo JSON |

#### `[endpoints.<nombre>]` (controlador externo; alias legacy `[remote_endpoints.<nombre>]`)
- `vps_host` / `ssh_host` (obligatorio), `vps_port` / `ssh_port` (`22`), `vps_user` / `ssh_user` (`"root"`), `identity_file` (`None`), `known_hosts_file` (`None`), `control_port` (`9010`), `token_env` (`"TETHER_AGENT_TOKEN"`).

#### `[profiles.<nombre>]`
- **Obligatorios:** `mode` (`"local"` | `"reverse"`), `ssh_host`, `ssh_user`, `local_bind` (`host:port`, soporta hostname), `remote_bind` (`host:port`).
- **Opcionales:** `ssh_port` (`22`), `tunnel_port` (`None`), `tunnel_ports` (`[]`), `identity_file` (`None`, `None` = `ssh-agent`), `known_hosts_file` (`None`), `health_url` (`http://<local_bind>/`), `check_interval_secs` (`20`, `> 0`; `60` por defecto con `setup --standard-paths`), `max_failures` (`3`, `> 0`), `keepalive_jitter_secs` (`0`; `15` por defecto con `setup --standard-paths`), `proxy_command` (`None`), `backend` (`"russh"` | `"openssh"`), `cloud_ttl_hours` (`0`), `auto_destroy_on_stop` (`false`), `max_cost_usd` (`None`), `label_prefix` (`"tether"`), `cloud_region`, `cloud_plan`, `cloud_os`, `remote_agent`, `duckdns_domain`.

### 3.3 Variables de entorno `TETHER_*` y reglas de precedencia

| Variable | Función y precedencia exacta |
| --- | --- |
| `TETHER_CONFIG` | Ruta por defecto al TOML cuando no se pasa `--config` (default `tether.toml`). |
| `TETHER_PROFILE` | Perfil por defecto cuando no se pasa `--profile`. |
| `TETHER_LOG` | Nivel de trazas: `error`, `warn`, `info` (default), `debug`, `trace`. |
| `TETHER_AGENT_TOKEN` | **Prioridad 1** para el secreto compartido RPC (`agent`/`remote`). Gana sobre archivo y keyring. |
| `TETHER_AGENT_TOKEN_FILE` | **Prioridad 2** (también `<token_env>_FILE`): ruta a archivo con `0600` (Unix) / ACL estricta sin `Everyone`/`Users` (Windows) conteniendo el secreto. Usada automáticamente por `setup --standard-paths`. **Prioridad 3:** keyring del SO (`tetherctl`). |
| `TETHER_DATA_DIR` | **Prioridad 1** de directorio base local: guarda estados en `<TETHER_DATA_DIR>/state/` y logs en `<TETHER_DATA_DIR>/logs/` (usada por `--standard-paths`: `/var/lib/<service-name>`). |
| `TETHER_LOG_DIR` | Override directo para el directorio de `tetherctl.log` (si no se define, usa `<base_data_dir>/logs`). |
| `TETHER_STATE_DIR` | **Prioridad 2 (legacy)** si no hay `TETHER_DATA_DIR`: usa la ruta dada directamente como directorio `state/`. |
| `TETHER_VULTR_API_KEY` | Token de Vultr API v2 (o keyring `"tetherctl"`). |
| `TETHER_OWNER` / `TETHER_PURPOSE` | Tags opcionales enviados en `cloud create` (`owner:<v>`, `purpose:<v>`). |
| `TETHER_DUCKDNS_TOKEN` | Token para `cloud update-dns`. |

---

## 4. Catálogo completo de comandos CLI y contratos exactos `--json`

**Opciones globales (siempre ANTES del subcomando):** `--config <RUTA>`, `--log <NIVEL>`, `--no-tui`.

### 4.1 Túneles, setup, preflight, reportes y servicios locales

| Comando y flags exactos | Qué hace internamente | Cuándo usarlo |
| --- | --- | --- |
| `tetherctl tui [-p P] [--refresh-secs 2]` | Lanza TUI interactiva (`ratatui`). Sin subcomando hace lo mismo si no hay `--no-tui` | Uso humano interactivo. En scripts **nunca** |
| `tetherctl init [--out tether.toml]` | Wizard interactivo CLI que valida y escribe `tether.toml` | Crear config guiada sin editar TOML |
| `tetherctl setup [-p P] [--token T \| --token-file f] [--key-from k] [--system] [--standard-paths] [--service-name N] [--force] [--yes] [--json]` | Crea dirs, copia/asegura llave (`0600`/`icacls`), inicializa `known_hosts`, guarda env, corre `doctor --skip-network` e instala `--agent` o `--profile` limpiando duplicados. Con `--standard-paths`: usa `/var/lib/<N>/` o `C:\ProgramData\<N>\`, `agent.token` + `TETHER_AGENT_TOKEN_FILE` + `TETHER_DATA_DIR`, defaults `15s`/`60s`/`[443,8080,22]` y protege archivos ajenos salvo `--force` | Setup completo en 1 paso de endpoint Linux o Windows |
| `tetherctl setup-controller --endpoint E --vps H:P --identity K [--known-hosts KH] [--control-port 9010] [--token T \| --token-file f] [--local-bind 127.0.0.1:8080] [--remote-bind 127.0.0.1:9000] [--health-url U] [--remote-agent RA] [--web-only] [--install-service] [--system] [--yes] [--json]` | Crea/actualiza `[endpoints.E]` + `[profiles.E-local]` (o solo `[profiles.E-local]` si `--web-only`), imprime la línea endurecida `permitopen` para `/root/.ssh/authorized_keys` del VPS, prueba `remote status` si tiene token y no es `--web-only`, y con `--install-service` instala y arranca de inmediato el servicio persistente del perfil `-L` | Configurar controlador Admin o invitado Solo Web (`--web-only`), persistente con `--install-service` |
| `tetherctl up -p <p> [--system] [--yes]` | Supervisa túnel `-L`/`-R` (`-N`) con `state/<p>.lock`, backoff `3..30s` ±20% jitter, watchdog TCP fijo cada `20s` (desacoplado de `check_interval_secs` HTTP) ×3, captura `stderr_tail` y dispara `diag`. Con `--system` instala si falta, arranca el servicio y muestra estado tras 5s | Ejecución supervisada, `ExecStart` o arranque rápido `--system` |
| `tetherctl attach -p <p> [--wait] [--timeout 120]` | Verifica vía `direct-tcpip` que `<vps>:<remote_bind>` escucha antes de levantar `-L`. Corre en primer plano (muere al cerrar terminal); usar `install-service` para persistencia | Salto local interactivo puntual (`mode="local"`) |
| `tetherctl status [-p P] [--json] [--tui] [--refresh-secs 2]` | Muestra tabla o JSON priorizando campos clave e hidratando `control_channel_connected` desde `state/agent.json` | Monitoreo automatizado |
| `tetherctl health -p <p> [--json]` | `GET` a `health_url` capturando solo HTTP status, latencia y cabeceras `Server`/`X-Powered-By`/`Content-Type` | Verificación rápida (`exit 0` / `2`) |
| `tetherctl doctor -p <p> [--skip-network\|--offline] [--json]` | Checks: `config`, `identity_file`, `agent_token_file` (si aplica), `known_hosts`, `dns`, `ssh_tcp` (`tunnel_ports`), `ssh_banner`, `dns_internal`/`reverse_target` (en `reverse`), `health_url`, `cloud_state` | Preflight online o pre-entrega offline (`--skip-network --json`) |
| `tetherctl report -p <p> [--out file.md] [--json file.json] [--no-probe] [--pru-id ID]` | Reporte auditable con `session_started_at`, `effective_uptime`, `reconnect_count`, `tunnel_port_active`, `sanitized_payload_sha256` y `registro_pruebas_row` | Evidencia técnica |
| `tetherctl clean [-p P] [--all] [--yes]` | Borra `state/<p>.json`, `state/cloud-<p>.json` y logs antiguos rotados (no toca cloud) | Limpieza al desmontar |
| `tetherctl repair [-p P] [--reset-known-hosts] [--dry-run] [--yes] [--json]` | Limpia `state/<p>.lock` huérfanos (PID muerto), respalda `.json` corruptos a `.json.bak`, reconcilia PIDs muertos + `agent.json` drift y resetea `known_hosts` opcionalmente | Recuperación local 1-click tras cortes |
| `tetherctl rotate-log [--json]` | Rota `logs/tetherctl.log` → `.log.1..3` y crea nuevo archivo `0600` | Liberar o rotar log en mantenimiento |
| `tetherctl update [--check] [--version TAG] [--force] [--from-dir DIR] [--yes] [--json]` | Alias `self-update`. Comprueba última release en GitHub o actualiza el binario **local** validando `SHA256SUMS.txt` en tiempo constante, prueba `--version` previa en archivo temporal y rollback automático (`.bak`/`.exe.old`) | Actualizar binario `tetherctl` en host local o desde USB (`--from-dir`) |
| `tetherctl install-service [-p P\|--agent] [--watchdog] [--service-name N] [--system] [--dry-run] [--print-xml] [--force] [--yes] [--json]` | Instala unidad `systemd` (`ExecStartPre=-` multi-puerto; activa `loginctl enable-linger $USER` automáticamente si es usuario Linux) o Windows Task Scheduler XML (`S4U` con `--system`). Bloquea `-p P` si `P` está en `[agent].profiles` con `-32002` + `hint` salvo `--force` | Persistencia en endpoint y en controlador |
| `tetherctl uninstall-service [-p P\|--agent] [--watchdog] [--service-name N] [--system]` | Para, deshabilita y borra servicio/tarea (incluyendo `override.conf` en Linux) | Desmontaje limpio |

### 4.2 Diagnóstico offline (`tetherctl diag ...`)

| Subcomando y flags | Función técnica |
| --- | --- |
| `diag collect -p <p> [--reason boot\|fail\|manual] [--out dir] [--json]` | Captura snapshot sanitizado en `state/diag/<p>-<UTC>.json` y `-latest.json`, rota `max_snapshots`, limita tamaño. **Siempre devuelve `exit 0` sin red** |
| `diag show [-p P] [--latest] [--json]` | Resumen `PASS`/`WARN`/`FAIL`, SHA-256 y `suggested_actions` del último snapshot |
| `diag export [-p P] --out <file.tar.gz\|file.zip> [--json]` | Empaqueta `state/diag/`, `state/*.json`, `logs/tetherctl.log`, `state/audit.log`, `README.txt` y `SHA256SUMS.txt` |
| `diag import --in <archivo> [--json]` | Verifica todos los hashes `SHA256SUMS.txt` y vuelca `verified_checksums`, `checksum_errors`, `snapshots` |
| `diag clear [-p P] [--all] [--yes]` | Borra snapshots en `state/diag/` |

### 4.3 Control y remediación remota (`tetherctl agent` y 22 subcomandos `remote ...`)

Si omites `-e/--endpoint` en `remote`, resuelve `profile.remote_agent` (o el único endpoint configurado):

| Categoría | Subcomando exacto y flags | Acción en el endpoint remoto |
| --- | --- | --- |
| **Local** | `remote list [--json]` | Lista `[endpoints.*]` configurados localmente |
| **Lectura / Túnel** | `remote status [-e E] [-p P] [--json]` | Estado del agente (`active_ssh_port`, `connected`) y perfiles remotos |
| **Lectura / Túnel** | `remote start / stop [-e E] [-p P] [--json]` | Arranca o detiene el perfil de datos en el remoto |
| **Lectura / Túnel** | `remote health [-e E] [-p P] [--json]` | Sonda HTTP desde dentro del endpoint remoto |
| **Lectura / Túnel** | `remote logs [-e E] [--tail 50] [--json]` | Últimas `N` líneas sanitizadas de log del remoto |
| **Lectura / Túnel** | `remote report [-e E] [-p P] [--pru-id ID] [--json]` | Reporte MD+JSON del endpoint remoto |
| **Diagnóstico RPC** | `remote doctor [-e E] [-p P] [--json]` | Ejecuta `run_doctor` **dentro** del remoto (`PASS/WARN/FAIL`) |
| **Diagnóstico RPC** | `remote diag [-e E] [-p P] [--latest] [--collect] [--json]` | Lee último snapshot remoto o fuerza `collect` |
| **Diagnóstico RPC** | `remote diag pull [-e E] [-p P] --out <dir> [--json]` | Descarga `.tar.gz` remoto vía RPC (`base64`+`sha256`) y extrae en `<dir>` |
| **Diagnóstico RPC** | `remote probe-target [-e E] [-p P] [--json]` | Sonda TCP + HTTP whitelisted contra destino interno |
| **Diagnóstico RPC** | `remote network [-e E] [--json]` | Interfaces, rutas, DNS, `ethtool`, `nmcli` y listeners del remoto |
| **Admin (`allow_remote_admin`)** | `remote set-host [-e E] [-p P] --host H [--port P] [--json]` | Actualiza `ssh_host`/`ssh_port` en `tether.toml` remoto |
| **Admin (`+ --yes`)** | `remote set-local-bind [-e E] [-p P] --bind H:P [--health-url U] --yes [--json]` | Cambia `local_bind` (ej. DNS ↔ IP fija) y `health_url` |
| **Admin (`+ --yes`)** | `remote set-profile-option [-e E] [-p P] --key K --value V --yes [--json]` | Modifica clave de `remote_admin_allowlist` |
| **Admin (`+ --yes`)** | `remote reload-config [-e E] --yes [--json]` | Valida nuevo `tether.toml` remoto y reinicia workers atómicamente |
| **Admin (`+ --yes`)** | `remote restart-profile [-e E] [-p P] --yes [--json]` | Reinicia worker del perfil remoto |
| **Admin (`+ --yes`)** | `remote restart-agent [-e E] --yes [--json]` | Recarga config y fuerza reconexión del canal `-R` del agente |
| **Admin (`+ --yes`)** | `remote install-service / uninstall-service [-e E] [-p P] [--agent] [--system] [--force] --yes [--json]` | Instala (con guardia `-32002` + `hint` salvo `--force`) o desinstala servicio en remoto |
| **Admin (`+ --yes`)** | `remote forget-host-key [-e E] --host <VPS_IP> --yes [--json]` | Elimina huella vieja en `known_hosts` del remoto |
| **Admin (`+ --yes` salvo `--check`)** | `remote update [-e E] [--check] [--version TAG] [--force] [--no-restart] [--yes] [--json]` | Actualiza binario remoto desde GitHub Releases (SHA-256 + rollback + exit `75` para recarga vía servicio) |
| **Cloud (`allow_remote_destroy`)** | `remote destroy-cloud [-e E] [-p P] --yes [--json]` | Destruye instancia cloud del remoto |

### 4.4 Cloud Vultr y Sesiones (`cloud` y `session`)
`cloud create -p P [--ttl h]`, `cloud destroy -p P [--yes] [--force]`, `cloud recreate -p P [--yes]`, `cloud status [-p P] [--json]`, `cloud adopt -p P --instance-id UUID`, `cloud list [-p P] [--json]`, `cloud reap [--prefix tether] [--yes] [--json]`, `cloud watchdog -p P`, `cloud update-dns -p P`, `session start -p P [--fresh] [--ttl h] [--json]`, `session stop -p P [--destroy]`.

### 4.5 Contratos exactos `--json` para parseo por agentes

1. **`tetherctl status --json`** (array JSON; campos clave siempre al principio de cada elemento):
   ```json
   [
     {
       "profile": "visionweb-rev",
       "state": "running",
       "control_channel_connected": true,
       "http_status": 200,
       "tunnel_pid": 23336,
       "recent_errors": [
         {
           "timestamp": "2026-12-17T16:36:50Z",
           "message": "Proceso SSH terminó inesperadamente (exit code: 1)",
           "stderr_tail": ["Error: ExitOnForwardFailure: tcpip-forward rechazado para 127.0.0.1:9000"]
         }
       ],
       "restart_count": 0,
       "mode": "reverse",
       "local_bind": "172.31.75.151:80",
       "remote_bind": "127.0.0.1:9000",
       "ssh_host": "203.0.113.10",
       "ssh_port": 443,
       "active_tunnel_port": 443,
       "remote_endpoint_name": null,
       "supervisor_pid": 20168,
       "started_at": "2026-12-17T16:28:29Z",
       "session_ended_at": null,
       "updated_at": "2026-12-17T16:43:29Z",
       "consecutive_failures": 0,
       "last_health": { "http_status": 200, "latency_ms": 71, "reachable": true },
       "latency_history": [46, 71]
     }
   ]
   ```

2. **`tetherctl doctor --profile <p> --skip-network --json`**:
   ```json
   {
     "profile": "lab-rev",
     "ok": true,
     "checks": [
       { "name": "config", "status": "pass", "detail": "Configuración válida en /var/lib/tetherctl-lab1/tether.toml" },
       { "name": "identity_file", "status": "pass", "detail": "/var/lib/tetherctl-lab1/keys/id_ed25519 presente (permisos 600)" },
       { "name": "agent_token_file", "status": "pass", "detail": "Archivo de token /var/lib/tetherctl-lab1/agent.token válido (permisos estrictos)" },
       { "name": "known_hosts", "status": "pass", "detail": "Archivo known_hosts presente en /var/lib/tetherctl-lab1/known_hosts" },
       { "name": "network_mode", "status": "pass", "detail": "Modo --skip-network activo (validación offline previa a entrega)" }
     ],
     "suggested_actions": []
   }
   ```

3. **`tetherctl install-service --profile <p> --json` (cuando `<p>` colisiona con `[agent].profiles`)**:
   ```json
   {
     "error": {
       "code": -32002,
       "message": "El perfil 'visionweb-rev' ya está en [agent].profiles; solo instala --agent --system",
       "hint": "install-service --agent --system"
     }
   }
   ```

4. **`tetherctl setup --standard-paths ... --json`**: devuelve `{ "ok", "config", "profile", "service_target", "service_name", "data_dir", "key_path", "known_hosts_path", "token_file", "removed_duplicate_services", "actions", "doctor_ok", "verify_command", "next_commands" }`.

5. **`tetherctl setup-controller ... --json`**: devuelve `{ "ok", "config", "endpoint", "profile", "web_only", "service_installed", "vps_authorized_keys_line", "remote_status", "remote_error", "next_command", "persistent_service_command" }`.

6. **`scripts/validate_deployment.sh --service-name <N> --json`**: devuelve `{ "checks": [{ "name", "status": "PASS"|"FAIL", "detail" }, ...], "overall": "PASS"|"FAIL" }` con los **12 checks** exactos del §7.4.

---

## 5. Referencia completa de la TUI (`v0.5.6`) — Paneles, 27 comandos de Paleta y Modales

Especificación exacta de [`src/tui.rs`](../src/tui.rs) cuando un agente guía a un humano en terminal:

### 5.1 Disposición de pantalla (5 paneles + 2 barras)
1. **Barra superior:** nombre/versión, perfil activo, reloj UTC, si hay cloud activo muestra `Costo` (`sanitize_display_cost`, sin `-0.0000`) y `TTL`, sino muestra `VPS: <host>:<port> (pers./efím.)`, badge de salud (`OK`/`WARN`/`SIN RESPUESTA`/`SIN SONDA`), y a la derecha spinner / toast o estado del controlador (`Controlador · X/Y OK` cuando hay `[endpoints.*]`, o `Canal ctrl: OK/CAIDO` si hay `[agent]`).
2. **Panel `Perfiles` (izq arriba, ancho responsivo `34` cols si `width >= 115`, sino `29`):** `[RUN]`/`[REC]`/`[OFF]`, `(Local·Pers)` / `(Local·Efím)` / `(Inv·Pers)` / `(Inv·Efím)`.
3. **Panel `Endpoints` (izq abajo):** `[LOCAL]`/`[CTRL-OK]`/`[CTRL-ERR] Este equipo` + cada entrada `[endpoints.*]` con `[OK] nombre · HTTP · uptime` o `[CAIDO] nombre · :puerto`. Seleccionar un remoto cambia el badge inferior a **` REMOTO `** y dirige las acciones por JSON-RPC.
4. **Panel contextual superior derecho:**
   - **VPS manual (`cloud.is_none()`):** título **`Estado del Enlace y VPS`**, ruta visual coloreada (`[Tu PC] ──► [VPS] ──► [Remoto]`), diagnóstico en español claro (`build_link_diagnosis`), URL objetivo y acciones rápidas (`[h]`, `[D]`, `[g]`, `[e]`, `[c]`).
   - **Vultr Cloud activo (`cloud.is_some()`):** título **`Instancia Cloud / Costo y TTL`**, `instance_id`, IP, región, plan, tags, tarifa/hora, advertencia de cobro y `Gauge` (amarillo 75%, rojo 90%).
5. **Panel `Túneles SSH` + `Latencia HTTP` (der medio):** tabla con columnas en español (`PERFIL`, `MODO`, `LOCAL`, `REMOTO`, `SSH`, `PID`, `ESTADO`, `CHECK`, `HTTP`, `ACTIVO`), estado legible (`activo`/`reconect.`/`detenido`), y `Sparkline` con `mín`/`prom`/`máx` (cambia a `actual: SIN RESPUESTA · último OK: Xms` en amarillo si el último check falló).
6. **Panel `Registros` (abajo):** comportamiento exacto de **consola/terminal** (orden ascendente UTC con nuevos logs abajo marcados con `▶`) y **auto-scroll inteligente** (`log_follow`: sigue automáticamente al fondo mientras el usuario esté al final; al subir con `↑`/`k`/rueda para leer historial se pausa mostrando `PAUSADO X-Y/N`, y se reactiva al volver al fondo o pulsar `G`/`End`). Limpia secuencias ANSI (`strip_ansi_sequences`) y humaniza eventos `tracing` a español (`humanize_log_message`). Filter (`TODOS`/`INFO`/`WARN`/`ERROR`), búsqueda `/` y limpieza `Ctrl+L`.
7. **Barra inferior contextual:** fondo oscuro de alto contraste con badge ` LOCAL ` (cian) o ` REMOTO ` (magenta) y atajos bicolores según foco.

### 5.2 Atajos globales y por panel
- **Navegación:** `Tab`/`Shift+Tab`, `↑`/`↓` o `j`/`k` o rueda ratón, `Enter` (detalle), `:` o `Ctrl+P` (Paleta), `?` (Ayuda), `q` (salir).
- **Túnel/salud:** `s` (start), `a` (`attach`), `x` (stop), `S` (`session start`), `h` (health), `r` (refrescar).
- **Diagnóstico/remediación/servicios:** `D` (`doctor`), `g` (`DiagViewer` 4 pestañas), `E` (`RemoteAdminEditor`), `L` (logs), `I` (`ServiceWizard` con default inteligente a `Agente` si `[agent].profiles` incluye el perfil).
- **Config/Cloud/Reporte/Pánico:** `n` (nuevo perfil), `e` (editar perfil local), `c` (cloud create/recreate), `d` (destroy con doble confirmación en Remoto), `u` (DuckDNS), `R` (`ReportViewer`: `y`/`c` copiar, `w` guardar), `l`/`/`/`Ctrl+L` (logs), `P` (Pánico).

### 5.3 Todos los 27 comandos exactos de la Paleta (`:` / `Ctrl+P`)
`start` (`s`), `attach` (`a`), `stop` (`x`), `session-start` (`S`), `health` (`h`), `doctor` (`D`), `diag` (`g`), `diag-export` (`-`), `remote-probe` (`-`), `remote-network` (`-`), `remote-edit` (`E`), `remote-reload` (`-`), `remote-restart` (`-`), `remote-restart-agent` (`-`), `service-manager` (`I`), `cloud-create` (`c`), `cloud-destroy` (`d`), `cloud-reap` (`-`), `cloud-dns` (`u`), `remote-logs` (`L`), `report` (`R`), `new-profile` (`n`), `edit-profile` (`e`), `clean` (`-`), `panic` (`P`), `refresh` (`r`), `help` (`?`).

### 5.4 Modales interactivos clave
- **`DiagViewer` (`g`):** pestañas `[1] Resumen` (veredicto global `TODO OK`/`CON FALLOS` + etiquetas en español + SHA-256), `[2] Red y DNS` (resumen de IP/gateway/DNS + `ethtool` en interfaz `UP`), `[3] Servicios y Logs` (soporta `systemd --system` y `systemd --user` + `journalctl --user`, sin `Some(...)` ni códigos ANSI, orden consola más reciente abajo) y `[4] Qué hacer` (guía de decisión y Salvavidas USB). Barra inferior muestra rango de líneas y atajos; `e` exporta `.tar.gz` local o `diag pull` remoto; `y` copia pestaña; `Esc`/`q` cierra.
- **`RemoteAdminEditor` (`E`):** 5 campos (`Perfil remoto`, `local_bind`, `health_url`, `tunnel_ports`, `forget_host_key`) → `Enter` abre `ConfirmRemoteAdminBatch` mostrando los RPCs exactos antes de enviar con `confirmed: true`.
- **`ServiceWizard` (`I`):** muestra resumen en 1 línea arriba + definición completa (`systemd` / XML). `t` alterna tipo (`Agente` por defecto si el perfil está en `[agent].profiles`), `m` alterna ámbito (`Sistema`/`Usuario`), `i`/`Enter` instala, `u` desinstala.

---

## 6. Protocolo JSON-RPC 2.0 completo (22 métodos) y contratos en disco (`0600`)

### 6.1 Transporte, autenticación y errores (`src/rpc.rs`, `src/agent.rs`)
- **Transporte:** líneas JSON terminadas en `\n` sobre TCP loopback (`agent` abre `-R 127.0.0.1:<control_port>:127.0.0.1:<listen>` en VPS; `remote` abre `direct-tcpip` al mismo puerto). Límite por trama: `MAX_RPC_LINE_BYTES = 4 MiB`.
- **Errores estructurados:**
  - `-32700` (`ERR_PARSE`): JSON malformado.
  - `-32600` (`ERR_INVALID_REQUEST`): versión != `"2.0"` o método vacío.
  - `-32601` (`ERR_METHOD_NOT_FOUND`): método desconocido.
  - `-32602` (`ERR_INVALID_PARAMS`): parámetros faltantes o `tether.toml` inválido al validar.
  - `-32001` (`ERR_UNAUTHORIZED`): falta `hello` o token inválido (comparado en tiempo constante).
  - `-32002` (`ERR_FORBIDDEN`): `allow_remote_admin = false`, `allow_remote_destroy = false`, falta `confirmed: true` (`--yes`), clave fuera de `remote_admin_allowlist`, conflicto de servicio duplicado (`data.hint`), o rate limit `> 10 acciones admin/min`.
  - `-32003` (`ERR_OP_FAILED`): fallo ejecutando operación local en el agente.

### 6.2 Tabla completa de los 22 métodos JSON-RPC

| Método | Parámetros principales | Política / Guardias | Respuesta (`result`) |
| --- | --- | --- | --- |
| `hello` | `{ protocol_version: "1.0", token }` | Obligatorio como primer mensaje | `{ server, protocol_version, name, profiles }` |
| `status` | `{ profile? }` | Lectura (sin `allow_remote_admin`) | `{ agent, profiles: [...] }` |
| `start` | `{ profile? }` | Control básico | `{ started: true, profile }` |
| `stop` | `{ profile? }` | Control básico | `{ stopped: true, profile }` |
| `health` | `{ profile? }` | Lectura / sonda HTTP | `HealthResult` (sin cuerpo ni cookies) |
| `logs` | `{ tail?: 50 }` | Lectura sanitizada | `{ lines: [...] }` |
| `report` | `{ profile?, pru_id? }` | Lectura sanitizada | `{ markdown, json }` |
| `doctor` | `{ profile? }` | Diagnóstico dentro del remoto | `DoctorReport` (`checks`, `suggested_actions`) |
| `diag` | `{ profile?, collect?: bool, latest?: bool }` | Diagnóstico offline/local en remoto | `DiagSnapshot` |
| `diag_pull` | `{ profile? }` | Exportación sanitizada | `{ filename, format: "tar.gz", sha256, content_base64 }` |
| `probe_target` | `{ profile? }` | Sonda TCP + HTTP whitelisted | `{ tcp_ok, health, latency_ms }` |
| `network` | `{}` | Lectura de red del host | `HostInfo` + `NetworkSnapshot` |
| `set_host` | `{ profile?, host, port? }` | `allow_remote_admin` + `confirmed` + `audit.log` | `{ updated: true, host, port }` |
| `reload_config` | `{ confirmed: true }` | `allow_remote_admin` + `confirmed` + rate limit + `audit.log` | `{ reloaded: true, profiles_restarted }` |
| `set_local_bind` | `{ profile?, local_bind, health_url?, confirmed: true }` | `allow_remote_admin` + `confirmed` + rate limit + `audit.log` | `{ updated: true, local_bind, health_url }` |
| `set_profile_option` | `{ profile?, key, value, confirmed: true }` | `allow_remote_admin` + `confirmed` + `remote_admin_allowlist` + `audit.log` | `{ updated: true, key, value }` |
| `restart_profile` | `{ profile?, confirmed: true }` | `allow_remote_admin` + `confirmed` + rate limit + `audit.log` | `{ restarted: true, profile }` |
| `restart_agent` | `{ confirmed: true }` | `allow_remote_admin` + `confirmed` + rate limit + `audit.log` | `{ restarted: true, control_channel_reconnecting: true }` |
| `install_service` | `{ profile?, agent?, system?, force?, confirmed: true }` | `allow_remote_admin` + `confirmed` + guardia `-32002` + `audit.log` | `{ installed: true, kind, target }` |
| `uninstall_service` | `{ profile?, agent?, system?, confirmed: true }` | `allow_remote_admin` + `confirmed` + `audit.log` | `{ uninstalled: true, kind, target }` |
| `forget_host_key` | `{ host, confirmed: true }` | `allow_remote_admin` + `confirmed` + `audit.log` | `{ removed: true, host }` |
| `self_update` | `{ check?, version?, force?, no_restart?, confirmed? }` | Solo Releases oficiales `Trsitamskull/tether-ctl` + `SHA256SUMS.txt` (sin `from_dir` ni URL libre); `!check` exige `allow_remote_admin` + `confirmed` + `audit.log` | `{ updated, installed_version, sha256, restart_scheduled }` |
| `destroy_cloud` | `{ profile?, confirmed: true }` | `allow_remote_destroy = true` + `confirmed` + `audit.log` | `{ destroyed: true, instance_id }` |

### 6.3 Contratos en disco (`TETHER_DATA_DIR`, `TETHER_STATE_DIR` o local data dir; escritura atómica `.tmp` + `rename`, `0600`)
- `state/agent.json`: `{ name, listen, control_port, ssh_host, active_ssh_port, connected, pid, last_error, updated_at }`
- `state/<perfil>.json`: `ProfileRuntimeState` completo incluyendo `active_tunnel_port`, `control_channel_connected`, `recent_errors[*].stderr_tail`, `latency_history`.
- `state/<perfil>.lock`: PID activo del supervisor dueño (evita supervisores concurrentes).
- `state/diag/<perfil>-<UTC>.json` & `<perfil>-latest.json`: snapshots rotados (`max_snapshots`).
- `state/audit.log` (rotación `5 MiB × 3` en código, JSON line-delimited): `{ timestamp, endpoint, action, params, remote_ip, ok, detail }`.
- `logs/tetherctl.log`: rotación `5 MiB × 3`.

---

## 7. Playbooks completos de laboratorio, despliegue a ciegas, `1 Interno -> N Externos` y troubleshooting

### Caso 0 — Preparación del VPS Relay (manual y `cloud create`)

#### A) VPS ya existente (Ubuntu 24.04/26.04 o Debian, como `root`)
```bash
cat <<'EOF' > /etc/ssh/sshd_config.d/99-tether.conf
Port 22
Port 443
Port 8080
AllowTcpForwarding yes
GatewayPorts no
PermitRootLogin prohibit-password
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
ClientAliveInterval 15
ClientAliveCountMax 3
TCPKeepAlive yes
EOF

systemctl disable --now ssh.socket || true
systemctl enable --now ssh.service
sshd -t
sshd -T | grep -iE 'clientalive|allowtcpforwarding'   # obligatorio: clientaliveinterval 15
ufw allow 8080/tcp && ufw allow 443/tcp && ufw reload
systemctl restart ssh || systemctl restart sshd
ss -tlnp | grep sshd
```
*(Si quieres gestionar su destrucción por API al terminar: `tetherctl cloud adopt -p <p> --instance-id <UUID>` → al final `tetherctl cloud destroy -p <p> --yes --force`.)*

#### B) VPS aprovisionado con `tetherctl cloud create`
`cloud-init` deshabilita `ssh.socket`, abre `tunnel_ports`, y escribe `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` cubriendo **`tunnel_ports`**, **`remote_bind`** y **`control_port`** (`9010`).

---

### Casos 1 a 4 — Matriz completa 2×2 (Linux/Windows Interno ↔ Externo)

#### Config base en Endpoint Interno (ajusta rutas según SO)
- **Linux:** `identity_file = "/etc/tetherctl/keys/id_ed25519"` (o `/var/lib/<service-name>/keys/id_ed25519` con `--standard-paths`).
- **Windows:** `identity_file = "C:\\tetherctl\\keys\\id_ed25519"` (o `C:\\ProgramData\\<service-name>\\keys\\id_ed25519`). **Nunca `~` en servicios `SYSTEM`/`S4U`.**

```toml
[agent]
listen = "127.0.0.1:<CONTROL_PORT>"
control_port = <CONTROL_PORT>
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
tunnel_ports = [443, 8080, 22]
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
tunnel_ports = [443, 8080, 22]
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

- **Caso 1 (Linux → Linux):**
  - **Interno:** `install.sh --system --yes` → `tetherctl --config ... setup [--standard-paths --service-name tetherctl-lab1] --token-file <tok> --key-from <id> --system --yes`.
  - **Externo:** `tetherctl --config ~/ctrl/tether.toml setup-controller --endpoint endpoint-interno --vps <VPS_IP>:<SSH_PORT> --identity ~/.ssh/id_ed25519 --remote-bind 127.0.0.1:<REMOTE_BIND_PORT> [--install-service]` + `TETHER_AGENT_TOKEN=<TOKEN>`.
- **Caso 2 (Windows → Linux):**
  - **Interno Windows (PowerShell Admin):** `install.ps1 -System` → `tetherctl.exe --config C:\tetherctl\tether.toml setup --token-file C:\temp\tok.txt --key-from C:\temp\id_ed25519 --system --yes` (crea ACLs `icacls`, exclusión Defender, variables `Machine` y tarea `TetherCtl-Agent` `BootTrigger`/`S4U`; no instala perfil duplicado).
  - **Externo Linux:** igual al Caso 1.
- **Caso 3 (Windows → Windows):**
  - **Interno Windows:** igual al Caso 2.
  - **Externo Windows:** `install.ps1` → `tetherctl.exe --config %USERPROFILE%\ctrl\tether.toml setup-controller --endpoint endpoint-interno --vps <VPS_IP>:<SSH_PORT> --identity C:\Users\<u\>\.ssh\id_ed25519 --install-service` (o `attach -p ... --wait` si puntual).
- **Caso 4 (Linux → Windows):**
  - **Interno Linux:** igual al Caso 1. **Externo Windows:** igual al Caso 3.

---

### Caso 5 (`PRU-005`) — Endpoint Linux preconfigurado en sede remota (clásico `/etc/tetherctl`)

1. BIOS `Restore on AC Power Loss = Power On`; SO `sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target` y `sudo timedatectl set-ntp true`.
2. Instalar binario global (`/usr/local/bin/tetherctl`), generar llave en `/etc/tetherctl/keys/id_ed25519` (`chmod 600`), añadir pública al VPS, pre-poblar `/etc/tetherctl/known_hosts` con `ssh-keyscan -p <SSH_PORT> -H <VPS_IP>` (`chmod 644`).
3. Ejecutar `sudo tetherctl --config /etc/tetherctl/tether.toml setup --token-file /tmp/tok --system --yes` (aplica `0600` al drop-in `systemd`, corre `doctor --skip-network` e instala únicamente `tetherctl-agent.service`).
4. Confirmar offline: `sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual --json`.

---

### Caso 6 — Despliegue a ciegas con `--standard-paths` y validación `validate_deployment.sh` (`v0.5.2`)

#### Procedimiento exacto en el endpoint Linux preconfigurado
```bash
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
sudo timedatectl set-ntp true
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes

# Pre-poblar known_hosts en fuente temporal antes de setup:
ssh-keyscan -p 443 -H <VPS_IP> >> /tmp/known_hosts_src
ssh-keyscan -p 8080 -H <VPS_IP> >> /tmp/known_hosts_src

sudo tetherctl --config /tmp/tether.toml setup \
  --standard-paths \
  --service-name tetherctl-lab1 \
  --token-file /tmp/agent.token.src \
  --key-from /tmp/id_ed25519 \
  --system --yes --json

# Borrar archivos temporales de origen:
rm -f /tmp/tether.toml /tmp/agent.token.src /tmp/id_ed25519 /tmp/known_hosts_src

# Validar los 12 checks pre-despliegue:
sudo scripts/validate_deployment.sh --service-name tetherctl-lab1 --json
```

#### Tabla exacta de los 12 checks de `scripts/validate_deployment.sh`
| # | `name` | Condición para `PASS` (exit `0` solo si 12/12 `PASS`; exit `1` si >= 1 `FAIL`) |
| --- | --- | --- |
| 1 | `service_enabled` | `systemctl is-enabled <service-name>.service` == `enabled` |
| 2 | `service_state` | `systemctl is-active <service-name>.service` == `inactive` o `activating` (pre-despliegue sin red destino) |
| 3 | `config_permissions` | `<data_dir>/tether.toml` existe y `stat -c "%a"` == `600` |
| 4 | `key_permissions` | `<data_dir>/keys/id_ed25519` existe y `stat -c "%a"` == `600` |
| 5 | `token_permissions` | `<data_dir>/agent.token` existe, no vacío y `stat -c "%a"` == `600` |
| 6 | `known_hosts` | `<data_dir>/known_hosts` existe, no vacío y `stat -c "%a"` == `644` |
| 7 | `no_legacy_units_or_etc` | No existe `/etc/tetherctl` ni archivos `*tetherctl*` en `/etc/systemd/system/` distintos de `<service-name>.service*` |
| 8 | `doctor_offline` | `doctor --skip-network --json` retorna `"ok": true` con `config: pass`, `identity_file: pass`, `known_hosts: pass|warn` |
| 9 | `sleep_targets_masked` | `sleep.target`, `suspend.target`, `hibernate.target`, `hybrid-sleep.target` todos en `masked` |
| 10 | `profile_defaults` | `tether.toml` tiene `keepalive_jitter_secs >= 15`, `check_interval_secs >= 60` y `tunnel_ports` contiene `443` |
| 11 | `diag_collect` | `diag collect --reason manual --json` genera `<data_dir>/state/diag/<safe_profile>-latest.json` legible y no vacío |
| 12 | `no_legacy_home_or_unit_files` | Sin archivos `tetherctl*` residuales en `$HOME` ni unidades `tetherctl*` ajenas en `/etc/systemd/system/` |

#### Matriz de incógnitas de red en despliegue a ciegas (defendidas por diseño / `diag`)
| Incógnita en el sitio destino | Cómo reacciona `tetherctl` | Cómo se diagnostica / remedia |
| --- | --- | --- |
| **Sin DHCP o requiere IP estática** | `ExecStartPre=-` cede en 30s (`exit 0`), `agent` inicia, `diag` guarda snapshot offline con `links`/`dhcp_hints`/`nmcli`. | Al recuperar el equipo: Nivel 3 USB (`diag export` → `links`/`dhcp_hints`); configurar IP estática en el SO y reenviar. |
| **802.1X / Port Security / VLAN aislada** | Enlace UP pero sin salida ni ruta a `<INTERNAL_TARGET_IP>`; `diag` captura `nmcli` y `routes`. | Nivel 1 si sale al VPS (`remote network` + `probe-target`) o Nivel 3 si tampoco hay salida al VPS. |
| **FortiGate bloquea `:8080`, permite `:443` o `:22`** | Tanto el perfil como `[agent].tunnel_ports` rotan `[443, 8080, 22]` automáticamente hasta enlazar por el puerto permitido. | Transparente; `status --json` muestra `active_tunnel_port`. |
| **VLAN sin DNS split-horizon interno** | `agent` sube `-R 9010`; `doctor` remoto marca `dns_internal: fail`. | Nivel 1 remoto: `remote set-local-bind -p <p> --bind <INTERNAL_TARGET_IP>:80 --yes` + `remote reload-config --yes`. |

---

### Caso 7 — Topología `1 Interno -> N Externos` (Admin vs Solo Web + Multi-sede)

- **Administrador (tú):** usa `setup-controller` normal + `TETHER_AGENT_TOKEN`. En `/root/.ssh/authorized_keys` del VPS su llave lleva:
  ```text
  restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>",permitopen="127.0.0.1:<CONTROL_PORT>" ssh-ed25519 <PUBKEY_ADMIN>
  ```
- **Invitado Solo Web (N equipos Linux o Windows concurrentes):** usa `setup-controller --web-only [--install-service]`. No recibe `TETHER_AGENT_TOKEN` ni `[endpoints.*]`. En el VPS su llave individual lleva:
  ```text
  restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>" ssh-ed25519 <PUBKEY_GUEST>
  ```
  - **Revocación instantánea:** eliminar la línea de su llave pública en `/root/.ssh/authorized_keys` del VPS revoca al invitado al instante sin afectar al endpoint interno ni a otros invitados.
- **Múltiples sedes en el mismo VPS:** asigna puertos separados en loopback por sede (`9000/9010` para Sede 1, `9001/9011` para Sede 2) y `token_env` distintos (`TETHER_AGENT_TOKEN_SEDE1`, `TETHER_AGENT_TOKEN_SEDE2`).

---

### Árbol de diagnóstico en 4 niveles, Mantenimiento acotado (`maint`/JEA), Salvavidas USB y Propuestas `v0.6.0`

1. **Nivel 1 — Canal de control vivo (`remote status` responde):**
   - Ejecuta `remote doctor`, `remote probe-target`, `remote network`, `remote logs --tail 80`.
   - Aplica remediación exacta con `allow_remote_admin = true` y `--yes` (`set-local-bind`, `set-profile-option`, `reload-config`, `forget-host-key`, `restart-profile`, `restart-agent`, `install-service`, `remote update`).
2. **Nivel 2 — Canal caído, acceso SSH administrativo al VPS disponible:**
   - En el VPS: `ss -tlnp | grep -E '9000|9010'` y `sshd -T | grep -i clientalive`. Si hay sesión zombi reteniendo puertos, matar ese `sshd-session` puntual y corregir `ClientAliveInterval 15`.
3. **Nivel 2B — Acceso de mantenimiento acotado al estado de conexión (`maint` en Linux / JEA en Windows):**
   - **Instalación en Linux Mint:** `sudo bash scripts/setup_maint_ssh.sh --service-name <N> [--authorized-key <pub>]`. Crea usuario `maint` sin shell root, `/etc/sudoers.d/tether-maint` (`0440`, validado con `visudo -c`), `98-tether-maint.conf` (`sshd`) y wrapper `/usr/local/bin/tetherctl-edit-config`. Desinstalación: `--uninstall [--remove-user]`.
   - **Contratos para agentes operando vía `maint`:**
     - Inspección: `sudo ls -la /var/lib/<N>/state/` | `logs/` | `keys/`, `sudo stat ...`, `sudo du -sh ...`, `sudo journalctl -u <N>.service -n 100 --no-pager`.
     - Reparación y actualización atómica nativa: `sudo tetherctl --config /var/lib/<N>/tether.toml repair [--reset-known-hosts] --yes` (o `--dry-run --json`), `sudo tetherctl --config /var/lib/<N>/tether.toml rotate-log`, `sudo tetherctl update --check --json` / `sudo tetherctl update --yes`.
     - Backup/borrado manual acotado (sin wildcards `*`, compatible con `sudo` y `sudo-rs`): `sudo mv /var/lib/<N>/known_hosts ...bak`, `sudo mv /var/lib/<N>/state/agent.json ...bak`, `sudo rm -f /var/lib/<N>/logs/tetherctl.log.1`.
     - Edición de `tether.toml` / `override.conf`: **únicamente** `sudo tetherctl-edit-config <ruta>` (valida con `doctor --skip-network --json` y revierte si falla). Nunca intentar `nano`/`vim` directos ni rutas fuera de `${DATA_DIR}/tether.toml`.
   - **Equivalente Windows:** priorizar RPC `tetherctl remote *`; como fallback de archivos usar JEA (`scripts/setup_maint_jea.ps1 -ServiceName TetherCtl-Agent`, modo `ConstrainedLanguage`).
4. **Nivel 3 — Sin canal ni salida (Salvavidas físico USB al recuperar el equipo):**
   ```bash
   sudo TETHER_DATA_DIR=/var/lib/tetherctl-lab1 tetherctl --config /var/lib/tetherctl-lab1/tether.toml diag show --latest --json
   sudo TETHER_DATA_DIR=/var/lib/tetherctl-lab1 tetherctl --config /var/lib/tetherctl-lab1/tether.toml diag export --out /media/usb/diag-lab1.tar.gz
   # En equipo de análisis:
   tetherctl diag import --in /media/usb/diag-lab1.tar.gz --json
   ```

#### Propuestas técnicas documentadas para `v0.6.0` (backlog RPC de reparación acotada)
- Verbos JSON-RPC acotados a `resolve_base_data_dir()` (sin shell): `files_ls`, `file_show` (sanitizado, nunca `keys/` ni `agent.token`), `file_backup`, `file_restore`, `file_delete` (solo `.bak` y `.lock` huérfanos), `repair` y `rotate_log` remotos.
- CLI `tetherctl remote files-ls|file-show|file-backup|file-restore|file-delete|repair|rotate-log` con `--yes` obligatorio y auditoría en `state/audit.log`.
- Indicador visual de *drift* entre `state/<p>.json` y `state/agent.json` en la tarjeta **`Estado del Enlace y VPS`** de la TUI.

#### Desmontaje limpio completo
1. **Controladores externos:** `tetherctl --config <ctrl.toml> uninstall-service --profile <e>-local` y `clean --all --yes`.
2. **Endpoint interno:**
   ```bash
   sudo tetherctl uninstall-service --agent --service-name <N> --system
   sudo TETHER_DATA_DIR=/var/lib/<N> tetherctl clean --all --yes
   sudo TETHER_DATA_DIR=/var/lib/<N> tetherctl diag clear --all --yes
   ```
3. **VPS y secretos:** retirar llaves de `/root/.ssh/authorized_keys`, borrar `/etc/systemd/system/<N>.service.d/override.conf` o `/var/lib/<N>/agent.token`, rotar `TETHER_AGENT_TOKEN` y destruir VPS efímero (`cloud destroy --yes --force`).

---

### Troubleshooting exhaustivo por síntoma

| Síntoma / Error | Causa raíz exacta | Acción de remediación |
| --- | --- | --- |
| `status --json` muestra `reconnecting` + `stderr_tail: ExitOnForwardFailure: tcpip-forward rechazado`, pero en VPS ya responde `:9000` | Dos supervisores compitiendo por el mismo `remote_bind` (instalaste `--agent` + `--profile <p>`), o `sshd-session` zombi | Retira el servicio redundante: `uninstall-service --profile <p> --system`; deja solo `--agent`. En el VPS verifica `ClientAliveInterval 15`. |
| Cambio Ethernet ↔ Wi-Fi deja `remote` en timeout handshake | `ClientAliveInterval 0` en VPS mantuvo sesión vieja reteniendo `:9000`/`:9010` | En VPS fija `ClientAliveInterval 15`, `ClientAliveCountMax 3` (`sshd -t && systemctl reload ssh`) y termina el `sshd-session` zombi puntual. |
| `install-service --profile <p>` devuelve `-32002` | Guardia anti-duplicados porque `<p>` está en `[agent].profiles` | Instala `--agent --system` en lugar de `--profile <p>`. |
| `setup --standard-paths` falla con "ya contiene archivos ajenos" | Carpeta `/var/lib/<N>/` ya existía sin `.tetherctl-managed` | Elige otro `--service-name` o añade `--force`. |
| `doctor`: `agent_token_file` FAIL (`Permisos inseguros` o `vacío`) | `agent.token` o `TETHER_AGENT_TOKEN_FILE` no tiene `0600`/`0400` (o tiene `Everyone`/`Users` en Windows) o está vacío | `chmod 600` en Linux o `icacls ... /inheritance:r /grant:r "SYSTEM:(F)" "Administrators:(F)"` en Windows; rellena el token. |
| Agente `-R 9010` rechazado en VPS | Falta `permitlisten="127.0.0.1:9010"` en `/root/.ssh/authorized_keys` | Añade `permitlisten="127.0.0.1:9010"` junto al puerto de datos. |
| Invitado `--web-only` obtiene `administratively prohibited` en `attach` | Falta `permitopen="127.0.0.1:9000"` para su llave pública en el VPS | Pega la línea exacta que imprimió `setup-controller --web-only` en `/root/.ssh/authorized_keys` del VPS. |
| `KeyChanged` / `ALERTA MITM` en `known_hosts` | VPS recreado con misma IP | Verifica huella y ejecuta `remote forget-host-key --host <VPS_IP> --yes` (o `ssh-keygen -R`). |
| `= : El término '=' no se reconoce` en PowerShell | `powershell -Command "$s = ..."` dentro de otro PowerShell | Usa ruta directa `"$env:TEMP\install-tetherctl.ps1"` sin variables intermedias. |

---

### Apéndice del laboratorio (`PRU-005`, datos reales de referencia)

> **Advertencia:** valores concretos de prueba autorizada. En configuraciones públicas o plantillas usa siempre marcadores (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<TOKEN>`).

| Parámetro | Valor (`PRU-005`) | Notas |
| --- | --- | --- |
| **VPS Relay** | `149.28.100.218` | Ubuntu 26.04 LTS, `sshd` en `22` y `8080`, `ClientAliveInterval 15`, `ufw allow 8080/tcp` |
| **Portal interno objetivo** | `http://172.31.75.151/visionweb/login.php` (`:80`) | HTTP sin TLS (`:443` rechazado internamente); `HTTP/1.1 200 OK`, `Server: Apache/2.2.26 (Unix)`, `X-Powered-By: PHP/5.1.6` |
| **Hostname interno** | `eliseo.defensoria.gov.co` → `172.31.75.151` | DNS split-horizon interno |
| **Perímetro público** | `170.246.113.163/26` | `:80` y `:443` en timeout desde Internet; no es ruta de acceso |
| **Puertos `tetherctl`** | `ssh_port = 8080`, `remote_bind = 127.0.0.1:9000`, `control_port = 9010`, externo `local_bind = 127.0.0.1:8080` | `-R 127.0.0.1:9000:172.31.75.151:80` + `-R 127.0.0.1:9010:127.0.0.1:9010` + `-L 8080:127.0.0.1:9000` |
| **Modo de vida** | `cloud_ttl_hours = 0`, `auto_destroy_on_stop = false` | Persistente; controlador externo Fedora con `tetherctl-guajira-local.service` (`systemd --user`, `Linger=yes`) |

---

## 8. Arquitectura de módulos (`src/` y `scripts/`), invariantes de seguridad y guía para agentes desarrolladores

```text
scripts/
├── install.sh                 # Instalador verificado SHA-256 + reemplazo atómico (Linux x86_64)
├── install.ps1                # Instalador verificado SHA-256 + hot-replace + Defender (Windows x86_64)
├── setup_maint_ssh.sh         # Acceso de mantenimiento acotado maint + /etc/sudoers.d/tether-maint (Linux)
├── tetherctl-edit-config.sh   # Wrapper restringido con doctor --skip-network y rollback (Linux)
├── setup_maint_jea.ps1        # Endpoint PowerShell JEA ConstrainedLanguage para mantenimiento (Windows)
└── validate_deployment.sh     # Validación pre-despliegue de 12 checks FHS/ACL (--standard-paths)

src/
├── main.rs        # Entrypoint CLI, arranque zero-config en TUI, logger rotativo y despacho
├── cli.rs         # Subcomandos clap (derive) y ayudas --help
├── config.rs      # Esquema TOML estricto (#[serde(deny_unknown_fields)]) y validación
├── setup.rs       # setup [--standard-paths] [--service-name] [--force] y setup-controller [--web-only] [--install-service]
├── rpc.rs         # Framing JSON-RPC 2.0 (4 MiB), TETHER_AGENT_TOKEN_FILE, check_token_file_security y comparación constante
├── agent.rs       # Daemon agent, canal -R con tunnel_ports failover, remediación RPC (rate limit 10/min) y audit.log
├── remote.rs      # Cliente remote vía SSH -L y JSON-RPC
├── diag.rs        # Recolector offline Linux/Windows state/diag/, exportación tar.gz/zip y SHA-256
├── cloud.rs       # Trait Provider + VultrProvider, cloud-init endurecido, tags, max_cost_usd, reap, DuckDNS
├── ssh.rs         # russh (-N únicamente), ssh-agent, jitter, timeouts, ProxyCommand y fallback tunnel_ports
├── supervisor.rs  # Lockfile state/<p>.lock, watchdog TCP 20s desacoplado de HTTP, backoff ±20%, attach, doctor, clean
├── health.rs      # Sonda HTTP/TCP sin cuerpo ni cookies + sanitización URLs/textos
├── report.rs      # Generador Markdown/JSON + SHA-256 + fila registro_pruebas.md
├── service.rs     # validate_service_name, systemd (ExecStartPre=-, auto-linger) y Windows Task Scheduler XML S4U
└── tui.rs         # Interfaz ratatui completa (Paleta 27 cmds, DiagViewer, RemoteAdminEditor, ServiceWizard)
```

### Invariantes de seguridad y calidad para agentes que modifiquen código
1. **Invariantes de seguridad:** SSH estrictamente `-N` (jamás shell ni exec), solo llave/`ssh-agent`, tokens únicamente en env/`TETHER_AGENT_TOKEN_FILE`/keyring (jamás en `tether.toml` ni en logs/errores/reportes), `#[serde(deny_unknown_fields)]`, `authorized_keys` cloud con `restrict,port-forwarding,permitlisten`, health/`probe_target` sin cuerpo ni cookies (`Server`/`X-Powered-By`/`Content-Type`), escritura atómica `.tmp` + `rename` en `0600` (o ACL `SYSTEM`/`Administrators`), logs `5 MiB × 3`.
2. **Checklist obligatorio de CI (`.github/workflows/release.yml`):**
   - Si tocaste `Cargo.toml`, ejecuta `cargo test` para actualizar `Cargo.lock` y luego **`cargo test --locked`**.
   - Revisa lints estrictos de `cargo clippy --all-targets -- -D warnings` (en particular en ramas `#[cfg(target_os = "windows")]` y `#[cfg(target_os = "linux")]`: usar `#[cfg_attr(...)]` para evitar `dead_code` o `unused_variables` multiplataforma, usar `.clamp(min, max)` en vez de `.min().max()`, evitar `result_large_err` y `> 7` argumentos).
   - Tras tocar scripts POSIX, ejecuta `bash -n` / `sh -n`.
   - Sincroniza siempre `README.md`, `tether.toml.example`, `docs/`, `CHANGELOG.md`, `MEMORY.md` y la ayuda interna de `src/cli.rs` / `src/tui.rs` según la tabla de [`../AGENTS.md`](../AGENTS.md).

---

**Anterior:** [← Capítulo 8: Troubleshooting y FAQ](08-troubleshooting-y-faq.md) | **Portada:** [README.md →](../README.md)
