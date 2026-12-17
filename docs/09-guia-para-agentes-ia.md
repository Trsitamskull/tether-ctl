# Capítulo 9 — Manual completo para Agentes de IA y automatización (`tetherctl v0.4.0`)

Este documento es una **guía autocontenida e inequívoca** diseñada para que cualquier agente de IA o script de automatización pueda instalar, configurar, operar, diagnosticar, remediar y desmontar **`tetherctl`** en **Linux (`x86_64`)** y **Windows (`x86_64`)** cubriendo **todos los escenarios de laboratorio**, sin ambigüedades y preservando todas las invariantes de seguridad del repositorio.

> **Nota para colaboradores de código:** antes de modificar el código fuente de `tether-ctl`, lee también [`../AGENTS.md`](../AGENTS.md) y [`../MEMORY.md`](../MEMORY.md) (regla obligatoria de sincronizar documentación externa y ayuda interna `--help`/TUI con cada cambio).

---

## Tabla de contenidos

1. [Reglas operativas obligatorias para agentes](#1-reglas-operativas-obligatorias-para-agentes)
2. [Instalación completa en Linux y Windows (online y offline USB)](#2-instalación-completa-en-linux-y-windows-online-y-offline-usb)
3. [Esquema completo de `tether.toml` y variables `TETHER_*`](#3-esquema-completo-de-tethertoml-y-variables-tether_)
4. [Referencia exhaustiva de comandos CLI y salida JSON](#4-referencia-exhaustiva-de-comandos-cli-y-salida-json)
5. [Protocolo JSON-RPC 2.0 (`agent` ↔ `remote`) y contratos en disco (`0600`)](#5-protocolo-json-rpc-20-agent--remote-y-contratos-en-disco-0600)
6. [Playbooks completos de todos los casos de laboratorio](#6-playbooks-completos-de-todos-los-casos-de-laboratorio)
   - [6.1 Preparación del VPS Relay (manual y `cloud create`)](#61-preparación-del-vps-relay-manual-y-cloud-create)
   - [6.2 Matriz 2×2: Casos 1–4 (Linux/Windows Interno ↔ Externo)](#62-matriz-22-casos-14-linuxwindows-interno--externo)
   - [6.3 Caso 5 (`PRU-005`): Endpoint Linux preconfigurado en sede remota por Ethernet](#63-caso-5-pru-005-endpoint-linux-preconfigurado-en-sede-remota-por-ethernet)
   - [6.4 Árbol de diagnóstico en 3 niveles, remediaciones y Salvavidas USB](#64-árbol-de-diagnóstico-en-3-niveles-remediaciones-y-salvavidas-usb)
   - [6.5 Desmontaje limpio completo](#65-desmontaje-limpio-completo)
   - [6.6 Troubleshooting por síntoma](#66-troubleshooting-por-síntoma)
   - [6.7 Apéndice: Ejemplo del laboratorio (`PRU-005`, datos reales de referencia)](#67-apéndice-ejemplo-del-laboratorio-pru-005-datos-reales-de-referencia)
7. [Operación en la TUI (guía para asistir a humanos)](#7-operación-en-la-tui-guía-para-asistir-a-humanos)
8. [Arquitectura de módulos (`src/`) e invariantes de seguridad](#8-arquitectura-de-módulos-src-e-invariantes-de-seguridad)

---

## 1. Reglas operativas obligatorias para agentes

1. **Nunca invoques `tetherctl` sin subcomando en entornos sin TTY:** sin argumentos lanza la TUI a pantalla completa (y si no hay `tether.toml` abre el wizard interactivo). Pasa siempre un subcomando explícito o `--no-tui`.
2. **Usa `--json` siempre que exista:** `status`, `health`, `doctor`, `diag collect|show|export|import`, `cloud status|list|reap`, `session start`, `remote *`.
3. **Usa `--yes` (y `--force` donde aplique) en acciones destructivas o administrativas:**
   - Local: `cloud destroy --yes [--force]`, `cloud recreate --yes`, `cloud reap --yes`, `clean --yes`, `diag clear --yes`.
   - Remoto: `remote destroy-cloud --yes`, `remote reload-config --yes`, `remote set-local-bind --yes`, `remote set-profile-option --yes`, `remote restart-profile --yes`, `remote restart-agent --yes`, `remote install-service --yes`, `remote uninstall-service --yes`, `remote forget-host-key --yes`. Sin `--yes` el agente rechaza con `-32002`.
4. **Usa `--dry-run` antes de `install-service`:** verifica primero la unidad `systemd` o XML `schtasks` generada.
5. **Usa `--skip-network` (`--offline`) en `doctor` al preconfigurar:** valida sintaxis TOML, llaves y `known_hosts` sin exigir red al sitio final.
6. **Códigos de salida estándar:**
   - `0`: éxito (`doctor` PASS/WARN, `diag collect` completado incluso sin conectividad).
   - `1`: error de configuración (`deny_unknown_fields`), fallo de red/API/SSH, token rechazado (`-32001`), acción prohibida (`-32002`), o `doctor` con al menos un check `FAIL`.
   - `2`: `tetherctl health` ejecutado correctamente cuando el destino HTTP devuelve error o no responde.
7. **Regla crítica de facturación Cloud:** **apagar un VPS NO detiene el cobro; solo destruir (`cloud destroy` / `cloud reap`) detiene el cobro.** Al finalizar pruebas efímeras verifica `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether`.
8. **Regla de marcadores vs Apéndice:** usa marcadores (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<TOKEN>`) en configuraciones genéricas; no subas IPs internas o tokens reales a repositorios públicos.

---

## 2. Instalación completa en Linux y Windows (online y offline USB)

`tetherctl` es un **único binario estático** sin Python, Node, Git Bash ni `ssh.exe` (usa `russh` embebido en Rust puro).

### 2.1 Linux (`x86_64`, musl estático)

#### A. Instalador verificado `install.sh` (recomendado, verifica `SHA256SUMS.txt`)
```bash
# Usuario actual (~/.local/bin/tetherctl):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --yes

# Global del sistema (/usr/local/bin/tetherctl — necesario para servicios systemd --system):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes

# Opciones de install.sh:
#   --version v0.4.0       Fija tag específico
#   --dir /ruta/bin        Directorio personalizado
#   --from-dir /media/usb  Instala offline usando tetherctl-linux-x86_64.tar.gz + SHA256SUMS.txt locales
#   --uninstall [--system] Elimina el binario sin tocar tether.toml
```

#### B. Paquetes nativos `.deb` y `.rpm`
```bash
VER="0.4.0"
# Ubuntu / Debian:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl_${VER}_amd64.deb"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo dpkg -i "tetherctl_${VER}_amd64.deb"

# Fedora / RHEL / Rocky:
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl-${VER}-1.x86_64.rpm"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo dnf install -y "./tetherctl-${VER}-1.x86_64.rpm"
```

#### C. Offline desde USB o compilación desde código fuente
```bash
# Offline USB (la carpeta debe contener tetherctl-linux-x86_64.tar.gz + SHA256SUMS.txt):
sudo sh /media/usb/tetherctl/install.sh --from-dir /media/usb/tetherctl --system --yes

# Desde fuente (requiere Rust >= 1.89):
git clone https://github.com/Trsitamskull/tether-ctl.git && cd tether-ctl
cargo build --release --locked
sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl
```

#### D. Verificación post-instalación y permisos de llaves en Linux
```bash
tetherctl --version
sudo mkdir -p /etc/tetherctl/keys
sudo chmod 700 /etc/tetherctl/keys
# Cualquier llave privada debe tener permisos 0600:
sudo chmod 600 /etc/tetherctl/keys/id_ed25519
```

---

### 2.2 Windows 10 / 11 / Server (`x86_64`, MSVC `+crt-static`)

#### A. Instalador verificado `install.ps1` (verifica `SHA256SUMS.txt` con `Get-FileHash`)
```powershell
# Por usuario (%LOCALAPPDATA%\Programs\tetherctl):
irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex

# Global en C:\tetherctl\ + PATH Machine (PowerShell como Administrador — requerido para servicios S4U):
$s = Join-Path $env:TEMP "install-tetherctl.ps1"
Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile $s
& $s -System

# Offline desde USB (-FromDir requiere tetherctl-windows-x86_64.zip + SHA256SUMS.txt):
& "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System

# Desinstalar sin tocar tether.toml:
& $s -Uninstall -System
```

#### B. Endurecimiento obligatorio en Windows (SmartScreen, Defender, `icacls` y variables de máquina)
```powershell
# 1. Desbloquear binario descargado y excluir carpeta de Windows Defender:
Unblock-File -Path "C:\tetherctl\tetherctl.exe"
Add-MpPreference -ExclusionPath "C:\tetherctl"

# 2. Llave privada sin passphrase en ruta absoluta (NUNCA usar ~ en servicios SYSTEM/S4U):
New-Item -ItemType Directory -Force -Path "C:\tetherctl\keys" | Out-Null
ssh-keygen -t ed25519 -N '""' -f "C:\tetherctl\keys\id_ed25519"
icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"

# 3. Variables de entorno a nivel Machine (visibles tras reiniciar sin sesión interactiva):
setx /M TETHER_AGENT_TOKEN "<TOKEN>"
setx /M TETHER_CONFIG "C:\tetherctl\tether.toml"
$env:TETHER_AGENT_TOKEN = "<TOKEN>"
$env:TETHER_CONFIG = "C:\tetherctl\tether.toml"

# 4. Verificar:
C:\tetherctl\tetherctl.exe --version
```

#### C. Compilación desde fuente en Windows
```powershell
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --locked --target x86_64-pc-windows-msvc
New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
Copy-Item target\x86_64-pc-windows-msvc\release\tetherctl.exe C:\tetherctl\tetherctl.exe
```

---

## 3. Esquema completo de `tether.toml` y variables `TETHER_*`

Todas las estructuras de [`src/config.rs`](../src/config.rs) aplican `#[serde(deny_unknown_fields)]`: cualquier clave desconocida (`password`, `api_key`, etc.) provoca error inmediato de parseo.

### 3.1 Semántica crítica de `local_bind` y `remote_bind`

| Modo | Dónde corre | Significado exacto de `local_bind` | Significado exacto de `remote_bind` | Equivalente OpenSSH `-N` |
| --- | --- | --- | --- | --- |
| `"reverse"` (`-R`) | Endpoint interno | **Destino TCP alcanzable DESDE el endpoint interno** (IP interna o hostname DNS split-horizon, ej. `<INTERNAL_TARGET_IP>:80` o `<INTERNAL_HOSTNAME>:80`) | Bind en loopback del VPS (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<PORT> <user>@<VPS_IP>` |
| `"local"` (`-L`) | Controlador externo | Socket local escuchando en tu estación (`127.0.0.1:<LOCAL_BIND_PORT>`) | Socket loopback del VPS que expone el endpoint remoto (`127.0.0.1:<REMOTE_BIND_PORT>`) | `ssh -p <SSH_PORT> -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> <user>@<VPS_IP>` |

### 3.2 Todos los bloques de `tether.toml`

- **`[cloud]` (opcional):** `provider = "vultr"`, `api_key_env = "TETHER_VULTR_API_KEY"`, `default_region = "mia"`, `default_plan = "vc2-1c-1gb"`, `default_os = "ubuntu-24.04"`, `ssh_key_path = "~/.ssh/id_ed25519.pub"`, `hourly_rate_usd = <f64 opcional>`.
- **`[agent]` (endpoint interno controlado):**
  - `listen = "127.0.0.1:9010"` (puerto > 0 obligatorio)
  - `control_port = 9010` (> 0)
  - `token_env = "TETHER_AGENT_TOKEN"`
  - `ssh_host = "auto"` (o IP/hostname del VPS) · `ssh_port = 22` · `ssh_user = "root"`
  - `identity_file` · `known_hosts_file` (si `identity_file` se omite usa `ssh-agent`)
  - `profiles = ["<perfil>"]`
  - `allow_remote_destroy = false`
  - `allow_remote_admin = false` (habilita RPCs administrativos seguros)
  - `remote_admin_allowlist = ["local_bind", "remote_bind", "health_url", "tunnel_ports", "check_interval_secs", "max_failures", "keepalive_jitter_secs"]` (**subconjunto validado contra lista dura**; cualquier otra clave es rechazada en `Config::validate()`)
  - `audit_log = true` (`state/audit.log`, `0600`)
  - `name = "local-agent"`
- **`[diag]` (captura automática offline):**
  - `enabled = true` · `on_fail = true` · `max_snapshots = 5` (`>= 1`) · `interval_secs = 60` (`>= 10`) · `include_system_info = true` · `max_snapshot_bytes = 262144` (`>= 4096`)
- **`[endpoints.<nombre>]` (controlador externo; alias heredado `[remote_endpoints.<nombre>]`):**
  - `vps_host` (alias `ssh_host`, obligatorio) · `vps_port = 22` (alias `ssh_port`) · `vps_user = "root"` (alias `ssh_user`)
  - `identity_file` · `known_hosts_file` · `control_port = 9010` · `token_env = "TETHER_AGENT_TOKEN"`
- **`[profiles.<nombre>]`:**
  - `mode` (`"local"` | `"reverse"`) · `ssh_host` (`"<VPS>"` o `"auto"`) · `ssh_port = 22` · `tunnel_port` / `tunnel_ports = [8080, 443, 22]` · `ssh_user` · `identity_file` · `known_hosts_file`
  - `local_bind` (`host:port`, soporta IPv4/IPv6 o hostname) · `remote_bind` (`host:port`)
  - `health_url` (default `http://<local_bind>/`) · `check_interval_secs = 20` · `max_failures = 3` · `keepalive_jitter_secs = 0` · `proxy_command` · `backend = "russh"` (`"russh"` | `"openssh"`)
  - `cloud_ttl_hours = 0` (`0` persistente, `> 0` efímero) · `auto_destroy_on_stop = false` · `max_cost_usd = None` · `label_prefix = "tether"` · `cloud_region` · `cloud_plan` · `cloud_os` · `remote_agent` · `duckdns_domain`

### 3.3 Variables de entorno `TETHER_*`

| Variable | Función | Default |
| --- | --- | --- |
| `TETHER_CONFIG` | Ruta alternativa a `tether.toml` | `tether.toml` |
| `TETHER_PROFILE` | Perfil por defecto si se omite `--profile` | _(ninguno)_ |
| `TETHER_LOG` | Nivel de log (`error`, `warn`, `info`, `debug`, `trace`) | `info` |
| `TETHER_AGENT_TOKEN` | Secreto compartido para `agent` / `remote` (o keyring servicio `"tetherctl"`) | _(obligatorio en `agent`/`remote`)_ |
| `TETHER_VULTR_API_KEY` | Token Vultr API v2 (o keyring `"tetherctl"`) | _(obligatorio para `cloud`)_ |
| `TETHER_OWNER` | Añade tag `owner:<valor>` al crear VPS en Vultr | _(ninguno)_ |
| `TETHER_PURPOSE` | Añade tag `purpose:<valor>` al crear VPS en Vultr | _(ninguno)_ |
| `TETHER_DUCKDNS_TOKEN` | Token DuckDNS para `cloud update-dns` | _(opcional)_ |
| `TETHER_STATE_DIR` | Carpeta raíz alternativa para `state/`, `diag/`, `audit.log` y `logs/` | Datos locales del SO |

---

## 4. Referencia exhaustiva de comandos CLI y salida JSON

Flags globales antes del subcomando: `--config <PATH>`, `--log <LEVEL>`, `--no-tui`.

### 4.1 Túneles, preflight, reportes y ciclo de vida local
- `tetherctl tui` (o sin subcomando en TTY): abre TUI interactiva completa.
- `tetherctl init [--out tether.toml]`: asistente CLI guiado.
- `tetherctl up --profile <p>`: levanta y supervisa `-L`/`-R` en modo `-N` con backoff `3,5,10,20,30s` (±20% jitter) y watchdog `20s` × `3`.
- `tetherctl attach --profile <p> [--wait] [--timeout 120]`: verifica con `direct-tcpip` que `<vps>:<remote_bind>` escucha antes de levantar `-L`.
- `tetherctl status [--profile <p>] [--json] [--tui] [--refresh-secs 2]`: tabla o JSON de perfiles.
- `tetherctl health --profile <p> [--json]`: código HTTP, latencia y cabeceras `Server`/`X-Powered-By`/`Content-Type` únicamente.
- `tetherctl doctor --profile <p> [--skip-network | --offline] [--json]`: preflight completo (`config`, `identity_file`, `known_hosts`, `dns`, `ssh_tcp`, `reverse_target`, `health_url`, `cloud_ttl`, `cloud_budget`); con `--skip-network` valida sin red.
- `tetherctl report --profile <p> [--out report.md] [--json out.json] [--no-probe] [--pru-id ID]`: reporte Markdown/JSON con `sanitized_payload_sha256` y `registro_pruebas_row`.
- `tetherctl clean [--profile <p> | --all] [--yes]`: borra estados/logs locales (no toca VPS).
- `tetherctl install-service [--profile <p> | --agent] [--watchdog] [--system] [--dry-run]`
- `tetherctl uninstall-service [--profile <p> | --agent] [--watchdog] [--system]`

### 4.2 Diagnóstico offline (`diag`)
- `tetherctl diag collect --profile <p> [--reason boot|fail|manual] [--out <dir>] [--json]`: captura snapshot completo aunque no haya Internet; nunca falla por falta de red.
- `tetherctl diag show [--profile <p>] [--latest] [--json]`: resumen `PASS/WARN/FAIL` y acciones sugeridas.
- `tetherctl diag export [--profile <p>] --out <archivo.tar.gz|.zip> [--json]`: empaqueta snapshots + `state/*.json` + `logs/tetherctl.log` + `state/audit.log` + `README.txt` + `SHA256SUMS.txt`.
- `tetherctl diag import --in <archivo> [--json]`: verifica todos los hashes SHA-256 e inspecciona snapshots exportados.
- `tetherctl diag clear [--profile <p> | --all] [--yes]`

### 4.3 Agente y control remoto (`agent` y todos los subcomandos `remote`)
- `tetherctl agent`: inicia daemon RPC + canal `-R` al VPS + supervisión de hijos `[agent].profiles`.
- **Lectura y control básico de túnel (`remote`):**
  - `remote list [--json]`
  - `remote [--endpoint <e>] status|start|stop|health --profile <p> [--json]`
  - `remote [--endpoint <e>] logs [--tail 50] [--json]`
  - `remote [--endpoint <e>] report --profile <p> [--pru-id PRU-005] [--json]`
  - `remote [--endpoint <e>] doctor --profile <p> [--json]`
  - `remote [--endpoint <e>] diag --profile <p> [--latest] [--collect] [--json]`
  - `remote [--endpoint <e>] diag pull --profile <p> --out <dir> [--json]`
  - `remote [--endpoint <e>] probe-target --profile <p> [--json]`
  - `remote [--endpoint <e>] network [--json]`
- **Administración remota (requiere `allow_remote_admin = true` + `--yes` + `audit.log` + `10 req/min`):**
  - `remote set-host --host <ip|dom> [--port <p>] [--profile <p>] [--json]`
  - `remote set-local-bind --profile <p> --bind <host:port> [--health-url <url>] --yes [--json]`
  - `remote set-profile-option --profile <p> --key <k> --value <v> --yes [--json]`
  - `remote reload-config --yes [--json]`
  - `remote restart-profile --profile <p> --yes [--json]`
  - `remote restart-agent --yes [--json]`
  - `remote install-service [--profile <p>] [--agent] [--system] --yes [--json]`
  - `remote uninstall-service [--profile <p>] [--agent] [--system] --yes [--json]`
  - `remote forget-host-key --host <VPS_IP> --yes [--json]`
- **Destrucción Cloud remota (requiere `allow_remote_destroy = true`):**
  - `remote destroy-cloud --profile <p> --yes [--json]`

### 4.4 Cloud Vultr (`cloud` y `session`)
- `tetherctl cloud create --profile <p> [--ttl <h>]` · `destroy --profile <p> [--yes] [--force]` · `recreate --profile <p> [--yes]` · `status [--json]` · `list [--prefix tether] [--json]` · `adopt --profile <p> --instance-id <ID>` · `reap [--prefix tether] [--yes]` · `watchdog --profile <p>` · `update-dns --profile <p>`
- `tetherctl session start --profile <p> [--fresh] [--ttl <h>] [--json]` · `session stop --profile <p> [--destroy]`

---

## 5. Protocolo JSON-RPC 2.0 (`agent` ↔ `remote`) y contratos en disco (`0600`)

- **Transporte y framing:** TCP sobre loopback (`-R <control_port>` en VPS + `-L` desde `remote`), JSON-lines delimitadas por `\n`, máximo `4 MiB` (`MAX_RPC_LINE_BYTES`).
- **Handshake obligatorio:** primer request `hello` con `{"protocol_version":"1.0","token":"<SECRET>"}`; token verificado en tiempo constante ([`src/rpc.rs`](../src/rpc.rs)).
- **Códigos de error RPC:**
  - `-32001` (`ERR_UNAUTHORIZED`): token faltante/inválido o intento de método antes de `hello`.
  - `-32002` (`ERR_FORBIDDEN`): `allow_remote_admin = false`, `allow_remote_destroy = false`, falta `confirmed: true` (`--yes`), clave fuera de `remote_admin_allowlist`, o rate limit `> 10 acciones/min`.
  - `-32601` (`ERR_METHOD_NOT_FOUND`): método desconocido.
  - `-32602` (`ERR_INVALID_PARAMS`): parámetros inválidos o error de validación TOML al recargar (en `reload_config`, si falla la validación atómica conserva intacto el TOML previo).
- **Esquemas persistidos en disco (escritura atómica `.tmp` + `rename`, permisos `0600` en Unix):**
  - `state/agent.json`: `{ name, listen, control_port, ssh_host, connected, pid, last_error, updated_at }`
  - `state/<perfil>.json`: `{ profile, mode, local_bind, remote_bind, ssh_host, ssh_port, active_tunnel_port, control_channel_connected, remote_endpoint_name, state, supervisor_pid, tunnel_pid, started_at, session_ended_at, updated_at, restart_count, consecutive_failures, last_health, latency_history, recent_errors }`
  - `state/diag/<perfil>-<UTC>.json` & `<perfil>-latest.json`: `{ timestamp, profile, mode, reason, tetherctl_version, config_sha256, host, checks, network, services, logs_tail, suggested_actions, summary_sha256, snapshot_sha256 }`
  - `state/audit.log` (`2 MiB × 3`): JSON lines `{ timestamp, agent, action, endpoint_peer, params_sanitized, ok, detail }`
  - `logs/tetherctl.log`: rotación `5 MiB × 3`

---

## 6. Playbooks completos de todos los casos de laboratorio

### 6.1 Preparación del VPS Relay (manual y `cloud create`)

#### Vía A — VPS existente configurado a mano (Ubuntu 24.04/26.04 o Debian, como `root`)
```bash
cat <<'EOF' > /etc/ssh/sshd_config.d/99-tether.conf
Port 22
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
ufw allow <SSH_PORT>/tcp && ufw reload
systemctl restart ssh || systemctl restart sshd
ss -tlnp | grep sshd
```
*(Si el VPS fue creado a mano en Vultr, al finalizar puedes destruirlo en el panel web o adoptarlo con `tetherctl cloud adopt --profile <p> --instance-id <UUID>` y destruirlo con `cloud destroy --yes --force`.)*

#### Vía B — VPS automático (`tetherctl cloud create`)
`cloud-init` ejecuta automáticamente lo anterior y restringe `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` cubriendo **`tunnel_ports`**, **`remote_bind`** y **`control_port`** (`9010`).

---

### 6.2 Matriz 2×2: Casos 1–4 (Linux/Windows Interno ↔ Externo)

| Caso | Endpoint Interno (`agent` + `reverse`) | Controlador Externo (`endpoints` + `local` + `attach`) |
| --- | --- | --- |
| **1. Linux → Linux** | `/usr/local/bin/tetherctl`, `/etc/tetherctl/keys/id_ed25519` (`0600`), `/etc/tetherctl/tether.toml`, `systemd` `--agent --system` + `--profile ... --system`, `Environment="TETHER_AGENT_TOKEN=..."` vía `systemctl edit` | `~/.ssh/id_ed25519`, `export TETHER_AGENT_TOKEN="<TOKEN>"`, `remote status --json`, `attach --wait --timeout 120`, `curl` / `report` |
| **2. Windows → Linux** | `C:\tetherctl\tetherctl.exe`, `Unblock-File`, `Add-MpPreference`, `C:\tetherctl\keys\id_ed25519` (`icacls` `SYSTEM:(R)` + usuario), `C:\tetherctl\known_hosts`, `setx /M TETHER_AGENT_TOKEN`, `install-service --agent --system` y `--profile ... --system` (`BootTrigger` + `S4U`) | Igual al Caso 1 (Linux) |
| **3. Windows → Windows** | Igual al Caso 2 (Windows Interno) | `C:\tetherctl\tetherctl.exe`, `setx` / `$env:TETHER_AGENT_TOKEN`, `doctor`, `remote status --json`, `attach --wait --timeout 120`, `curl.exe` |
| **4. Linux → Windows** | Igual al Caso 1 (Linux Interno) | Igual al Caso 3 (Windows Externo) |

**Equivalencia OpenSSH ↔ `tetherctl`:**
- `-R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<PORT>` ⇔ `[profiles.<rev>]` (`mode="reverse"`, `local_bind="<INTERNAL_TARGET_IP>:<PORT>"`, `remote_bind="127.0.0.1:<REMOTE_BIND_PORT>"`)
- `-L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT>` ⇔ `[profiles.<loc>]` (`mode="local"`) + `tetherctl attach --wait`
- `-R 127.0.0.1:<CONTROL_PORT>:127.0.0.1:<CONTROL_PORT>` ⇔ `tetherctl agent` automático con JSON-RPC + token

---

### 6.3 Caso 5 (`PRU-005`): Endpoint Linux preconfigurado en sede remota por Ethernet

#### Paso A — Preconfiguración del Linux antes de entregarlo al compañero
```bash
# 1. Hardware/SO: en BIOS activar "Restore on AC Power Loss = Power On" (opcional WoL).
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
sudo timedatectl set-ntp true

# 2. Instalar binario estático + generar llaves + pre-poblar known_hosts:
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system --yes
sudo mkdir -p /etc/tetherctl/keys && sudo chmod 700 /etc/tetherctl/keys
sudo ssh-keygen -t ed25519 -f /etc/tetherctl/keys/id_ed25519 -N "" -C "tetherctl-sede-remota"
sudo chmod 600 /etc/tetherctl/keys/id_ed25519
sudo ssh-keyscan -p <SSH_PORT> -H <VPS_IP> | sudo tee -a /etc/tetherctl/known_hosts
sudo chmod 644 /etc/tetherctl/known_hosts
# Copiar /etc/tetherctl/keys/id_ed25519.pub en /root/.ssh/authorized_keys del VPS (con permitlisten para 9000 y 9010 si restringes llaves).
```

Configurar `/etc/tetherctl/tether.toml` (`chmod 600`):
```toml
[agent]
listen = "127.0.0.1:<CONTROL_PORT>"
control_port = <CONTROL_PORT>
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
profiles = ["lab-remote-linux"]
allow_remote_destroy = false
allow_remote_admin = true
remote_admin_allowlist = [
  "local_bind", "remote_bind", "health_url", "tunnel_ports",
  "check_interval_secs", "max_failures", "keepalive_jitter_secs",
]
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
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
tunnel_ports = [8080, 443, 22]
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
local_bind = "<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>"
# Alternativa por DNS interno: local_bind = "<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>"
remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
backend = "russh"
cloud_ttl_hours = 0
auto_destroy_on_stop = false
label_prefix = "tether"
```

Validación offline e instalación persistente (`systemd` `--system`):
```bash
sudo chmod 600 /etc/tetherctl/tether.toml
sudo tetherctl --config /etc/tetherctl/tether.toml doctor --profile lab-remote-linux --skip-network --json
sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual

sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system --dry-run
sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
sudo tetherctl --config /etc/tetherctl/tether.toml install-service --profile lab-remote-linux --system

# Persistir token en systemd drop-in:
sudo mkdir -p /etc/systemd/system/tetherctl-agent.service.d
printf '[Service]\nEnvironment="TETHER_AGENT_TOKEN=<TOKEN>"\n' | sudo tee /etc/systemd/system/tetherctl-agent.service.d/override.conf >/dev/null
sudo chmod 600 /etc/systemd/system/tetherctl-agent.service.d/override.conf
sudo systemctl daemon-reload && sudo systemctl restart tetherctl-agent.service
# (Si usas servicio sin --system: sudo loginctl enable-linger <usuario>. No se requiere --watchdog porque cloud_ttl_hours=0.)
```

#### Paso B — Operación remota y verificación desde el Controlador Externo
Configurar en el externo `[endpoints.sede-remota]` + `[profiles.lab-http]` (`mode = "local"`, `remote_agent = "sede-remota"`):
```bash
export TETHER_AGENT_TOKEN="<TOKEN>"
tetherctl remote list --json
tetherctl remote --endpoint sede-remota status --json
tetherctl remote --endpoint sede-remota doctor --profile lab-remote-linux --json
tetherctl remote --endpoint sede-remota diag --profile lab-remote-linux --latest --json
tetherctl remote --endpoint sede-remota diag pull --endpoint sede-remota --profile lab-remote-linux --out ./diag-sede-remota --json
tetherctl remote --endpoint sede-remota probe-target --profile lab-remote-linux --json
tetherctl remote --endpoint sede-remota network --json

# Conectar túnel local esperando a que el remoto empuje remote_bind:
tetherctl attach --profile lab-http --wait --timeout 120

# Verificar HTTP y generar evidencia PRU-005:
tetherctl health --profile lab-http --json
tetherctl remote --endpoint sede-remota report --profile lab-remote-linux --pru-id PRU-005 --json
tetherctl report --profile lab-http --pru-id PRU-005 --out report-PRU-005.md --json report-PRU-005.json
```

---

### 6.4 Árbol de diagnóstico en 3 niveles, remediaciones y Salvavidas USB

1. **Nivel 1 — Canal de control vivo (`remote doctor` responde):**
   - `dns_internal` FAIL pero IP fija responde → `remote set-local-bind --profile lab-remote-linux --bind <INTERNAL_TARGET_IP>:80 --yes` + `remote reload-config --yes`.
   - IP fija falla pero hostname DNS interno resuelve → `remote set-local-bind --profile lab-remote-linux --bind <INTERNAL_HOSTNAME>:80 --yes` + `remote reload-config --yes`.
   - Puerto SSH al VPS bloqueado → `remote set-profile-option --profile lab-remote-linux --key tunnel_ports --value '[8080,443,22]' --yes` + `remote reload-config --yes`.
   - `known_hosts` con `KeyChanged` (tras reconstrucción autorizada del VPS) → `remote forget-host-key --host <VPS_IP> --yes`.
   - Bind ocupado → `remote restart-profile --profile lab-remote-linux --yes`.
2. **Nivel 2 — Canal caído, VPS alcanzable:** ejecutar en el VPS `ss -tlnp | grep <CONTROL_PORT>` para verificar si el agente interno logró salir. Si no aparece, el bloqueo está en enlace/DHCP/802.1X/firewall de la sede.
3. **Nivel 3 — Sin canal ni salida (Salvavidas físico USB al recuperar el equipo):**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml diag show --profile lab-remote-linux --latest
   sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual
   sudo tetherctl --config /etc/tetherctl/tether.toml diag export --profile lab-remote-linux --out /media/usb/diag-lab-remote-linux.tar.gz
   # Análisis posterior verificando SHA256SUMS.txt:
   tetherctl diag import --in /media/usb/diag-lab-remote-linux.tar.gz --json
   ```
   El paquete incluye `diag/*.json`, `state/*.json`, `logs/tetherctl.log`, `state/audit.log`, `README.txt` (checklist de los primeros 5 minutos) y `SHA256SUMS.txt`. En `registro_pruebas.md` documenta si la recuperación usó Nivel 1, 2 o 3.

---

### 6.5 Desmontaje limpio completo

```bash
# 1. Desde externo (opcional uninstall-service remoto si allow_remote_admin = true):
tetherctl remote --endpoint sede-remota stop --profile lab-remote-linux
# (Detener attach local con Ctrl+C o session stop)

# 2. En el endpoint entregado:
sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --profile lab-remote-linux --system
sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --agent --system
sudo tetherctl clean --all --yes
sudo tetherctl diag clear --all --yes

# 3. En VPS y credenciales:
# - Eliminar llave pública de /root/.ssh/authorized_keys
# - Eliminar /etc/systemd/system/tetherctl-agent.service.d/override.conf y rotar TETHER_AGENT_TOKEN
# - Si el VPS era efímero: tetherctl cloud destroy --profile <p> --yes --force (recordar: apagar NO detiene el cobro)
```

---

### 6.6 Troubleshooting por síntoma

- **`link` DOWN / sin DHCP:** revisar `diag.network.links`/`addrs`/`ethtool`; sin capa física no hay remediación remota.
- **802.1X / VLAN aislada (`link` UP, `vps_ssh_port` y `target_tcp` timeout):** revisar `diag.network.nmcli`/`dhcp_hints`; requiere autorización del puerto Ethernet en la sede.
- **`ssh.socket` en Ubuntu 24.04/26.04 bloqueando `:8080`:** `systemctl disable --now ssh.socket && systemctl enable --now ssh.service`.
- **Canal de control rechazado en `authorized_keys`:** falta `permitlisten="127.0.0.1:<CONTROL_PORT>"` junto al de `remote_bind`.
- **`~` fallando en servicios `SYSTEM`/`root`:** usar rutas absolutas en `identity_file` y `known_hosts_file`.
- **`ExecStartPre` falla inmediatamente:** falta binario `nc` (`netcat-openbsd` o `nmap-ncat`).

---

### 6.7 Apéndice: Ejemplo del laboratorio (`PRU-005`, datos reales de referencia)

> **Advertencia de seguridad:** datos concretos de un **laboratorio autorizado específico**. Sustituir por marcadores (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`) antes de publicar en repositorios abiertos.

| Parámetro | Valor de referencia (`PRU-005`) |
| --- | --- |
| **VPS Relay** | `149.28.100.218` (Ubuntu 26.04 LTS, `sshd` en `22` y `8080`, `ufw allow 8080/tcp`) |
| **Portal interno objetivo** | `http://172.31.75.151/visionweb/login.php` (puerto `80`, HTTP sin TLS, `:443` rechazado internamente; esperado `HTTP/1.1 200 OK`, `Server: Apache/2.2.26 (Unix)`, `X-Powered-By: PHP/5.1.6`) |
| **Nombre DNS interno (split-horizon)** | `eliseo.defensoria.gov.co` → `172.31.75.151` |
| **Perímetro público institucional** | `170.246.113.163/26` (`:80` y `:443` en timeout desde internet; no es ruta de acceso) |
| **Puertos** | `ssh_port = 8080`, `remote_bind = "127.0.0.1:9000"`, `control_port = 9010`, `local_bind` externo = `"127.0.0.1:8080"` |
| **Ciclo de vida** | `cloud_ttl_hours = 0`, `auto_destroy_on_stop = false` (persistente) |

<details>
<summary>Archivos <code>tether.toml</code> completos de referencia (Interno Linux + Externo Fedora) para PRU-005</summary>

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

## 7. Operación en la TUI (guía para asistir a humanos)

Cuando instruyas a un operador humano usando la TUI (`tetherctl` en terminal o Windows Terminal):
- **Paleta completa:** `:` o `Ctrl+P` (`PALETTE_COMMANDS`).
- **Navegación:** `Tab` / `Shift+Tab` (cambia entre `Perfiles`, `Endpoints`, `Cloud`, `Túneles`, `Logs`), `j`/`k`/flechas/ratón.
- **Acciones clave (`v0.4.0`):**
  - `s`/`x`/`h`: start / stop / health (actúa sobre Local o Endpoint Remoto seleccionado).
  - `a` (`attach`): en perfiles `local`, espera a `remote_bind` y abre el salto mostrando URL lista.
  - `D`: `doctor` Local o Remoto (`remote doctor`).
  - `g`: abre visor **`diag` con 4 pestañas** (`1-4`/`Tab`: Checks, Red/DNS, Servicios/Logs, Acciones; `e` exporta `.tar.gz` o hace `diag pull`).
  - `E`: **Remediación remota** (formulario modal para `local_bind`, `health_url`, `tunnel_ports`, `forget_host_key` con confirmación y `audit.log`).
  - `I`: **Asistente de Servicios** (vista previa en vivo `--dry-run`, `t` tipo Tunnel/Agent/Watchdog, `m` Sistema/Usuario, `i` instalar, `u` desinstalar, Local o Remoto).
  - `R` (`y` copia, `w` guarda MD+JSON), `L` logs remotos, `n`/`e` formularios TOML, `c`/`d`/`u` cloud, `P` pánico, `?` ayuda.

---

## 8. Arquitectura de módulos (`src/`) e invariantes de seguridad

```text
src/
├── main.rs        # Entrypoint CLI, arranque zero-config en TUI, logger rotativo y despacho
├── cli.rs         # Subcomandos clap (derive) y textos --help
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
└── tui.rs         # Interfaz ratatui completa (Paleta, DiagViewer, RemoteAdminEditor, ServiceWizard)
```

- **Extensibilidad:** implementa `Provider` en [`src/cloud.rs`](../src/cloud.rs) para nuevos proveedores cloud, o añade acciones en `PALETTE_COMMANDS` ([`src/tui.rs`](../src/tui.rs)) y métodos RPC en [`src/agent.rs`](../src/agent.rs) manteniendo el handshake `hello` y sin romper ninguna invariante (`-N` exclusivo, sin contraseñas en `tether.toml`, sin cuerpo/cookies en health/probe, `0600` atómico).

---

**Anterior:** [← Capítulo 8: Troubleshooting y FAQ](08-troubleshooting-y-faq.md) | **Portada:** [README.md →](../README.md)
