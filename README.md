# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust para administrar túneles SSH locales (`-L`) e inversos (`-R`), con interfaz TUI interactiva a pantalla completa, aprovisionamiento automático en Vultr API v2, watchdog anti-zombie y anti-TTL, verificación de salud HTTP sin secretos y reportes técnicos.**

Diseñada para **diagnóstico de conectividad y auditoría de infraestructura autorizada** en **Linux x86_64** y **Windows x86_64** (consola nativa, PowerShell o Git Bash), compilada como **un único binario estático** sin Python, Node ni runtimes externos.

---

## Tabla de contenidos

1. [Advertencia de facturación cloud](#advertencia-de-facturación-cloud)
2. [Arquitectura general](#arquitectura-general)
3. [Instalación y compilación](#instalación-y-compilación)
4. [Configuración (`tether.toml` y variables de entorno)](#configuración-tethertoml-y-variables-de-entorno)
5. [Interfaz TUI interactiva (modo por defecto)](#interfaz-tui-interactiva-modo-por-defecto)
6. [Ciclo de vida cloud (Vultr API v2)](#ciclo-de-vida-cloud-vultr-api-v2)
7. [Modos de vida: Efímero vs. Persistente](#modos-de-vida-efímero-vs-persistente)
8. [Caso de uso: Túnel de larga duración por Ethernet (semanas o meses)](#caso-de-uso-túnel-de-larga-duración-por-ethernet-semanas-o-meses)
9. [Referencia de comandos CLI](#referencia-de-comandos-cli)
10. [Guía de operación para Agentes de IA y automatización](#guía-de-operación-para-agentes-de-ia-y-automatización)
11. [Seguridad y modelo de amenazas](#seguridad-y-modelo-de-amenazas)
12. [Estructura del proyecto](#estructura-del-proyecto)

---

## Advertencia de facturación cloud

> **AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.**

En proveedores cloud como Vultr, una instancia detenida (`power off` / `stopped`) sigue reservando IP, CPU y disco y **continúa facturando cada hora**. Para detener los cargos debes destruir la instancia explícitamente mediante:
- `tetherctl cloud destroy --profile <perfil>`
- `tetherctl session stop --profile <perfil> --destroy`
- La tecla `d` dentro de la TUI (con modal de confirmación)
- O de forma automática con `tetherctl cloud watchdog` cuando el perfil está en modo **efímero** (`cloud_ttl_hours > 0`).

---

## Arquitectura general

```text
+-----------------------------------------------------------------------+
|                         tetherctl (binario único)                     |
+-----------------------+-----------------------+-----------------------+
| TUI interactiva       | Supervisor de túnel   | Ciclo de vida Cloud   |
| (ratatui + crossterm) | + Watchdog anti-zombie| (Provider / Vultr v2) |
+-----------+-----------+-----------+-----------+-----------+-----------+
            |                       |                       |
            | estado JSON           | russh (-N, sin shell) | HTTPS rustls
            v                       v                       v
  ~/.local/share/tetherctl   [Puerto local/remoto]   [Instancia Vultr]
  - state/<perfil>.json      ServerAliveInterval=15  cloud-init endurecido
  - state/cloud-<p>.json     ServerAliveCountMax=3   SSH puerto 22 + tunnel_port
  - logs/tetherctl.log       TCPKeepAlive=yes        AllowTcpForwarding yes
    (rotación 5 MiB x 3)     Backoff 3..30s          ufw habilitado
```

### Motor SSH embebido (`russh`)
- Por defecto usa **`russh` embebido en Rust puro**: en Windows **no depende de `ssh.exe` ni de Git Bash**, y en Linux no depende de procesos externos.
- Soporta opcionalmente `backend = "openssh"` con banderas no interactivas equivalentes.
- Aplica siempre semántica **`-N`** (solo forwarding `-L` / `-R`; **nunca** abre shell remota ni ejecuta comandos arbitrarios).
- Opciones obligatorias garantizadas:
  - `ServerAliveInterval=15` y `ServerAliveCountMax=3`
  - `TCPKeepAlive=yes` (keepalive a nivel de socket TCP con `socket2`)
  - `ExitOnForwardFailure=yes`
  - `StrictHostKeyChecking=accept-new` (validación y aprendizaje automático en `known_hosts`)
- Watchdog anti-zombi cada `check_interval_secs` (20 s por defecto): prueba conexión TCP al bind local (y sonda HTTP en modo `local`); tras `max_failures` (3 por defecto) fallos consecutivos, termina la sesión y reconecta con backoff exponencial (`3s -> 5s -> 10s -> 20s -> 30s`).

---

## Instalación y compilación

### Desde código fuente (Rust 1.89+)

```bash
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl

# Compilación optimizada estándar
cargo build --release
./target/release/tetherctl --help
```

### Compilar binario estático multiplataforma

```bash
# Linux x86_64 estático (musl)
cargo zigbuild --release --target x86_64-unknown-linux-musl

# Windows x86_64 estático (en PowerShell / MSVC)
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc
```

---

## Configuración (`tether.toml` y variables de entorno)

Copia `tether.toml.example` a `tether.toml`:

```toml
[cloud]
provider = "vultr"
api_key_env = "TETHER_VULTR_API_KEY"
default_region = "mia"
default_plan = "vc2-1c-1gb"
default_os = "ubuntu-24.04"
ssh_key_path = "~/.ssh/id_ed25519.pub"
# hourly_rate_usd = 0.007

# MODO EFÍMERO (48h de TTL, se autodestruye con `cloud watchdog`)
[profiles.lab-http]
mode = "local"
ssh_host = "auto"                  # toma la IP de la instancia creada por Vultr
ssh_port = 22
tunnel_port = 8080                 # puerto adicional abierto por cloud-init en sshd/ufw
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 48
auto_destroy_on_stop = false
label_prefix = "tether"

# MODO PERSISTENTE (semanas o meses conectado por Ethernet)
[profiles.lab-ethernet]
mode = "reverse"
ssh_host = "mi-equipo.duckdns.org"
ssh_port = 8080
tunnel_port = 8080
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:8080"
remote_bind = "127.0.0.1:9000"
health_url = "http://127.0.0.1:8080/login.php"
check_interval_secs = 20
max_failures = 3
cloud_ttl_hours = 0                # 0 = persistente (nunca autodestruye)
auto_destroy_on_stop = false
duckdns_domain = "mi-equipo"
```

### Variables de entorno y credenciales

| Variable | Uso | Por defecto |
| --- | --- | --- |
| `TETHER_CONFIG` | Ruta al archivo `tether.toml` | `tether.toml` |
| `TETHER_PROFILE` | Perfil por defecto si no se pasa `--profile` | _(ninguno)_ |
| `TETHER_LOG` | Nivel de log (`error`, `warn`, `info`, `debug`, `trace`) | `info` |
| `TETHER_VULTR_API_KEY` | API key de Vultr v2 (o en keyring del SO) | _(obligatoria para `cloud`)_ |
| `TETHER_DUCKDNS_TOKEN` | Token para `cloud update-dns` | _(opcional)_ |
| `TETHER_STATE_DIR` | Directorio alternativo para estado/logs | Directorio local de datos del SO |

#### Configurar `TETHER_VULTR_API_KEY`

- **Linux (bash/zsh):**
  ```bash
  export TETHER_VULTR_API_KEY="tu_api_key_de_vultr"
  ```
- **Windows (PowerShell):**
  ```powershell
  $env:TETHER_VULTR_API_KEY = "tu_api_key_de_vultr"
  ```
- **Windows (Git Bash):**
  ```bash
  export TETHER_VULTR_API_KEY="tu_api_key_de_vultr"
  ```
- **Keyring del SO (opcional):** Si `TETHER_VULTR_API_KEY` no está definida en el entorno, `tetherctl` consulta el keyring del sistema bajo el servicio `tetherctl` y la cuenta `TETHER_VULTR_API_KEY`. Nunca guardes la clave en `tether.toml`.

---

## Interfaz TUI interactiva (modo por defecto)

Ejecutar `tetherctl` **sin argumentos** (o `tetherctl tui` / `tetherctl status --tui`) abre la TUI en pantalla completa con refresco automático cada **2 segundos** sin bloquear la interfaz:

```text
+-------------------------------------------------------+----------------------------------+
| tetherctl  Perfil: lab-http | UTC | Costo | TTL | OK  | (spinner) Operación en curso...  |
+------------------+------------------------------------+----------------------------------+
| Perfiles         | Instancia Cloud                                                       |
| > [RUN] lab-http | ID, IP, región, plan, uptime, TTL restante, costo USD, aviso de cobro   |
|   [OFF] lab-eth  +-----------------------------------------------------------------------+
|                  | Túneles SSH                                                           |
|                  | PROFILE | MODE | LOCAL_BIND | REMOTE_BIND | PID | STATE | HEALTH | UP |
+------------------+-----------------------------------------------------------------------+
| Logs [Nivel: TODOS]                                                                      |
| [16:40:12] INFO  Túnel iniciado y bajo supervisión...                                    |
+------------------------------------------------------------------------------------------+
| [Tab] Panel [j/k] Navegar [s] Start [x] Stop [c] Crear [d] Destruir [h] Health [?] Ayuda |
+------------------------------------------------------------------------------------------+
```

### Atajos de teclado de la TUI

| Tecla | Acción |
| --- | --- |
| `Tab` / `Shift+Tab` | Cambiar el panel activo (Perfiles, Cloud, Túneles, Logs) |
| `↑` / `↓` o `j` / `k` | Navegar perfiles o hacer scroll en el panel de logs |
| `Enter` | Mostrar modal con el detalle completo del perfil seleccionado |
| `s` | Iniciar supervisor del túnel en segundo plano (`start`) |
| `x` | Detener supervisor y túnel del perfil (`stop`) |
| `c` | Crear o recrear instancia cloud (con modal de confirmación y spinner) |
| `d` | Destruir instancia cloud del perfil (con modal de confirmación) |
| `h` | Ejecutar health check HTTP local en segundo plano |
| `r` | Refrescar estado y logs inmediatamente |
| `l` | Alternar filtro de nivel de logs (`TODOS -> INFO -> WARN -> ERROR`) |
| `Ctrl+l` | Limpiar la vista actual de logs |
| `/` | Activar búsqueda de texto en vivo sobre los logs |
| `?` | Abrir modal de ayuda |
| `q` | Salir (muestra confirmación si existen túneles activos) |

Para usar salida plana en terminal o scripts sin TUI: `tetherctl --no-tui`.

---

## Ciclo de vida cloud (Vultr API v2)

Flujo típico sin entrar nunca al panel web de Vultr: **Crear -> Usar -> Monitorear -> Reportar -> Destruir**.

```bash
# 1. Crear instancia y esperar hasta que SSH esté listo (cloud-init aplicado)
tetherctl cloud create --profile lab-http

# 2. O hacerlo todo en un solo comando (crea si falta + levanta túnel + health check)
tetherctl session start --profile lab-http

# 3. Consultar estado de instancias, TTL restante y costo acumulado
tetherctl cloud status
tetherctl status --no-tui

# 4. Verificar salud HTTP local sin exponer cookies/tokens
tetherctl health --profile lab-http

# 5. Generar reportes técnicos sanitizados (incluyen instance_id, región, plan, costo)
tetherctl report --profile lab-http --out report.md --json out.json

# 6. Detener sesión y destruir instancia para detener el cobro
tetherctl session stop --profile lab-http --destroy
# o explícitamente:
tetherctl cloud destroy --profile lab-http --yes --force
```

### Operaciones adicionales de recuperación y DNS

- **Recrear instancia con IP nueva en un paso:**
  ```bash
  tetherctl cloud recreate --profile lab-http --yes
  ```
- **Listar instancias en Vultr por `label_prefix` (útil si perdiste el estado local):**
  ```bash
  tetherctl cloud list --profile lab-http
  ```
- **Adoptar una instancia existente en el estado local:**
  ```bash
  tetherctl cloud adopt --profile lab-http --instance-id <uuid-vultr>
  ```
- **Actualizar DNS dinámico (DuckDNS) tras crear o recrear:**
  ```bash
  export TETHER_DUCKDNS_TOKEN="tu_token_duckdns"
  tetherctl cloud update-dns --profile lab-ethernet
  ```

---

## Modos de vida: Efímero vs. Persistente

| Característica | Modo Efímero (`cloud_ttl_hours > 0` o `auto_destroy_on_stop = true`) | Modo Persistente (`cloud_ttl_hours = 0`, `auto_destroy_on_stop = false`) |
| --- | --- | --- |
| **Uso típico** | Auditorías puntuales de horas o pocos días | Enlace continuo por Ethernet durante semanas o meses |
| **Comportamiento de `cloud watchdog`** | Cada 5 min verifica TTL; al vencer, detiene túneles y **destruye la instancia** | Cada 5 min verifica; **nunca destruye** la instancia |
| **Destrucción** | Automática por TTL o manual (`cloud destroy`) | **Solo** explícita con `cloud destroy` |

---

## Caso de uso: Túnel de larga duración por Ethernet (semanas o meses)

Para un equipo Linux interno conectado por Ethernet que debe mantener un túnel inverso (`-R`) durante semanas o meses sobre cortes de red, suspensiones o reinicios:

1. Configura el perfil `lab-ethernet` en `/etc/tetherctl/tether.toml` con `cloud_ttl_hours = 0` y `mode = "reverse"`.
2. Instala el servicio `systemd` de sistema (o de usuario con linger):

```bash
# Opción A: Servicio de sistema (arranca con el equipo sin sesión de usuario)
sudo ./tetherctl --config /etc/tetherctl/tether.toml install-service --profile lab-ethernet --system

# Opción B: Servicio de usuario con persistencia sin login
./tetherctl --config ~/.config/tetherctl/tether.toml install-service --profile lab-ethernet
loginctl enable-linger "$USER"
```

La unidad generada incluye `After=network-online.target`, `Wants=network-online.target`, `Restart=always` y `RestartSec=5`.
- Si el cable Ethernet se desconecta y vuelve, o si el equipo entra en suspensión y despierta, el watchdog detecta la caída en ≤ 20–60 s y reconecta con backoff exponencial (`3s..30s`).
- Los logs rotan automáticamente cada 5 MiB (máximo 3 archivos históricos) para no llenar el disco en meses de operación.

### Persistencia equivalente en Windows

```powershell
# Arranca al iniciar Windows aunque no haya sesión interactiva (ejecutar como Administrador)
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --profile lab-ethernet --system

# Para instalar también el watchdog cloud de TTL cada 5 minutos:
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --profile lab-http --watchdog --system
```

---

## Referencia de comandos CLI

| Comando | Descripción |
| --- | --- |
| `tetherctl` / `tetherctl tui` | Abre la TUI interactiva a pantalla completa |
| `tetherctl --no-tui` | Muestra la tabla plana de estado de túneles |
| `tetherctl up --profile <p>` | Ejecuta el supervisor del túnel en primer plano |
| `tetherctl status [--tui] [--json] [--profile <p>]` | Estado de túneles en tabla, TUI o JSON |
| `tetherctl health --profile <p> [--json]` | Sonda HTTP local (latencia, código HTTP, cabeceras seguras) |
| `tetherctl report --profile <p> --out r.md --json r.json [--no-probe]` | Genera reportes Markdown y JSON sanitizados |
| `tetherctl install-service --profile <p> [--system] [--watchdog] [--dry-run]` | Instala servicio systemd o tarea programada Windows |
| `tetherctl uninstall-service --profile <p> [--system] [--watchdog]` | Detiene y elimina el servicio o tarea programada |
| `tetherctl cloud create --profile <p> [--ttl <h>]` | Crea instancia cloud con cloud-init y espera SSH |
| `tetherctl cloud destroy --profile <p> [--yes] [--force]` | Destruye instancia cloud y limpia estado local |
| `tetherctl cloud recreate --profile <p> [--yes]` | Destruye + crea + prepara en un paso |
| `tetherctl cloud status [--profile <p>] [--json]` | Estado, uptime, TTL y costo estimado |
| `tetherctl cloud adopt --profile <p> --instance-id <id>` | Adopta instancia existente al estado local |
| `tetherctl cloud list [--profile <p>] [--json]` | Lista instancias en Vultr por prefijo de etiqueta |
| `tetherctl cloud watchdog --profile <p>` | Demonio cada 5 min para autodestrucción de TTL efímero |
| `tetherctl cloud update-dns --profile <p>` | Actualiza DuckDNS con la IP actual de la instancia |
| `tetherctl session start --profile <p> [--fresh] [--ttl <h>] [--json]` | Flujo completo: crear/verificar cloud + túnel + health |
| `tetherctl session stop --profile <p> [--destroy]` | Detiene túnel y opcionalmente destruye instancia |

---

## Guía de operación para Agentes de IA y automatización

Si un agente de IA o pipeline CI/CD opera `tetherctl`:

1. **Evita bloquear la terminal con la TUI:** pasa siempre un subcomando explícito o `--no-tui`.
2. **Salida estructurada JSON:** usa `--json` en `status`, `health`, `cloud status`, `cloud list`, `session start` y `report --json <ruta>`.
3. **Operaciones no interactivas:** pasa `--yes` (y `--force` si hay túneles activos) en `cloud destroy` y `cloud recreate` para evitar prompts de confirmación en `stdin`.
4. **Inspección previa de servicios:** usa `install-service --dry-run` antes de tocar `systemd` o `schtasks`.
5. **Códigos de salida:**
   - `0`: operación exitosa (en `health`, endpoint HTTP alcanzable).
   - `1`: error de configuración, red, API o cancelación.
   - `2`: `health` ejecutado correctamente, pero el endpoint local no es alcanzable.
6. **Ubicación de estado y logs:**
   - Linux: `~/.local/share/tetherctl/state/` y `~/.local/share/tetherctl/logs/tetherctl.log` (o `$TETHER_STATE_DIR`).
   - Windows: `%LOCALAPPDATA%\tetherctl\state\` y `%LOCALAPPDATA%\tetherctl\logs\tetherctl.log`.
7. **Regla de oro para agentes:** antes de terminar una tarea con instancias efímeras, verifica `tetherctl cloud status --json` y destruye cualquier instancia temporal con `tetherctl cloud destroy --profile <p> --yes --force` salvo que el usuario pidiera modo persistente.

---

## Seguridad y modelo de amenazas

- **Cero contraseñas o API keys en disco de configuración:** `tether.toml` rechaza campos desconocidos (`deny_unknown_fields`).
- **Permisos restrictivos:** los archivos `cloud-*.json` y `<perfil>.json` se escriben atómicamente con permisos `0600` en Unix.
- **Sanitización integral:** `Authorization`, `Bearer`, `Cookie`, `Set-Cookie`, `password=`, `token=`, `secret=`, `api_key=`, credenciales en URL (`user:pass@`) y bloques `PRIVATE KEY` se redactan automáticamente en logs, UI, errores y reportes.
- **Health check seguro:** descarta el cuerpo HTTP sin leerlo, no sigue redirecciones y solo expone `Server`, `X-Powered-By` y `Content-Type`.

---

## Estructura del proyecto

```text
src/
├── main.rs        # Punto de entrada, logging rotativo y despacho de subcomandos
├── cli.rs         # CLI clap (derive): TUI por defecto, cloud, session, service, report
├── config.rs      # Configuración TOML ([cloud] + [profiles.*]) y validación estricta
├── cloud.rs       # Trait Provider, VultrProvider, cloud-init, watchdog TTL, session, DuckDNS
├── ssh.rs         # Motor SSH embebido russh (-N, keepalives, accept-new, -L/-R) y fallback OpenSSH
├── supervisor.rs  # Backoff 3..30s, watchdog anti-zombi, rotación de logs y control de procesos
├── health.rs      # Sonda HTTP/TCP y sanitización de cabeceras, URLs y errores
├── report.rs      # Reportes técnicos Markdown y JSON con métricas cloud y de salud
├── service.rs     # Unidades systemd (túnel y watchdog) y XML de Windows Task Scheduler
└── tui.rs         # Interfaz TUI ratatui a pantalla completa con spinners, filtros y modales
```

---

## Licencia

Distribuido bajo licencia [MIT](LICENSE).
