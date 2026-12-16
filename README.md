# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust (`v0.3.0`) para administrar túneles SSH locales (`-L`) e inversos (`-R`), con consola interactiva tipo k9s / Claude Code / Antigravity, control remoto de endpoints a través del VPS, aprovisionamiento automático en Vultr API v2, watchdog anti-zombi/anti-TTL/anti-sobrecosto, diagnóstico `doctor`, `attach` y reportes técnicos auditables.**

Diseñada para **diagnóstico de conectividad y auditoría de infraestructura autorizada** en **Linux x86_64** y **Windows x86_64** (consola nativa, Windows Terminal, PowerShell o Git Bash), compilada como **un único binario estático** sin Python, Node ni runtimes externos (motor SSH `russh` embebido: no depende de `ssh.exe`).

---

## Tabla de contenidos

1. [Advertencia crítica de facturación cloud](#advertencia-crítica-de-facturación-cloud)
2. [Vista previa de la TUI y qué puedes hacer desde ella](#vista-previa-de-la-tui-y-qué-puedes-hacer-desde-ella)
3. [Arquitectura y matriz multiplataforma (Windows / Linux 2×2)](#arquitectura-y-matriz-multiplataforma-windows--linux-22)
4. [Guía paso a paso: Endpoint Interno ↔ Equipo Externo (Linux & Windows)](#guía-paso-a-paso-endpoint-interno--equipo-externo-linux--windows)
5. [Runbooks operativos por combinación de sistemas operativos](#runbooks-operativos-por-combinación-de-sistemas-operativos)
6. [Instalación en Linux y Windows](#instalación-en-linux-y-windows)
7. [Referencia completa de `tether.toml` y variables `TETHER_*`](#referencia-completa-de-tethertoml-y-variables-tether_)
8. [Comandos CLI (`init`, `clean`, `attach`, `doctor`, `cloud`, `session`, `report`)](#comandos-cli-init-clean-attach-doctor-cloud-session-report)
9. [Modos de vida, resiliencia con jitter y túneles por Ethernet](#modos-de-vida-resiliencia-con-jitter-y-túneles-por-ethernet)
10. [Contratos de estado, logs rotativos y esquemas JSON/Reporte](#contratos-de-estado-logs-rotativos-y-esquemas-jsonreporte)
11. [Guía de operación para Agentes de IA y automatización](#guía-de-operación-para-agentes-de-ia-y-automatización)
12. [Seguridad, invariantes y puntos de extensión](#seguridad-invariantes-y-puntos-de-extensión)
13. [Estructura del repositorio y licencia](#estructura-del-repositorio-y-licencia)

---

## Advertencia crítica de facturación cloud

> **AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.**

En Vultr y proveedores equivalentes, una instancia apagada sigue generando cobro por hora. La única forma de detener el cobro es destruir la instancia:
- Desde la TUI: tecla **`d`** (con confirmación, y **doble confirmación** en endpoints remotos), tecla **`P`** (**Botón de Pánico**) o `: cloud-destroy` / `: cloud-reap`.
- Desde CLI: `tetherctl cloud destroy --profile <p> [--yes] [--force]`, `tetherctl session stop --profile <p> --destroy` o `tetherctl cloud reap --prefix tether --yes`.
- Automáticamente: `tetherctl cloud watchdog --profile <p>` al vencer `cloud_ttl_hours` **o** alcanzar `max_cost_usd`.

---

## Vista previa de la TUI y qué puedes hacer desde ella

Al ejecutar `tetherctl` sin subcomandos (o `tetherctl tui`) se abre la **interfaz TUI a pantalla completa** con bordes redondeados, captura de ratón (rueda para scroll) y refresco en vivo cada `2s` sin bloquear la pantalla.

> **Arranque zero-config:** si ejecutas `tetherctl` en un directorio sin `tether.toml`, la TUI **no falla**: abre automáticamente el asistente modal **`Asistente: Nuevo perfil`** para que crees, valides y guardes tu primer perfil en `tether.toml` sin editar archivos a mano.

### Cómo se ve la interfaz (`tetherctl`)

```text
╭──────────────────────────────────────────────────────────────────╮╭────────────────────────────────────╮
│ tetherctl v0.3   Perfil: lab-http | 2026-12-16 22:15:08 UTC      ││ ⠋ Creando instancia cloud...       │
│                  Costo: $0.0140 | TTL: 46h 00m | Salud: OK 200   ││ (o Toast / Canal ctrl: OK | 2s)    │
╰──────────────────────────────────────────────────────────────────╯╰────────────────────────────────────╯
╭─ ▶ Perfiles ───────────────╮╭─ Instancia Cloud / Costo y TTL ──────────────────────────────────────────╮
│ [RUN] lab-http (L/EFIM)    ││ ID: inst-99 | IP: 203.0.113.42 | Región: mia | Plan: vc2-1c-1gb | Pto:8080│
│ [RUN] lab-eth  (R/PERS)    ││ Estado: active | Uptime: 2h 00m | Tarifa: $0.0070/h | Modo: efímero      │
│                            ││ Tags: owner:sec-team,profile:lab-http,purpose:audit-tunnel               │
│                            ││ AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.       │
│                            ││ ██████████░░░░░░░░░░░░░░░░░░░░ Costo $0.0140 / max $2.00 | TTL 46h (4%)  │
├────────────────────────────┤╰──────────────────────────────────────────────────────────────────────────╯
├─ Endpoints (Local/Remotos) ┤╭─ Túneles SSH ────────────────────────────────────────────────────────────╮
│ [CTRL-OK] Este equipo      ││ PROFILE   MODE  LOCAL_BIND     REMOTE_BIND    PORT PID   STATE   UPTIME  │
│ [OK] endpoint-c (running   ││ lab-http  local 127.0.0.1:8080 127.0.0.1:9000 8080 18422 running 2h00m   │
│   | PID 4120 | HTTP 200)   ││ lab-eth   rev   127.0.0.1:8080 127.0.0.1:9000 8080 18510 running 18d4h   │
│                            │╰──────────────────────────────────────────────────────────────────────────╯
│ (si cae muestra [CAIDO]    │╭─ Latencia HTTP (últimos 60 checks, actual: 24 ms) ───────────────────────╮
│  en rojo con puerto ctrl)  ││ ▂▃▂▄▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃   │
╰────────────────────────────╯╰──────────────────────────────────────────────────────────────────────────╯
╭─ Logs [Nivel: TODOS] | Filtro: '' ─────────────────────────────────────────────────────────────────────╮
│ 2026-12-16T22:14:58Z INFO  Watchdog anti-zombi OK (puerto local 127.0.0.1:8080 alcanzable)             │
│ 2026-12-16T22:15:02Z INFO  Health 'lab-http': HTTP 200 (24 ms)                                         │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 [LOCAL] [:] Comandos | [Tab] Panel | [j/k] Nav [Enter] Detalle [n] Nuevo [e] Editar [S] Sesión [?] Ayuda
```

Overlay de **Paleta de Comandos** al pulsar **`:`** o **`Ctrl+P`** (inspirada en Claude Code / k9s / Antigravity):

```text
╭─ Paleta de Comandos (tetherctl) [↑/↓ Elegir | Enter Ejecutar | Esc Cerrar] ────────────╮
│ ╭─ Filtrar acción ───────────────────────────────────────────────────────────────────╮ │
│ │  > doc_                                                                            │ │
│ ╰────────────────────────────────────────────────────────────────────────────────────╯ │
│ ▶ Diagnóstico preflight  [D] Verifica config, llaves SSH, known_hosts, TCP y cloud     │
╰────────────────────────────────────────────────────────────────────────────────────────╯
```

### Todo lo que puedes hacer directamente desde la TUI

| Qué quieres lograr | Atajo | Paleta (`:` / `Ctrl+P`) | Comportamiento Local vs Remoto |
| --- | --- | --- | --- |
| **Abrir Paleta de Comandos** | `:` o `Ctrl+P` | — | Filtra cualquier acción escribiendo su nombre o descripción |
| **Crear tu primer perfil o añadir otro** | `n` | `new-profile` | Wizard modal validado; crea y guarda `tether.toml` en disco |
| **Editar el perfil seleccionado** | `e` | `edit-profile` | Edita `ssh_host`, `tunnel_ports`, binds, TTL y `max_cost_usd` |
| **Iniciar / Detener túnel** | `s` / `x` | `start` / `stop` | Actúa sobre **Local** o sobre el **Endpoint Remoto** seleccionado |
| **Flujo completo de sesión** | `S` | `session-start` | Crea VPS si no existe, configura SSH, arranca túnel y verifica health |
| **Health check instantáneo** | `h` | `health` | Sonda local o RPC `health` remota; actualiza **Sparkline** y barra superior |
| **Diagnóstico preflight (`doctor`)** | `D` | `doctor` | Abre modal coloreado (`PASS`/`WARN`/`FAIL`) con pruebas TCP, llave, `known_hosts` y cloud |
| **Crear o Recrear instancia Vultr** | `c` | `cloud-create` | Con spinner en barra superior, backoff de reintentos y limpieza si falla |
| **Destruir instancia Vultr** | `d` | `cloud-destroy` | Confirmación modal en Local; **doble confirmación** en Endpoint Remoto |
| **Limpiar huérfanas Vultr (`reap`)** | — | `cloud-reap` | Busca y destruye instancias con `label_prefix` sin estado local |
| **Actualizar DuckDNS** | `u` | `cloud-dns` | Actualiza `duckdns_domain` con la IP viva del perfil |
| **Ver y exportar Reporte Markdown/JSON** | `R` | `report` | Scroll en vivo, **`y`/`c`** copia al portapapeles, **`w`** guarda `report-<p>.md` + `.json` |
| **Inspeccionar logs remotos o locales** | `L` | `remote-logs` | En Remoto abre popup con las últimas 80 líneas vía RPC; en Local enfoca `Logs` |
| **Filtrar, buscar y limpiar vista de logs** | `l` / `/` / `Ctrl+L` | — | Rota nivel (`TODOS`/`INFO`/`WARN`/`ERROR`), filtra por texto y limpia vista |
| **Limpiar estado y logs en disco (`clean`)** | — | `clean` | Borra `state/<p>.json`, `state/cloud-<p>.json` y logs rotados (sin tocar cloud) |
| **Botón de Pánico** | `P` | `panic` | Detiene **todos** los túneles activos y destruye **todas** las instancias efímeras |
| **Navegar paneles y scroll con ratón** | `Tab` / `Shift+Tab` / Rueda | `refresh` (`r`) | Cambia entre los 5 paneles y muestra alerta amarilla al **75%** y roja al **90%** |
| **Ver detalle del perfil / Ayuda / Salir** | `Enter` / `?` / `q` | `help` | Al salir con túneles corriendo pregunta confirmación (salir no detiene los daemons) |

---

## Arquitectura y matriz multiplataforma (Windows / Linux 2×2)

```text
+--------------------------------+        +----------------------------+        +--------------------------------+
| Equipo Externo (Controlador)   |        | VPS / Relay (Vultr/Linux)  |        | Endpoint Interno (Objetivo)    |
| Linux (Fedora/Ubuntu) o Win11  |        | 127.0.0.1:<control_port>   |        | Windows 10/11 o Linux          |
|                                |        |   (default 9010)           |        |                                |
| tetherctl (TUI o CLI remote)   |--SSH-L>|   tunnel_ports [8080,443]  |<--SSH-R| tetherctl agent (daemon)       |
|  - hello (token const-time)    |        |                            |        |  - JSON-RPC 2.0 :9010          |
|  - status/start/stop/health/   |        | 127.0.0.1:<remote_bind>    |        |  - Supervisa hijos de datos    |
|    logs/report/set_host        |        |   (ej. 127.0.0.1:9000)     |        |  - state/agent.json            |
|  - tetherctl attach --wait     |--SSH-L>|                            |<--SSH-R|  - state/<perfil>.json         |
+--------------------------------+        +----------------------------+        +--------------------------------+
```

Como `tetherctl` integra **`russh` en Rust puro**, **`serde_json`**, **`systemd` / Windows Task Scheduler (`schtasks` S4U)** y la **TUI `crossterm`**, cualquiera de los dos lados puede ser **Windows** o **Linux** de forma intercambiable sin necesitar WSL, Git Bash, Cygwin ni `ssh.exe`:

| Endpoint Interno (corre `tetherctl agent` + túnel `-R`) | Equipo Externo (corre TUI / `remote` / `attach`) | Canal de control y servicio recomendado | Notas específicas del par |
| --- | --- | --- | --- |
| **Linux** (ej. servidor Ethernet interno) | **Linux** (ej. Fedora / Ubuntu) | Interno: `systemd` (`--system` o usuario) · Externo: TUI nativa o `tetherctl remote` | Auth vía llave `~/.ssh/id_ed25519` (`0600`) o `SSH_AUTH_SOCK`. |
| **Windows** (ej. workstation corporativa) | **Linux** (ej. Fedora) | Interno: Windows Scheduled Task `S4U` al arranque (`LogonType=S4U`, sin sesión abierta) · Externo: TUI / CLI | `russh` en Windows mantiene `-R` vivo incluso tras cerrar la consola o cambiar de red. |
| **Linux** (ej. equipo interno en laboratorio) | **Windows** (ej. laptop Windows 11) | Interno: `systemd` con `ExecStartPre` · Externo: **Windows Terminal** con TUI o PowerShell | En Windows usa `Start-Service ssh-agent` si tu llave tiene passphrase, o ruta directa a `identity_file`. |
| **Windows** (interno) | **Windows** (externo) | Interno: Scheduled Task `S4U` · Externo: Windows Terminal + `tetherctl` | Binario estático único `tetherctl.exe` (`crt-static`) idéntico en ambos equipos. |

### Cómo funciona la comunicación y resiliencia

1. **Canal de control independiente (`agent`):** `tetherctl agent` abre un servidor JSON-RPC 2.0 delimitado por líneas en `127.0.0.1:9010` y levanta su **propia** conexión SSH `-N` hacia el VPS con `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>`, completamente separada de los túneles de datos y con su propio backoff `3..30s` (±20% jitter).
2. **Autenticación obligatoria:** toda conexión TCP a `agent.listen` exige como primer mensaje `hello` con `protocol_version = "1.0"` y el token leído de `TETHER_AGENT_TOKEN` (o keyring del SO), comparado en tiempo constante. Sin token válido devuelve `-32001` y cierra.
3. **Túneles de datos aislados:** cada perfil supervisado corre en un subproceso propio (`_worker` o `openssh`) vigilado cada `20s` por el watchdog anti-zombi (`3` fallos -> mata y relanza) con detección de suspensión del sistema.

---

## Guía paso a paso: Endpoint Interno ↔ Equipo Externo (Linux & Windows)

### 1. En el VPS Puente (Vultr o servidor propio)

- Si usas Vultr API v2, basta configurar `[cloud]` y ejecutar `tetherctl cloud create --profile <p>` (o pulsar `c` en la TUI): `cloud-init` abre los puertos configurados en `tunnel_ports` en `sshd`/`ufw` y restringe `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"`.
- Si usas un VPS propio sin API cloud, asegúrate en `/etc/ssh/sshd_config` de tener `AllowTcpForwarding yes` y `GatewayPorts no`.

---

### 2. En el Endpoint Interno (elige Linux o Windows)

El endpoint interno empuja el canal de control (`tetherctl agent`) y uno o más perfiles de datos en modo `reverse` (`-R`).

#### Opción 2A: Endpoint Interno en **Linux** (Ubuntu / Debian / Fedora / Arch)

1. Copia el binario a `/usr/local/bin/tetherctl` y protege tu llave SSH:
   ```bash
   sudo mkdir -p /etc/tetherctl
   chmod 700 ~/.ssh && chmod 600 ~/.ssh/id_ed25519
   ```
2. Crea `/etc/tetherctl/tether.toml` (o genera la base con `tetherctl init --out /etc/tetherctl/tether.toml`):
   ```toml
   [agent]
   listen = "127.0.0.1:9010"
   control_port = 9010
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "149.28.100.218"   # o dominio DuckDNS / "auto"
   ssh_port = 8080
   ssh_user = "root"
   identity_file = "/home/usuario/.ssh/id_ed25519"
   profiles = ["lab-http"]
   allow_remote_destroy = false

   [profiles.lab-http]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = 8080
   tunnel_ports = [8080, 443, 22]
   ssh_user = "root"
   identity_file = "/home/usuario/.ssh/id_ed25519"
   local_bind = "<INTERNAL_TARGET_IP>:80"   # destino alcanzable DESDE el endpoint interno (puede ser otra IP de su red)
   remote_bind = "127.0.0.1:9000"            # bind en 127.0.0.1 del VPS
   health_url = "http://<INTERNAL_TARGET_IP>/login.php"
   cloud_ttl_hours = 0
   ```
3. Exporta `TETHER_AGENT_TOKEN` y registra el servicio `systemd`:
   ```bash
   export TETHER_AGENT_TOKEN="cambia-este-token-largo-aleatorio"

   # Prueba previa del unit file generado (incluye ExecStartPre con nc -z):
   tetherctl --config /etc/tetherctl/tether.toml install-service --agent --dry-run

   # Instalación persistente (arranca solo al encender el equipo):
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
   ```
   > **Nota sobre tokens en systemd:** añade un drop-in para que `systemd` cargue `TETHER_AGENT_TOKEN` tras cada reinicio:
   > `sudo systemctl edit tetherctl-agent.service` → añade `[Service]` y `Environment="TETHER_AGENT_TOKEN=..."` (permisos `0600`), luego `sudo systemctl restart tetherctl-agent`.

#### Opción 2B: Endpoint Interno en **Windows** (Windows 10 / 11 / Server — sin Git Bash)

1. Coloca `tetherctl.exe` y `tether.toml` en `C:\tetherctl\` (no requiere `ssh.exe` ni terminal abierta gracias a `russh`).
2. Asegura permisos estrictos de tu llave privada en PowerShell (equivalente a `chmod 600`):
   ```powershell
   icacls "$env:USERPROFILE\.ssh\id_ed25519" /inheritance:r /grant:r "$($env:USERNAME):(R)"
   ```
3. En `C:\tetherctl\tether.toml` usa rutas completas (si el servicio corre como `SYSTEM` o usuario sin sesión interactiva, apunta `identity_file = "C:\\tetherctl\\keys\\id_ed25519"` y `known_hosts_file = "C:\\tetherctl\\known_hosts"`):
   ```toml
   [agent]
   listen = "127.0.0.1:9010"
   control_port = 9010
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "149.28.100.218"
   ssh_port = 8080
   ssh_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   profiles = ["win-http"]
   allow_remote_destroy = false

   [profiles.win-http]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = 8080
   ssh_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   local_bind = "<INTERNAL_TARGET_IP>:80"   # destino alcanzable DESDE el Windows interno
   remote_bind = "127.0.0.1:9000"
   health_url = "http://<INTERNAL_TARGET_IP>/login.php"
   cloud_ttl_hours = 0
   ```
4. Persiste `TETHER_AGENT_TOKEN` a nivel de máquina y registra la Scheduled Task (`LogonType=S4U`, corre al arrancar sin sesión abierta) en PowerShell **como Administrador**:
   ```powershell
   [Environment]::SetEnvironmentVariable("TETHER_AGENT_TOKEN", "cambia-este-token-largo-aleatorio", "Machine")
   $env:TETHER_AGENT_TOKEN = "cambia-este-token-largo-aleatorio"

   # Inspeccionar el XML de Task Scheduler antes de instalar:
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml install-service --agent --dry-run

   # Instalar e iniciar la tarea al arranque del sistema:
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml install-service --agent --system
   ```
   > **Alternativa en primer plano (prueba rápida en Windows):** `C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml agent` (o abre la TUI localmente ejecutando `.\tetherctl.exe`).

---

### 3. En el Equipo Externo / Controlador (elige Linux o Windows)

El equipo externo consulta y controla remotamente al endpoint interno mediante **`[endpoints.<nombre>]`**, y si quiere traer tráfico hacia su propio `localhost`, usa `tetherctl attach --profile ...` (`-L`).

#### Configuración común en `tether.toml` del Equipo Externo

```toml
[endpoints.endpoint-c]
vps_host = "149.28.100.218"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"   # opcional: si se omite usa ssh-agent
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[profiles.salto-desde-vps]
mode = "local"
ssh_host = "149.28.100.218"
ssh_port = 8080
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"        # mismo puerto que empuja el endpoint interno
health_url = "http://127.0.0.1:8080/"
remote_agent = "endpoint-c"
```

#### Opción 3A: Equipo Externo en **Linux** (Bash / Zsh)

```bash
export TETHER_AGENT_TOKEN="cambia-este-token-largo-aleatorio"
# (Opcional si tu llave tiene passphrase) eval "$(ssh-agent -s)" && ssh-add ~/.ssh/id_ed25519

# 1) Abrir la TUI completa (recomendado: ves Local y [OK] endpoint-c en vivo):
tetherctl --config tether.toml

# 2) O controlar el endpoint interno por CLI:
tetherctl remote list
tetherctl remote --endpoint endpoint-c status --json
tetherctl remote --endpoint endpoint-c start --profile lab-http
tetherctl remote --endpoint endpoint-c health --profile lab-http
tetherctl remote --endpoint endpoint-c logs --tail 50
tetherctl remote --endpoint endpoint-c report --profile lab-http --pru-id PRU-012

# 3) Traer el túnel a tu localhost esperando a que el endpoint interno esté activo:
tetherctl attach --profile salto-desde-vps --wait --timeout 120
```

#### Opción 3B: Equipo Externo en **Windows** (Windows Terminal / PowerShell)

Se recomienda **Windows Terminal** (fuente Nerd Font o Cascadia Mono) para renderizar con nitidez las gráficas `Sparkline`, `Gauge` y bordes redondeados:

```powershell
$env:TETHER_AGENT_TOKEN = "cambia-este-token-largo-aleatorio"
# (Opcional si tu llave tiene passphrase: usa el agente SSH nativo de Windows)
# Start-Service ssh-agent; ssh-add "$env:USERPROFILE\.ssh\id_ed25519"

# 1) Abrir la TUI completa en Windows Terminal:
.\tetherctl.exe --config C:\tetherctl\tether.toml

# 2) O operar el endpoint interno (Linux o Windows) desde PowerShell:
.\tetherctl.exe remote list
.\tetherctl.exe remote --endpoint endpoint-c status --json
.\tetherctl.exe remote --endpoint endpoint-c start --profile win-http
.\tetherctl.exe remote --endpoint endpoint-c health --profile win-http
.\tetherctl.exe remote --endpoint endpoint-c logs --tail 50
.\tetherctl.exe remote --endpoint endpoint-c report --profile win-http --pru-id PRU-012
.\tetherctl.exe attach --profile salto-desde-vps --wait --timeout 120
```

---

### 4. Recetas completas por combinación (`Linux × Linux`, `Windows × Windows`, `Windows × Linux`, `Linux × Windows`)

#### Caso A — **Linux interno × Linux externo**
1. **En el VPS puente:** crea el relay con `tetherctl cloud create --profile <p>` (o pulsa `c` en la TUI del equipo externo) y anota su IP (o configura DuckDNS).
2. **En el Linux interno (Opción 2A):**
   ```bash
   sudo install -m 0755 tetherctl /usr/local/bin/tetherctl
   chmod 700 ~/.ssh && chmod 600 ~/.ssh/id_ed25519
   export TETHER_AGENT_TOKEN="token-compartido-largo"
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
   # Persistir TETHER_AGENT_TOKEN en systemd para sobrevivir a reinicios:
   sudo systemctl edit tetherctl-agent.service   # añade [Service]\nEnvironment="TETHER_AGENT_TOKEN=..."
   sudo systemctl restart tetherctl-agent
   ```
   La unidad incluye `ExecStartPre` con `nc -z <ssh_host> <ssh_port>` antes de levantar el canal `-R :9010`.
3. **En el Linux externo (Opción 3A):**
   ```bash
   export TETHER_AGENT_TOKEN="token-compartido-largo"
   eval "$(ssh-agent -s)" && ssh-add ~/.ssh/id_ed25519   # si la llave tiene passphrase
   tetherctl --config tether.toml                        # abre la TUI
   ```
4. **Operación desde la TUI:** con `Tab` enfoca `Endpoints`, selecciona `endpoint-c`, pulsa `s` para arrancar el túnel inverso en el Linux interno, `h` para verificar salud remota, `L` para leer sus logs y luego `Tab` → selecciona tu perfil `-L` local → `s` para abrir tu salto hacia `127.0.0.1:8080`.

#### Caso B — **Windows interno × Windows externo**
1. **En el Windows interno (Opción 2B — PowerShell como Administrador, sin Git Bash ni `ssh.exe`):**
   ```powershell
   icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"
   [Environment]::SetEnvironmentVariable("TETHER_AGENT_TOKEN", "token-compartido-largo", "Machine")
   $env:TETHER_AGENT_TOKEN = "token-compartido-largo"
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml install-service --agent --system
   ```
   La Scheduled Task usa `<BootTrigger>` y `<LogonType>S4U</LogonType>`: mantiene el canal de control `-R` y los túneles `-R` vivos aunque no haya sesión gráfica iniciada o cambie la red.
2. **En el Windows externo (Opción 3B — Windows Terminal / PowerShell):**
   ```powershell
   $env:TETHER_AGENT_TOKEN = "token-compartido-largo"
   # Opcional si tu llave usa passphrase:
   # Start-Service ssh-agent; ssh-add "$env:USERPROFILE\.ssh\id_ed25519"
   .\tetherctl.exe --config C:\tetherctl\tether.toml
   ```
3. **Operación desde la TUI (y alternativa CLI `attach`):** dentro de Windows Terminal ves `[OK] endpoint-c` en `Endpoints`; desde allí lanzas `s` / `x` / `h` / `L` sobre el Windows interno, y en el perfil local (`salto-desde-vps`) pulsas `s` para enlazar `localhost:8080` (o en CLI ejecutas `.\tetherctl.exe attach --profile salto-desde-vps --wait`).

#### Caso C — **Windows interno × Linux externo**
- **Interno (Windows):** sigue exactamente la **Opción 2B** (Scheduled Task `S4U` con `TETHER_AGENT_TOKEN` a nivel `Machine`).
- **Externo (Linux):** sigue la **Opción 3A** (`tetherctl --config tether.toml` o `tetherctl remote --endpoint endpoint-c ...`). Desde la TUI de Fedora/Ubuntu controlas el agente Windows sin tocar la máquina Windows.

#### Caso D — **Linux interno × Windows externo**
- **Interno (Linux):** sigue la **Opción 2A** (`systemd` + `ExecStartPre` + `TETHER_AGENT_TOKEN` en drop-in).
- **Externo (Windows):** abre **Windows Terminal** siguiendo la **Opción 3B**. Desde la TUI en Windows ves y controlas el servidor Linux remoto (`s`, `x`, `h`, `L`, `d` doble confirmación).

---

### 5. Flujo operativo 100% desde la TUI (funciones previas + nuevas `v0.3.0`)

Todo el ciclo de vida —tanto lo existente en versiones previas como las capacidades nuevas de `v0.3.0`— puede ejecutarse sin salir de `tetherctl` (ya sea con atajo directo o abriendo la **Paleta de Comandos** con **`:`** o **`Ctrl+P`**):

1. **Primer arranque y gestión de perfiles (`n`, `e`, `Enter`)**
   - Si no existe `tether.toml`, `tetherctl` abre automáticamente el **`Asistente: Nuevo perfil`** (`n` en cualquier momento). Rellena `nombre_perfil`, `mode` (`local`/`reverse`), `ssh_host`, `ssh_port`, `ssh_user`, `identity_file`, `local_bind`, `remote_bind`, `health_url` y `cloud_ttl_hours`, navega con `Tab`/`↑`/`↓` y guarda con `Enter` (valida antes de escribir).
   - Pulsa **`e`** para modificar un perfil existente (`ssh_host`, `tunnel_ports` CSV, `max_cost_usd`, TTL) y **`Enter`** para ver su detalle completo (incluyendo `keepalive_jitter_secs` y `proxy_command`).
2. **Preflight diagnóstico antes de conectar (`D` o `: doctor`)**
   - Pulsa **`D`** para ejecutar `doctor` en segundo plano con spinner en la barra superior: abre un modal coloreado (`PASS` verde, `WARN` amarillo, `FAIL` rojo) comprobando config, llave privada, `known_hosts`, DNS, puertos TCP y estado cloud.
3. **Ciclo de vida Cloud y sesión de un solo paso (`c`, `S`, `u`, `: cloud-reap`)**
   - Pulsa **`c`** para crear o recrear la instancia Vultr (muestra etiquetas `Tags:` como `owner:...`, `profile:...`, `purpose:...` y la barra `Gauge` de Costo/TTL con alertas al **75%** y **90%**).
   - Pulsa **`S`** (`: session-start`) para ejecutar el flujo completo: crea instancia si falta, arranca el túnel y lanza el health check inicial mostrando un **toast** en la barra superior.
   - Si recreaste el VPS y cambió la IP, pulsa **`u`** (`: cloud-dns`) para actualizar DuckDNS al instante; si quedaron instancias huérfanas, usa **`:` → `cloud-reap`** con modal de confirmación.
4. **Operación de túneles Locales y Remotos (`Tab` → `Endpoints`, `s`, `x`, `h`, `L`, `d`)**
   - Con **`Tab` / `Shift+Tab`** muévete entre `Perfiles`, `Endpoints`, `Cloud`, `Túneles` y `Logs` (la barra inferior adapta las teclas mostradas al panel activo `▶`).
   - Elige `Este equipo [LOCAL]` o un endpoint remoto (`endpoint-c`): **`s`** inicia, **`x`** detiene, **`h`** ejecuta health check y alimenta la gráfica **Sparkline** (últimos 60 checks), **`L`** trae las últimas 80 líneas de log del agente remoto en un modal desplazable, y **`d`** destruye la nube (**doble confirmación** en endpoints remotos).
5. **Logs, reportes exportables, limpieza y pánico (`l`, `/`, `Ctrl+L`, `R` → `y`/`w`, `: clean`, `P`)**
   - En `Logs`, usa **rueda del ratón** o `j`/`k` para hacer scroll, **`l`** para rotar nivel (`TODOS`/`INFO`/`WARN`/`ERROR`), **`/`** para buscar y **`Ctrl+L`** para limpiar la vista.
   - Pulsa **`R`** para abrir el visor de reporte Markdown en tiempo real: **`y`/`c`** lo copia al portapapeles y **`w`** guarda directamente `report-<perfil>.md` y `report-<perfil>.json` (con SHA-256 y fila `registro_pruebas.md`).
   - Usa **`:` → `clean`** para borrar estado/logs locales en disco sin tocar instancias cloud, **`r`** para refrescar manualmente y **`P`** (**Botón de Pánico**) para detener todos los túneles y destruir todas las instancias efímeras de una vez.

---

## Runbooks operativos por combinación de sistemas operativos

Esta sección describe el procedimiento completo de auditoría autorizada en laboratorio para reemplazar dos sesiones OpenSSH manuales por `tetherctl` en las cuatro combinaciones posibles:
1. **Endpoint interno Linux → Controlador externo Linux**
2. **Endpoint interno Windows → Controlador externo Linux**
3. **Endpoint interno Windows → Controlador externo Windows**
4. **Endpoint interno Linux → Controlador externo Windows**

Los pasos principales usan marcadores portables (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<SSH_PORT>`, `<CONTROL_PORT>`, `<REMOTE_BIND_PORT>`, `<LOCAL_BIND_PORT>`, `<TOKEN>`). Al final encontrarás el **Apéndice con un ejemplo concreto de laboratorio**.

---

### A) Arquitectura general y semántica de puertos

```text
+-----------------------------------+        +----------------------------------+        +-----------------------------------+
| Endpoint Interno (Linux o Win)    |        | VPS Relay (Ubuntu / Linux)       |        | Equipo Externo / Controlador      |
| Acceso a <INTERNAL_TARGET_IP>:80  |        | sshd en 22 y <SSH_PORT> (ej.8080)|        | (Linux o Windows)                 |
|                                   |        | AllowTcpForwarding yes           |        |                                   |
| 1) tetherctl agent                |--SSH-R>| GatewayPorts no (solo 127.0.0.1) |<--SSH-L| [endpoints.endpoint-c]            |
|    listen = 127.0.0.1:<CTRL_PORT> |        |  └ 127.0.0.1:<CONTROL_PORT>      |        | tetherctl remote / TUI            |
|                                   |        |                                  |        |                                   |
| 2) perfil mode = "reverse"        |--SSH-R>|  └ 127.0.0.1:<REMOTE_BIND_PORT>  |<--SSH-L| perfil mode = "local"             |
|    local_bind = <INTERNAL_TARGET> |        |                                  |        |  local_bind = 127.0.0.1:<LOCAL_P> |
+-----------------------------------+        +----------------------------------+        |  tetherctl attach --wait          |
                                                                                         +-----------------------------------+
```

#### Los tres puertos de la topología
| Puerto | Dónde vive y rol | Ejemplo típico |
| --- | --- | --- |
| **`ssh_port` / `tunnel_port`** | Puerto TCP en el que escucha `sshd` del VPS para las conexiones salientes desde el interno y el externo (útil usar `8080` o `443` si el sitio bloquea `22`). | `8080` (y `22`) |
| **`remote_bind`** | Socket **loopback (`127.0.0.1`) dentro del VPS** donde el túnel inverso (`-R`) del interno queda escuchando y al cual apunta el salto local (`-L`) del externo. Nunca se expone a `0.0.0.0`. | `127.0.0.1:9000` |
| **`control_port`** | Socket **loopback (`127.0.0.1`) dentro del VPS** reservado exclusivamente para el canal JSON-RPC de `tetherctl agent`, independiente de los túneles de datos. | `9010` |

#### Semántica explícita de `mode = "reverse"` vs `mode = "local"`
- **En `mode = "reverse"` (lado interno):**
  - `local_bind` = **destino TCP alcanzable desde el equipo interno** hacia donde el túnel reenvía las conexiones (puede ser otro servidor de la LAN interna como `<INTERNAL_TARGET_IP>:80`, **no necesariamente `127.0.0.1`**).
  - `remote_bind` = **dirección loopback en el VPS** donde `sshd` escuchará (siempre `127.0.0.1:<REMOTE_BIND_PORT>`).
  - Equivale exactamente a `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:80 root@<VPS_IP>`.
  - El comando `tetherctl doctor` (`v0.3.1+`) valida `reverse_target` sondeando por TCP `local_bind` directamente desde el interno, y `tetherctl health` prueba la salud de ese destino interno antes o durante la sesión.
- **En `mode = "local"` (lado externo):**
  - `local_bind` = puerto local en tu estación externa (`127.0.0.1:<LOCAL_BIND_PORT>`).
  - `remote_bind` = socket loopback del VPS que empuja el interno (`127.0.0.1:<REMOTE_BIND_PORT>`).
  - Equivale exactamente a `ssh -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> root@<VPS_IP>`.

---

### B) Preparación del VPS (una sola vez, si no se crea con `cloud create`)

#### Opción 1: VPS ya existente creado manualmente
Ejecuta una sola vez como `root` en el VPS (Ubuntu 24.04/26.04 o Debian):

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

# En Ubuntu 24.04/26.04 deshabilita socket activation para que sshd abra todos los Port de inmediato:
systemctl disable --now ssh.socket || true
systemctl enable --now ssh.service

# Validar sintaxis y abrir firewall:
sshd -t
ufw allow <SSH_PORT>/tcp
ufw reload
systemctl restart ssh || systemctl restart sshd

# Confirmar que sshd escucha en 22 y <SSH_PORT>:
ss -tlnp | grep sshd
```

> **Gestión del ciclo de vida cuando el VPS fue creado a mano:** `tetherctl cloud` no conoce instancias creadas fuera de su flujo. Al finalizar la auditoría tienes dos opciones:
> - **(a)** Destruirlo manualmente desde el panel web del proveedor cloud.
> - **(b)** Adoptarlo en tu estado local con `tetherctl cloud adopt --profile <perfil> --instance-id <INSTANCE_ID>` (requiere `TETHER_VULTR_API_KEY` y sección `[cloud]`) y luego destruirlo con `tetherctl cloud destroy --profile <perfil> --yes`.

#### Opción 2: VPS aprovisionado automáticamente con `tetherctl cloud create`
A partir de **`v0.3.1`**, `cloud create` genera `cloud-init` con:
- `/etc/ssh/sshd_config.d/99-tetherctl.conf` abriendo `Port 22` + todos los puertos de `tunnel_ports`, `AllowTcpForwarding yes` y `GatewayPorts no`.
- Deshabilitación de `ssh.socket` y habilitación de `ssh.service`.
- Reglas `ufw allow <p>/tcp` para cada puerto de `tunnel_ports`.
- `/root/.ssh/authorized_keys` endurecido con `restrict,port-forwarding` y **`permitlisten` explícito** para cada puerto en `tunnel_ports`, el puerto de **`remote_bind`** (ej. `9000`) **y el `control_port` del agente** (ej. `9010`), evitando rechazos al abrir `-R 127.0.0.1:9010:...`.

---

### C) Runbook 1 — Endpoint interno Linux → Controlador externo Linux

#### Paso 1 (Interno Linux)
1. Instala `tetherctl` en `/usr/local/bin/tetherctl` (ver [Instalación en Linux y Windows](#instalación-en-linux-y-windows)).
2. Genera llave Ed25519 **sin passphrase** para ejecución desatendida e instálala en el VPS:
   ```bash
   ssh-keygen -t ed25519 -N "" -f ~/.ssh/tether_ed25519
   chmod 700 ~/.ssh && chmod 600 ~/.ssh/tether_ed25519
   # Copia ~/.ssh/tether_ed25519.pub en /root/.ssh/authorized_keys del VPS (si es manual):
   ssh-copy-id -i ~/.ssh/tether_ed25519.pub root@<VPS_IP>
   ```
3. Crea `/etc/tetherctl/tether.toml` (ajusta `<USER>` al dueño real de la llave si no usas ruta bajo `/etc/tetherctl/keys/`):
   ```toml
   [agent]
   listen = "127.0.0.1:<CONTROL_PORT>"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "/home/<USER>/.ssh/tether_ed25519"
   profiles = ["target-rev"]
   allow_remote_destroy = false
   name = "endpoint-c"

   [profiles.target-rev]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   tunnel_ports = [<SSH_PORT>, 22]
   ssh_user = "root"
   identity_file = "/home/<USER>/.ssh/tether_ed25519"
   local_bind = "<INTERNAL_TARGET_IP>:80"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   keepalive_jitter_secs = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   ```
4. Exporta el token e instala **ambos servicios** (`agent` y túnel `reverse`):
   ```bash
   export TETHER_AGENT_TOKEN="<TOKEN>"

   # Preflight antes de instalar:
   tetherctl --config /etc/tetherctl/tether.toml doctor --profile target-rev

   # Instalar agente + perfil como servicios de sistema:
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --profile target-rev --system

   # Persistir TETHER_AGENT_TOKEN en systemd para el agente:
   sudo systemctl edit tetherctl-agent.service
   # Añade:
   # [Service]
   # Environment="TETHER_AGENT_TOKEN=<TOKEN>"
   sudo systemctl restart tetherctl-agent

   # Si decides usar servicios de usuario (sin --system), habilita linger tras cerrar sesión:
   # loginctl enable-linger "$USER"
   ```
5. Verifica en el interno:
   ```bash
   tetherctl --config /etc/tetherctl/tether.toml status --json
   ```

#### Paso 2 (Externo Linux)
1. Configura `~/tether/tether.toml` en el controlador Linux:
   ```toml
   [endpoints.endpoint-c]
   vps_host = "<VPS_IP>"
   vps_port = <SSH_PORT>
   vps_user = "root"
   identity_file = "~/.ssh/tether_ed25519"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"

   [profiles.salto-local]
   mode = "local"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "~/.ssh/tether_ed25519"
   local_bind = "127.0.0.1:<LOCAL_BIND_PORT>"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   remote_agent = "endpoint-c"
   ```
2. Exporta el token, verifica canal remoto y abre el salto local:
   ```bash
   export TETHER_AGENT_TOKEN="<TOKEN>"
   tetherctl --config ~/tether/tether.toml doctor --profile salto-local
   tetherctl --config ~/tether/tether.toml remote --endpoint endpoint-c status --json

   # Espera hasta 120s a que el VPS reciba el -R del interno y levanta el -L local:
   tetherctl --config ~/tether/tether.toml attach --profile salto-local --wait --timeout 120
   ```
3. En otra terminal (o en la TUI), verifica el endpoint final y genera el reporte:
   ```bash
   curl -i "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
   tetherctl --config ~/tether/tether.toml report --profile salto-local --pru-id PRU-001 --out report.md --json out.json
   ```

#### Comportamiento ante eventos (ya NO necesitas dejar terminales abiertas)
- **Reinicio del interno:** `systemd` arranca `tetherctl-agent` y `tetherctl-target-rev` tras `network-online.target`, esperando con `ExecStartPre` (`nc -z <VPS_IP> <SSH_PORT>`) a que la red responda.
- **Suspensión o caída de Ethernet/Wi-Fi:** el watchdog detecta el salto de reloj o el fallo del túnel cada `20s`, cierra sockets muertos y reconecta con backoff `3, 5, 10, 20, 30s` (±20% jitter).
- **Reinicio del VPS:** ambos equipos reintentan automáticamente hasta que `sshd` vuelva a aceptar conexiones.
- **Cierre de terminal:** los servicios corren como unidades `systemd` independientes; ninguna ventana SSH debe permanecer abierta.

---

### D) Runbook 2 — Endpoint interno Windows → Controlador externo Linux

#### Paso 1 (Interno Windows — PowerShell como Administrador)
`tetherctl.exe` usa `russh` embebido: **no requiere `ssh.exe`, WSL ni Git Bash**.
1. Coloca `tetherctl.exe` en `C:\tetherctl\tetherctl.exe` y desbloquea descarga / exclusión Defender (evita falsos positivos sobre binarios sin firma corporativa y bloqueos de SmartScreen):
   ```powershell
   Unblock-File -Path "C:\tetherctl\tetherctl.exe"
   Add-MpPreference -ExclusionPath "C:\tetherctl"
   New-Item -ItemType Directory -Force -Path "C:\tetherctl\keys" | Out-Null
   ```
   > Si Windows muestra el aviso interactivo de **SmartScreen** al abrirlo por primera vez en entorno gráfico, pulsa *Más información → Ejecutar de todas formas* (o usa `Unblock-File` antes de ejecutarlo).
2. Copia/genera la llave Ed25519 **sin passphrase** en ruta absoluta (evita `~` en servicios `SYSTEM`/`S4U`) y bloquea su ACL con `icacls`:
   ```powershell
   ssh-keygen -t ed25519 -N '""' -f "C:\tetherctl\keys\id_ed25519"
   icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"
   # Copia el contenido de C:\tetherctl\keys\id_ed25519.pub a /root/.ssh/authorized_keys del VPS.
   ```
3. Crea `C:\tetherctl\tether.toml` con **todas las rutas absolutas**:
   ```toml
   [agent]
   listen = "127.0.0.1:<CONTROL_PORT>"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   profiles = ["target-rev"]
   allow_remote_destroy = false
   name = "endpoint-win"

   [profiles.target-rev]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   tunnel_ports = [<SSH_PORT>, 22]
   ssh_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   local_bind = "<INTERNAL_TARGET_IP>:80"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   keepalive_jitter_secs = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   ```
4. Define variables de entorno a nivel de máquina (visibles para Scheduled Tasks `S4U` tras reinicio) e instala los servicios:
   ```powershell
   setx /M TETHER_AGENT_TOKEN "<TOKEN>"
   setx /M TETHER_CONFIG "C:\tetherctl\tether.toml"
   $env:TETHER_AGENT_TOKEN = "<TOKEN>"
   $env:TETHER_CONFIG = "C:\tetherctl\tether.toml"

   C:\tetherctl\tetherctl.exe doctor --profile target-rev
   C:\tetherctl\tetherctl.exe install-service --agent --system
   C:\tetherctl\tetherctl.exe install-service --profile target-rev --system
   C:\tetherctl\tetherctl.exe status --json
   ```
   > Las tareas registradas con `schtasks` usan `<BootTrigger>` y `<LogonType>S4U</LogonType>`: arrancan al encender Windows incluso sin usuario logueado y sobreviven al cierre de PowerShell o Git Bash.

#### Paso 2 (Externo Linux)
Exactamente igual al **Paso 2 del Runbook 1 (C)**. Desde Linux verificas con `tetherctl remote --endpoint endpoint-c status --json` y enlazas tu navegador local con `tetherctl attach --profile salto-local --wait --timeout 120`.

---

### E) Runbook 3 — Endpoint interno Windows → Controlador externo Windows

#### Paso 1 (Interno Windows)
Idéntico al **Paso 1 del Runbook 2 (D)** (`C:\tetherctl`, `icacls`, `setx /M TETHER_AGENT_TOKEN`, `install-service --agent --system` y `--profile target-rev --system`).

#### Paso 2 (Externo Windows — Windows Terminal / PowerShell)
No requiere `ssh.exe` ni Git Bash: todo el túnel corre sobre `russh` embebido en `C:\tetherctl\tetherctl.exe`.
1. Instala `tetherctl.exe` en `C:\tetherctl\` (ver sección de instalación + `Unblock-File C:\tetherctl\tetherctl.exe`).
2. Crea `C:\tetherctl\tether.toml`:
   ```toml
   [endpoints.endpoint-win]
   vps_host = "<VPS_IP>"
   vps_port = <SSH_PORT>
   vps_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"

   [profiles.salto-local]
   mode = "local"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "C:\\tetherctl\\keys\\id_ed25519"
   known_hosts_file = "C:\\tetherctl\\known_hosts"
   local_bind = "127.0.0.1:<LOCAL_BIND_PORT>"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   remote_agent = "endpoint-win"
   ```
3. Configura `TETHER_AGENT_TOKEN` y ejecuta en PowerShell / Windows Terminal:
   ```powershell
   setx TETHER_AGENT_TOKEN "<TOKEN>"
   $env:TETHER_AGENT_TOKEN = "<TOKEN>"

   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml doctor --profile salto-local
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml remote --endpoint endpoint-win status --json
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml attach --profile salto-local --wait --timeout 120
   ```
4. En otra pestaña de Windows Terminal valida el endpoint HTTP y genera el reporte:
   ```powershell
   curl.exe -i "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml report --profile salto-local --pru-id PRU-001 --out report.md --json out.json
   ```
   > También puedes abrir la TUI completa ejecutando `C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml` en Windows Terminal y operar tanto `[LOCAL]` como `endpoint-win` con teclado y ratón.

---

### F) Runbook 4 — Endpoint interno Linux → Controlador externo Windows

- **En el Interno Linux:** sigue exactamente el **Paso 1 del Runbook 1 (C)** (`tetherctl` en `/usr/local/bin/`, `/etc/tetherctl/tether.toml`, `install-service --agent --system` y `--profile target-rev --system`, `Environment="TETHER_AGENT_TOKEN=<TOKEN>"` en `systemd`).
- **En el Externo Windows:** sigue exactamente el **Paso 2 del Runbook 3 (E)** (`C:\tetherctl\tetherctl.exe`, `[endpoints.endpoint-c]`, `remote --endpoint ...`, `attach --wait`, `curl.exe` y TUI en Windows Terminal).

---

### G) Tabla de equivalencia OpenSSH manual ↔ `tetherctl`

| Procedimiento manual (OpenSSH) | Configuración y comando equivalente en `tetherctl` |
| --- | --- |
| `ssh -p 8080 -N -R 127.0.0.1:9000:172.31.75.151:80 root@<VPS_IP>` en interno | Perfil `mode = "reverse"`: `ssh_host = "<VPS_IP>"`, `ssh_port = 8080`, `local_bind = "172.31.75.151:80"`, `remote_bind = "127.0.0.1:9000"` |
| `ssh -N -L 8080:127.0.0.1:9000 root@<VPS_IP>` en externo | Perfil `mode = "local"`: `ssh_host = "<VPS_IP>"`, `ssh_port = 22` o `8080`, `local_bind = "127.0.0.1:8080"`, `remote_bind = "127.0.0.1:9000"` (`tetherctl attach --wait`) |
| Sesión SSH adicional `-R 127.0.0.1:9010:127.0.0.1:9010` | Automática con `tetherctl agent` (`control_port = 9010`, `listen = "127.0.0.1:9010"`, auth JSON-RPC por `TETHER_AGENT_TOKEN`) |
| Configurar `sshd_config` 22/8080 + `ufw allow 8080` + `permitlisten` | Manual una vez en VPS existente (sección B.1), o automático vía `cloud-init` en `cloud create` (`tunnel_ports = [8080]` + `permitlisten` para `remote_bind` y `control_port`) |
| Mantener dos terminales abiertas y relanzar a mano si cae la red | `install-service` (`systemd` en Linux, Task Scheduler `S4U` en Windows) + watchdog anti-zombi cada `20s` + backoff exponencial con jitter ±20% |

---

### H) Monitoreo para 2 días / semanas y desmontaje completo

#### Monitoreo continuo (horas, días o semanas)
- **Desde la TUI (`tetherctl`):** vigila el panel `Endpoints` (`[OK]` verde vs `[CAIDO]` rojo), el `Sparkline` de latencia HTTP (últimos 60 checks) y la barra `Gauge` (`persistente` cuando `cloud_ttl_hours = 0`).
- **Por CLI automatizada:** consulta periódicamente `tetherctl status --json` y `tetherctl remote --endpoint <nombre> status --json`.
- **Al cerrar la ventana de auditoría:** emite el paquete de evidencia:
  ```bash
  tetherctl report --profile salto-local --pru-id PRU-001 --out report-PRU-001.md --json report-PRU-001.json
  ```
  El reporte incluye `session_started_at`, `session_ended_at`, `reconnect_count`, `effective_uptime`, `tunnel_port_active`, `sanitized_payload_sha256` y la fila Markdown `registro_pruebas_row`.

#### Desmontaje paso a paso (sin dejar residuos ni cobros)
> **Recuerda:** apagar un VPS **NO detiene el cobro**; solo destruirlo detiene el cobro.

1. **Detener túneles activos:**
   ```bash
   tetherctl remote --endpoint <nombre> stop --profile target-rev
   tetherctl session stop --profile salto-local
   ```
2. **Desinstalar servicios en ambos equipos:**
   - Linux (`sudo` si usaste `--system`):
     ```bash
     sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --profile target-rev --system
     sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --agent --system
     ```
   - Windows (PowerShell como Administrador):
     ```powershell
     C:\tetherctl\tetherctl.exe uninstall-service --profile target-rev --system
     C:\tetherctl\tetherctl.exe uninstall-service --agent --system
     ```
3. **Limpiar estados locales y logs rotados en ambos equipos (`--yes`, no toca cloud):**
   ```bash
   tetherctl clean --all --yes
   ```
4. **Destruir el VPS relay:**
   - Si el VPS se creó con `cloud create`: `tetherctl cloud destroy --profile <perfil> --yes --force`.
   - Si el VPS se creó manualmente en Vultr: adóptalo desde el CLI sin entrar a destruirlo al panel con el `INSTANCE_ID`:
     ```bash
     tetherctl cloud adopt --profile salto-local --instance-id <INSTANCE_ID>
     tetherctl cloud destroy --profile salto-local --yes --force
     ```
     (O destrúyelo directamente en el panel del proveedor si no usas Vultr API).
5. **Revocar accesos si conservas el VPS:** elimina la llave pública de prueba de `/root/.ssh/authorized_keys` en el VPS.
6. **Rotar secretos de laboratorio:** cambia o elimina `TETHER_AGENT_TOKEN` (Linux drop-in / Windows `setx /M TETHER_AGENT_TOKEN ""`) y, si aplica, rota `TETHER_VULTR_API_KEY`.

---

### I) Troubleshooting por combinación

| Síntoma | Dónde ocurre | Diagnóstico y solución |
| --- | --- | --- |
| Timeout conectando al VPS en `<SSH_PORT>` | Linux o Windows | Linux: `nc -zv <VPS_IP> <SSH_PORT>` · Windows: `Test-NetConnection <VPS_IP> -Port <SSH_PORT>`. Revisa `ufw status` y Firewall Group de Vultr. |
| `sshd` solo escucha en 22 aunque configuraste 8080 | VPS Ubuntu 24.04/26.04 | Verifica `ss -tlnp \| grep sshd`. Ejecuta `systemctl disable --now ssh.socket && systemctl enable --now ssh.service && systemctl restart ssh`. |
| `remote: Canal de control rechazado en 127.0.0.1:9010` | VPS con `authorized_keys` restringido | Asegura que la línea en `/root/.ssh/authorized_keys` incluya `permitlisten="127.0.0.1:9010"` y `permitlisten="127.0.0.1:9000"` (`v0.3.1+` lo genera solo). |
| `ALERTA MITM` / `known_hosts` con llave cambiada | Reconstrucción de VPS con misma IP | `tetherctl doctor` reporta la línea exacta en `known_hosts`. Si reinstalaste tú el VPS, ejecuta `ssh-keygen -R [<VPS_IP>]:<SSH_PORT>`. |
| `Permission denied` o llave ignorada por permisos abiertos | Interno/Externo Linux o Windows | Linux: `chmod 600 <llave>` · Windows: `icacls C:\tetherctl\keys\id_ed25519 /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"`. |
| Agente remoto falla con token inválido al arrancar como servicio | Servicio `systemd` o Scheduled Task `S4U` | En Linux añade `Environment="TETHER_AGENT_TOKEN=..."` con `systemctl edit tetherctl-agent`; en Windows usa `setx /M TETHER_AGENT_TOKEN "..."` (nivel Máquina, no solo sesión). |
| Fallo `No existe la llave` al correr como `SYSTEM` en Windows | Task Scheduler S4U con `~` en rutas | En servicios `SYSTEM` `~` apunta a `C:\Windows\System32\config\systemprofile`. Usa rutas absolutas `C:\\tetherctl\\...`. |
| Servicio no encuentra `tether.toml` | Servicio en Windows o Linux | Pasa `--config /ruta/tether.toml` (el instalador lo incluye) y/o fija `setx /M TETHER_CONFIG "C:\tetherctl\tether.toml"`. |
| Firewall corporativo bloquea puerto `22` o `443` | Red del sitio interno | Configura `tunnel_ports = [8080, 8443, 2222, 443, 22]` en el VPS y en el perfil para usar `8080`. |
| Windows bloquea o oculta `tetherctl.exe` | Windows Defender / SmartScreen | Ejecuta `Unblock-File C:\tetherctl\tetherctl.exe` y `Add-MpPreference -ExclusionPath C:\tetherctl`. |
| El túnel de usuario muere al cerrar sesión SSH en Linux | `install-service` sin `--system` | Ejecuta `loginctl enable-linger "$USER"` o reinstala con `--system`. |
| `attach --wait` agota timeout | Externo esperando al interno | Confirma que en el interno `target-rev` está `running` y revisa en el VPS `ss -tln \| grep 9000`. |

---

### J) Apéndice: Ejemplo completo del laboratorio (sustituir valores)

> **Advertencia:** sustituye estos valores por los de tu entorno autorizado y **nunca subas IPs internas o tokens reales a repositorios públicos**.

| Parámetro del laboratorio | Valor de referencia |
| --- | --- |
| **VPS Relay** | `149.28.100.218` (Ubuntu 26.04 LTS, `sshd` en `22` y `8080`, `ufw allow 8080/tcp`) |
| **Servicio interno objetivo** | `172.31.75.151:80` (health check `http://172.31.75.151/visionweb/login.php`) |
| **Túnel inverso equivalente** | `ssh -p 8080 -N -R 127.0.0.1:9000:172.31.75.151:80 root@149.28.100.218` |
| **Salto local equivalente** | `ssh -N -L 8080:127.0.0.1:9000 root@149.28.100.218` |
| **Canal de control del agente** | `127.0.0.1:9010` en el VPS (`TETHER_AGENT_TOKEN`) |
| **Ciclo de vida (2 días / semanas)** | `cloud_ttl_hours = 0`, `auto_destroy_on_stop = false` |

**`tether.toml` mínimo del Endpoint Interno (ejemplo del laboratorio):**
```toml
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "149.28.100.218"
ssh_port = 8080
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"   # en Windows servicio S4U usar C:\\tetherctl\\keys\\id_ed25519
profiles = ["visionweb-rev"]
allow_remote_destroy = false
name = "endpoint-c"

[profiles.visionweb-rev]
mode = "reverse"
ssh_host = "149.28.100.218"
ssh_port = 8080
tunnel_ports = [8080, 22]
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"   # en Windows servicio S4U usar C:\\tetherctl\\keys\\id_ed25519
local_bind = "172.31.75.151:80"
remote_bind = "127.0.0.1:9000"
health_url = "http://172.31.75.151/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
```

**`tether.toml` mínimo del Controlador Externo (ejemplo del laboratorio):**
```toml
[endpoints.endpoint-c]
vps_host = "149.28.100.218"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[profiles.visionweb-local]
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
remote_agent = "endpoint-c"
```

---

## Instalación en Linux y Windows

`tetherctl` se distribuye como **un único binario estático** sin dependencias de Python, Node, Git Bash ni `ssh.exe`. Puedes instalar los binarios precompilados de GitHub Releases o compilar desde código fuente.

### Opción A — Binario estático precompilado (recomendado, no requiere Rust)

Descarga el paquete de tu arquitectura desde [`Releases`](https://github.com/Trsitamskull/tether-ctl/releases/latest) (`tetherctl-linux-x86_64.tar.gz` o `tetherctl-windows-x86_64.zip` + `SHA256SUMS.txt`).

#### En Linux (`x86_64`, binario musl estático)

```bash
# 1. Descargar paquete y checksums desde el último release
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-linux-x86_64.tar.gz
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt

# 2. Verificar integridad SHA-256
sha256sum -c --ignore-missing SHA256SUMS.txt

# 3. Descomprimir en un directorio temporal
mkdir -p /tmp/tetherctl-dist
tar -xzf tetherctl-linux-x86_64.tar.gz -C /tmp/tetherctl-dist

# 4A. Instalación global en el sistema (requiere sudo):
sudo install -m 0755 /tmp/tetherctl-dist/tetherctl /usr/local/bin/tetherctl

# 4B. O instalación por usuario sin root:
mkdir -p ~/.local/bin
install -m 0755 /tmp/tetherctl-dist/tetherctl ~/.local/bin/tetherctl
export PATH="$HOME/.local/bin:$PATH"   # añade esta línea a ~/.bashrc o ~/.zshrc

# 5. Verificar instalación
tetherctl --version
tetherctl --help
```

#### En Windows (`x86_64`, MSVC CRT estático — PowerShell / Windows Terminal)

No requiere Git Bash ni OpenSSH cliente instalado para el motor `russh` embebido:

```powershell
# 1. Descargar archivo ZIP y checksums del último release
New-Item -ItemType Directory -Force -Path "$env:TEMP\tetherctl-dist" | Out-Null
Invoke-WebRequest "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-windows-x86_64.zip" -OutFile "$env:TEMP\tetherctl-dist\tetherctl.zip"
Invoke-WebRequest "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt" -OutFile "$env:TEMP\tetherctl-dist\SHA256SUMS.txt"

# 2. Verificar hash SHA-256 (compáralo con la línea de tetherctl-windows-x86_64.zip)
Get-FileHash "$env:TEMP\tetherctl-dist\tetherctl.zip" -Algorithm SHA256
Get-Content "$env:TEMP\tetherctl-dist\SHA256SUMS.txt" | Select-String "windows"

# 3. Extraer en C:\tetherctl\
New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
Expand-Archive "$env:TEMP\tetherctl-dist\tetherctl.zip" -DestinationPath "C:\tetherctl" -Force

# 4. Añadir C:\tetherctl al PATH permanente del usuario (o usa "Machine" como Administrador)
$currentPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($currentPath -notlike "*C:\tetherctl*") {
    [Environment]::SetEnvironmentVariable("Path", "$currentPath;C:\tetherctl", "User")
}

# 5. Abre una nueva ventana de Windows Terminal / PowerShell y verifica:
tetherctl --version
tetherctl --help
```

---

### Opción B — Compilar e instalar desde código fuente (Rust `stable`)

#### En Linux

Requisitos previos: `git`, compilador C (`gcc` o `clang`) y toolchain Rust (`https://rustup.rs`).

```bash
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl

# Instalación directa en ~/.cargo/bin/tetherctl:
cargo install --path .

# O compilar release y copiar manualmente a /usr/local/bin:
cargo build --release
sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl

# (Opcional) Binario musl 100% estático (requiere cargo-zigbuild + zig):
cargo zigbuild --release --target x86_64-unknown-linux-musl
```

#### En Windows (PowerShell)

Requisitos previos: `git`, **Visual Studio Build Tools** (carga de trabajo *Desktop development with C++*) y Rust (`rustup-init.exe`).

```powershell
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl

# Compilar binario estático MSVC (+crt-static):
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc

# Copiar a C:\tetherctl\ (o usar `cargo install --path .` en %USERPROFILE%\.cargo\bin):
New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
Copy-Item target\x86_64-pc-windows-msvc\release\tetherctl.exe C:\tetherctl\tetherctl.exe
Copy-Item tether.toml.example C:\tetherctl\tether.toml.example

# Verificar:
C:\tetherctl\tetherctl.exe --help
```

---

### Primer arranque, actualización y desinstalación

- **Primer arranque:** ejecuta `tetherctl` sin argumentos (abre el asistente interactivo en la TUI si aún no hay `tether.toml`) o `tetherctl init --out tether.toml` en modo CLI. También puedes partir de `tether.toml.example`.
- **Actualización:** basta con repetir el paso de descarga/compilación y reemplazar el único ejecutable (`tetherctl` / `tetherctl.exe`).
- **Desinstalación limpia (Linux y Windows):**
  ```bash
  # 1. Detener y eliminar servicios o tareas programadas instaladas (si aplica):
  tetherctl uninstall-service --profile <perfil> [--system]
  tetherctl uninstall-service --agent [--system]

  # 2. (Opcional) Limpiar estado local y logs rotados (NO toca instancias cloud):
  tetherctl clean --all --yes

  # 3. Borrar el binario:
  # Linux:   sudo rm -f /usr/local/bin/tetherctl   # o rm -f ~/.local/bin/tetherctl
  # Windows: Remove-Item C:\tetherctl -Recurse -Force
  ```

---

## Referencia completa de `tether.toml` y variables `TETHER_*`

Todas las secciones usan `#[serde(deny_unknown_fields)]`: nunca se aceptan contraseñas, tokens ni API keys en texto plano dentro de `tether.toml`.

### Sección `[cloud]` (opcional, Vultr API v2)

| Campo | Default | Descripción |
| --- | --- | --- |
| `provider` | `"vultr"` | Proveedor cloud (`Provider` trait) |
| `api_key_env` | `"TETHER_VULTR_API_KEY"` | Variable de entorno / keyring `"tetherctl"` con la API key |
| `default_region` | `"mia"` | Región por defecto |
| `default_plan` | `"vc2-1c-1gb"` | Plan por defecto |
| `default_os` | `"ubuntu-24.04"` | Imagen de SO por defecto |
| `ssh_key_path` | `"~/.ssh/id_ed25519.pub"` | Ruta a la **llave pública** subida a Vultr |
| `hourly_rate_usd` | `None` | Tarifa manual opcional (si se omite consulta `/v2/plans`) |

### Sección `[agent]`

| Campo | Default | Descripción |
| --- | --- | --- |
| `listen` | `"127.0.0.1:9010"` | Dirección local donde escucha el servidor JSON-RPC 2.0 |
| `control_port` | `9010` | Puerto en `127.0.0.1` del VPS expuesto mediante `-R` |
| `token_env` | `"TETHER_AGENT_TOKEN"` | Variable de entorno / keyring con el secreto compartido |
| `ssh_host` | `"auto"` | Host/IP del VPS (o `"auto"` usando estado cloud local) |
| `ssh_port` | `22` | Puerto SSH del VPS para el canal de control |
| `ssh_user` | `"root"` | Usuario SSH en el VPS |
| `identity_file` | `None` | Llave privada SSH; si se omite usa `ssh-agent` |
| `known_hosts_file` | `"~/.ssh/known_hosts"` | Ruta opcional a `known_hosts` |
| `profiles` | `[]` | Lista de perfiles de datos supervisados por el agente |
| `allow_remote_destroy` | `false` | Permite `destroy_cloud` por RPC (desactivado por seguridad) |
| `name` | `"local-agent"` | Nombre lógico reportado en `agent.json` y `hello` |

### Sección `[endpoints.<nombre>]` (registro de endpoints para `remote`, alias heredado `[remote_endpoints.<nombre>]`)

Define los saltos VPS hacia agentes remotos para `tetherctl remote --endpoint <nombre> <status|start|stop|health|logs|report>`:

| Campo | Default | Descripción |
| --- | --- | --- |
| `vps_host` / `ssh_host` | _(obligatorio)_ | IP/dominio del VPS puente (o `"auto"` usando estado cloud local) |
| `vps_port` / `ssh_port` | `22` | Puerto SSH del VPS |
| `vps_user` / `ssh_user` | `"root"` | Usuario SSH en el VPS |
| `identity_file` | `None` | Llave privada (o `ssh-agent` si se omite) |
| `control_port` | `9010` | Puerto remoto donde el agente registró su `-R` |
| `token_env` | `"TETHER_AGENT_TOKEN"` | Variable/keyring con el token del agente remoto |
| `known_hosts_file` | `"~/.ssh/known_hosts"` | Archivo `known_hosts` |

Si se omite `--endpoint` en `tetherctl remote`, se usa automáticamente `remote_agent` del perfil (o el único endpoint si solo hay uno).

### Campos de `[profiles.<nombre>]`

| Campo | Default | Descripción |
| --- | --- | --- |
| `mode` | _(obligatorio)_ | `"local"` (`-L`) o `"reverse"` (`-R`) |
| `ssh_host` | _(obligatorio)_ | Host/IP del salto SSH (o `"auto"` usando instancia cloud) |
| `ssh_port` | `22` | Puerto SSH principal |
| `tunnel_port` / `tunnel_ports` | `[]` | Puerto alternativo o lista ordenada de respaldo (ej. `[8080, 443, 80, 8443, 2222]`) |
| `ssh_user` | _(obligatorio)_ | Usuario SSH |
| `identity_file` | `None` | Llave privada; si se omite usa `SSH_AUTH_SOCK` (Linux) o OpenSSH pipe/Pageant (Windows) |
| `local_bind` / `remote_bind` | _(obligatorios)_ | Endpoints `host:port` del forward `-L` / `-R` |
| `health_url` | `http://<local_bind>/` | URL local sondeada por `health`, watchdog y TUI |
| `check_interval_secs` | `20` | Periodo del watchdog anti-zombi |
| `max_failures` | `3` | Fallos consecutivos antes de matar y relanzar SSH |
| `keepalive_jitter_secs` | `0` | Variación ± en segundos sobre `ServerAliveInterval=15s` (ej. `3` → `12..=18s`) |
| `proxy_command` | `None` | **Uso exclusivo para entornos con proxy obligatorio** (ej. HTTP CONNECT `"nc -X connect -x proxy:8080 %h %p"`). Sustituye `%h`/`%p` en `russh` y pasa `-o ProxyCommand=...` en `openssh` |
| `backend` | `"russh"` | `"russh"` (embebido, recomendado) o `"openssh"` |
| `cloud_ttl_hours` | `0` | `> 0`: modo efímero autodestruible; `0`: modo persistente |
| `auto_destroy_on_stop` | `false` | Destruye la instancia automáticamente en `session stop` |
| `max_cost_usd` | `None` | Tope duro de costo en USD para modo efímero |
| `remote_agent` | `None` | Nombre lógico de `[endpoints.<nombre>]` asociado al perfil |
| `duckdns_domain` | `None` | Subdominio DuckDNS para `cloud update-dns` tras `recreate` |

### Variables de entorno `TETHER_*`

| Variable | Uso | Default |
| --- | --- | --- |
| `TETHER_CONFIG` | Ruta alternativa a `tether.toml` | `tether.toml` |
| `TETHER_PROFILE` | Perfil por defecto si se omite `--profile` | _(ninguno)_ |
| `TETHER_LOG` | Nivel de log (`error`, `warn`, `info`, `debug`, `trace`) | `info` |
| `TETHER_VULTR_API_KEY` | API key Vultr v2 (o keyring `"tetherctl"`) | _(obligatoria para `cloud`)_ |
| `TETHER_AGENT_TOKEN` | Token compartido para `agent` y `remote` (o keyring `"tetherctl"`) | _(obligatorio para `agent`/`remote`)_ |
| `TETHER_OWNER` | Opcional: añade tag `owner:<valor>` al crear instancias cloud | _(ninguno)_ |
| `TETHER_PURPOSE` | Opcional: añade tag `purpose:<valor>` al crear instancias cloud | _(ninguno)_ |
| `TETHER_DUCKDNS_TOKEN` | Token para actualización DuckDNS (`cloud update-dns`) | _(opcional)_ |
| `TETHER_STATE_DIR` | Directorio alternativo para estado y logs | Datos locales del SO |

---

## Comandos CLI (`init`, `clean`, `attach`, `doctor`, `cloud`, `session`, `report`)

### `init` (asistente CLI) y `clean` (limpieza local segura)
```bash
# Asistente guiado que valida y genera tether.toml (en la TUI también con tecla 'n')
tetherctl init --out tether.toml

# Elimina state/<perfil>.json, state/cloud-<perfil>.json y logs rotados (NUNCA toca instancias cloud)
tetherctl clean --profile lab-http --yes

# Elimina todos los estados y logs locales tras confirmación (o --yes)
tetherctl clean --all --yes
```

### `attach` (para perfiles `-L` sobre un salto remoto)
Antes de abrir el forward local `-L`, verifica mediante `direct-tcpip` que `<vps>:<remote_bind>` esté escuchando:
```bash
# Falla inmediatamente con mensaje claro si el endpoint remoto aún no empuja el túnel:
tetherctl attach --profile lab-http

# Espera hasta 120s reintentando cada 3s hasta que el remoto esté activo:
tetherctl attach --profile lab-http --wait --timeout 120
```

### `doctor` (diagnóstico preflight)
Verifica `tether.toml`, existencia/permisos de `identity_file` (o `ssh-agent`), DNS, puertos TCP en `tunnel_ports`, banner SSH, `known_hosts` (detecta cambios MITM `KeyChanged`), `health_url` y estado cloud (`TTL`/`max_cost_usd`):
```bash
tetherctl doctor --profile lab-http
tetherctl doctor --profile lab-http --json
```

### Endurecimiento cloud, `tags`, `tunnel_ports`, `max_cost_usd`, `cloud reap` y DuckDNS
- **Restricción en `/root/.ssh/authorized_keys`:** `cloud create` (`v0.3.1+`) genera `cloud-init` deshabilitando `ssh.socket`, abriendo todos los puertos de `tunnel_ports` en `sshd` y `ufw`, y anteponiendo a la clave pública:
  `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` para cada puerto de **`tunnel_ports`**, el puerto de **`remote_bind`** y el **`control_port`** del agente (default `9010`).
- **Fallback de puertos (`tunnel_ports`):** al conectar o crear, se prueban en orden y se guarda el primero alcanzable en `active_tunnel_port`.
- **Etiquetado cloud (`tags`):** además del `label` (`<label_prefix>-<perfil>`), `cloud create` envía tags `["owner:<TETHER_OWNER>", "profile:<perfil>", "purpose:<TETHER_PURPOSE>"]` (incluyendo `owner` y `purpose` cuando sus variables están definidas) y los muestra en `cloud status` (`TAGS`) y en el panel Cloud de la TUI.
- **Tope duro de costo (`max_cost_usd`):** si el costo estimado alcanza `max_cost_usd`, `cloud watchdog` detiene los túneles, destruye la instancia y registra el evento en `state/<perfil>.json`.
- **Limpieza de huérfanas (`cloud reap`) y cambio de IP (`DuckDNS`):**
  ```bash
  tetherctl cloud reap --prefix tether          # Vista previa de huérfanas sin estado local
  tetherctl cloud reap --prefix tether --yes    # Destruir únicamente esas huérfanas
  tetherctl cloud recreate --profile lab-ethernet --yes
  tetherctl cloud update-dns --profile lab-ethernet
  ```

---

## Modos de vida, resiliencia con jitter y túneles por Ethernet

- **Backoff con jitter ±20%:** cada reconexión usa la secuencia exponencial `3, 5, 10, 20, 30s` con aleatoriedad ±20%, y `keepalive_jitter_secs` varía `ServerAliveInterval` alrededor de `15s`.
- **Efímero (`cloud_ttl_hours > 0` o `auto_destroy_on_stop = true`):** `cloud watchdog` destruye al superar TTL o `max_cost_usd`.
- **Persistente (`cloud_ttl_hours = 0`):** sin autodestrucción por TTL; pensado para equipos Linux/Windows conectados por Ethernet semanas o meses usando:
  ```bash
  sudo tetherctl --config /etc/tetherctl/tether.toml install-service --profile lab-ethernet --system
  sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
  ```
  Las unidades `systemd` incluyen `After=network-online.target`, `Wants=network-online.target`, `Restart=always`, `RestartSec=5`, logs rotativos (`5 MiB × 3`) y (para perfiles/agentes con host concreto distinto de `"auto"`) `ExecStartPre=/bin/sh -c 'for i in $(seq 1 30); do nc -z <ssh_host> <ssh_port> && exit 0; sleep 2; done; exit 1'` antes de lanzar el túnel. En Windows, la Scheduled Task usa `<BootTrigger>` y `<LogonType>S4U</LogonType>`.

---

## Contratos de estado, logs rotativos y esquemas JSON/Reporte

- **`state/agent.json` (`0600`):** `{ name, listen, control_port, ssh_host, connected, pid, last_error, updated_at }`.
- **`state/<perfil>.json` (`0600`):** incluye `active_tunnel_port`, `control_channel_connected`, `remote_endpoint_name`, `latency_history` (últimos 60 checks) y `session_ended_at`.
- **`tetherctl report --profile <p> --pru-id PRU-001 --out report.md --json out.json`:** incluye `session_started_at`, `session_ended_at`, `reconnect_count`, `effective_uptime`, `tunnel_port_active`, `sanitized_payload_sha256` (SHA-256 hex sobre payload sanitizado + cabeceras permitidas + estado) y `registro_pruebas_row` (fila Markdown lista para pegar en `registro_pruebas.md`).

---

## Guía de operación para Agentes de IA y automatización

1. **Nunca ejecutes `tetherctl` sin subcomando en entornos no interactivos:** usa subcomandos o `--no-tui`.
2. **Usa `--json`** en `status`, `health`, `doctor`, `cloud status|list|reap`, `session start` y `remote *`.
3. **Usa `--yes` (y `--force`)** en `cloud destroy`, `cloud recreate`, `cloud reap`, `clean` y `remote destroy-cloud`.
4. **Inspecciona servicios con `--dry-run`** antes de instalar unidades `systemd` o tareas de Windows.
5. **Códigos de salida:** `0` éxito; `1` error de config/red/API/doctor `FAIL`; `2` `health` ejecutado con destino no alcanzable.
6. **Limpieza final obligatoria:** verifica `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether` para no dejar instancias cobrando.

---

## Seguridad, invariantes y puntos de extensión

- **Invariantes preservadas:** SSH estrictamente `-N` (sin shell ni exec remoto); sin contraseñas ni tokens en `tether.toml`; `authorized_keys` cloud bloqueado con `restrict,port-forwarding,permitlisten=...`; sanitización integral de logs/errores/URLs; health check sin lectura de cuerpo y con lista blanca `Server`, `X-Powered-By`, `Content-Type`; estado JSON atómico con permisos `0600` en Unix; rotación de logs `5 MiB × 3`.
- **Extensibilidad:** implementa el trait `Provider` en [`src/cloud.rs`](src/cloud.rs) para nuevos proveedores cloud, o añade comandos a la paleta `PALETTE_COMMANDS` en [`src/tui.rs`](src/tui.rs) / métodos al despachador JSON-RPC en [`src/agent.rs`](src/agent.rs) manteniendo el handshake obligatorio `hello` + verificación de token en tiempo constante ([`src/rpc.rs`](src/rpc.rs)).

---

## Estructura del repositorio y licencia

```text
tether-ctl/
├── .github/workflows/release.yml   # CI (Ubuntu/Windows) y publicación de releases estáticos
├── CHANGELOG.md                    # Historial de cambios (v0.1.0 – v0.3.1)
├── tether.toml.example             # Plantilla v0.3.1 ([cloud], [agent], [endpoints], [profiles] y combos)
├── LICENSE                         # MIT
├── Cargo.toml                      # Crate binario tetherctl v0.3.1 (edición 2024)
├── README.md                       # Manual técnico completo (TUI, Win/Linux 2x2 y CLI)
└── src/
    ├── main.rs                     # Entrypoint, onboarding zero-config, logger rotativo y despacho CLI
    ├── cli.rs                      # CLI clap: TUI, init, clean, agent, remote, attach, doctor, cloud, session, service
    ├── config.rs                   # Validación estricta TOML y persistencia atómica Config::save
    ├── rpc.rs                      # Protocolo JSON-RPC 2.0 por líneas, framing y auth por token
    ├── agent.rs                    # Daemon tetherctl agent, canal de control -R y state/agent.json
    ├── remote.rs                   # Cliente tetherctl remote vía SSH -L y JSON-RPC
    ├── cloud.rs                    # Provider/VultrProvider, cloud-init restringido, tags, max_cost_usd, reap, DuckDNS
    ├── ssh.rs                      # russh (-N), ssh-agent, keepalive jitter, ProxyCommand y fallback de puertos
    ├── supervisor.rs               # Watchdog anti-zombi, backoff ±20%, clean, attach, doctor y logs rotativos
    ├── health.rs                   # Sonda HTTP/TCP y sanitización de cabeceras, URLs y errores
    ├── report.rs                   # Reportes Markdown/JSON con SHA-256 y fila registro_pruebas.md
    ├── service.rs                  # Unidades systemd (ExecStartPre) y Task Scheduler XML S4U
    └── tui.rs                      # TUI: Paleta (:), Endpoints, Doctor, Sesión, Sparkline, Gauge, Pánico, Visor y Wizards
```

Distribuido bajo licencia **[MIT](LICENSE)**.
