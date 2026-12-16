# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust para administrar túneles SSH locales (`-L`) e inversos (`-R`), con interfaz TUI interactiva a pantalla completa, ciclo de vida automático en Vultr API v2, watchdog anti-zombi y anti-TTL, verificación de salud HTTP sin exposición de secretos y reportes técnicos en Markdown y JSON.**

Diseñada para **diagnóstico de conectividad y auditoría de infraestructura autorizada** en **Linux x86_64** y **Windows x86_64** (consola nativa, PowerShell o Git Bash), compilada como **un único binario estático** sin Python, Node ni runtimes externos.

Este documento está escrito como **manual integral autosuficiente**: cualquier operador humano, ingeniero colaborador o agente de IA puede entender su arquitectura interna, operarlo de extremo a extremo, auditar su modelo de seguridad y proponer mejoras arquitectónicas sin necesidad de leer el código fuente en Rust.

---

## Tabla de contenidos

1. [Advertencia crítica de facturación cloud](#advertencia-crítica-de-facturación-cloud)
2. [Resumen ejecutivo de capacidades](#resumen-ejecutivo-de-capacidades)
3. [Arquitectura interna y flujos de ejecución](#arquitectura-interna-y-flujos-de-ejecución)
4. [Instalación y compilación](#instalación-y-compilación)
5. [Referencia completa de `tether.toml` y variables `TETHER_*`](#referencia-completa-de-tethertoml-y-variables-tether_)
6. [Interfaz TUI interactiva (modo por defecto)](#interfaz-tui-interactiva-modo-por-defecto)
7. [Ciclo de vida cloud automático (Vultr API v2) y `cloud-init`](#ciclo-de-vida-cloud-automático-vultr-api-v2-y-cloud-init)
8. [Modos de vida: Efímero vs. Persistente](#modos-de-vida-efímero-vs-persistente)
9. [Caso de uso: Túnel de larga duración por Ethernet (semanas o meses)](#caso-de-uso-túnel-de-larga-duración-por-ethernet-semanas-o-meses)
10. [Referencia completa de comandos CLI](#referencia-completa-de-comandos-cli)
11. [Contratos de archivos de estado, rotación de logs y esquemas JSON](#contratos-de-archivos-de-estado-rotación-de-logs-y-esquemas-json)
12. [Guía de operación para Agentes de IA y pipelines CI/CD](#guía-de-operación-para-agentes-de-ia-y-pipelines-cicd)
13. [Seguridad, sanitización e invariantes de diseño](#seguridad-sanitización-e-invariantes-de-diseño)
14. [Puntos de extensión y hoja de ruta para propuestas de mejora](#puntos-de-extensión-y-hoja-de-ruta-para-propuestas-de-mejora)
15. [Diagnóstico y resolución de problemas (Troubleshooting)](#diagnóstico-y-resolución-de-problemas-troubleshooting)
16. [Estructura del repositorio y licencia](#estructura-del-repositorio-y-licencia)

---

## Advertencia crítica de facturación cloud

> **AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.**

En Vultr y la mayoría de proveedores cloud, una instancia detenida (`power off` / `stopped`) mantiene reservados su dirección IPv4, CPU y almacenamiento NVMe, por lo que **sigue generando cargos por hora**. La única forma de detener el cobro es **destruir** la instancia mediante alguno de estos mecanismos:

- CLI explícita: `tetherctl cloud destroy --profile <perfil> [--yes] [--force]`
- Cierre de sesión con destrucción: `tetherctl session stop --profile <perfil> --destroy` (o configurando `auto_destroy_on_stop = true`)
- TUI interactiva: tecla `d` sobre el perfil seleccionado (con modal de confirmación)
- Automático por TTL: `tetherctl cloud watchdog --profile <perfil>` cuando `cloud_ttl_hours > 0`

---

## Resumen ejecutivo de capacidades

| Área | Implementación actual (`v0.2.0`) |
| --- | --- |
| **Binario** | Único ejecutable estático en Rust (edición 2024, MSRV 1.89) para Linux y Windows |
| **TUI por defecto** | Pantalla completa (`ratatui` + `crossterm` + `tui-popup` + `throbber-widgets-tui`), refresco cada `2s`, operaciones asíncronas sin bloquear UI |
| **Motor SSH** | `russh` embebido por defecto (sin depender de `ssh.exe` ni Git Bash en Windows) + fallback opcional `openssh` |
| **Seguridad SSH** | Solo forwarding `-L` / `-R` (`-N` sin shell ni exec), solo llave pública, `ServerAliveInterval=15`, `ServerAliveCountMax=3`, `TCPKeepAlive=yes`, `ExitOnForwardFailure=yes`, `StrictHostKeyChecking=accept-new` |
| **Resiliencia** | Watchdog anti-zombi cada `20s` (3 fallos consecutivos -> mata hijo y relanza), backoff exponencial `3s -> 5s -> 10s -> 20s -> 30s`, detección de suspensión/reanudación del equipo |
| **Ciclo de vida Cloud** | Trait `Provider` + `VultrProvider` (`reqwest` con `rustls`), `cloud-init` endurecido, reintentos con backoff, limpieza de huérfanos, adopción, DuckDNS opcional |
| **Modos de vida** | **Efímero** (`cloud_ttl_hours > 0` o `auto_destroy_on_stop = true`) y **Persistente** (`cloud_ttl_hours = 0`) |
| **Persistencia SO** | `systemd` (usuario `default.target` o sistema `multi-user.target`) en Linux y Windows Task Scheduler (`schtasks` / XML `BootTrigger` / `S4U` / `PT0S`) para túnel y `--watchdog` |
| **Observabilidad** | Health check HTTP sin cuerpo ni secretos (`Server`, `X-Powered-By`, `Content-Type`), logs rotativos (5 MiB × 3), reportes Markdown + JSON |

---

## Arquitectura interna y flujos de ejecución

### 1. Topología de procesos y flujo de datos

```text
+------------------------------------------------------------------------------+
|                         tetherctl (binario único)                            |
+----------------------+-------------------------------+-----------------------+
| TUI (ratatui)        | CLI (clap derive)             | Cloud / Session       |
| - Hilo principal UI  | - up / status / health        | - Provider (Vultr v2) |
| - Canal mpsc eventos | - report / install-service    | - cloud-init base64   |
| - Refresco cada 2s   | - cloud * / session *         | - Keyring / Env API   |
+----------+-----------+---------------+---------------+-----------+-----------+
           |                           |                           |
           | lee estado + logs         | spawn / supervisa         | HTTPS (rustls)
           v                           v                           v
+----------------------+   +-----------------------+   +-----------------------+
| Almacenamiento local |   | Supervisor (up)       |   | Proveedor Cloud       |
| - state/<p>.json     |   | - Watchdog cada 20s   |   | (Vultr API v2)        |
| - state/cloud-<p>.json   | - Backoff 3..30s      |   | - /v2/ssh-keys        |
| - logs/tetherctl.log |   | - Salto de reloj      |   | - /v2/instances       |
+----------------------+   +-----------+-----------+   | - /v2/os, /v2/plans   |
                                       |               +-----------------------+
                                       | proceso hijo aislado
                                       v
                           +-----------------------+
                           | Worker SSH (-N)       |
                           | _worker (russh) o ssh |
                           | -L local / -R reverse |
                           +-----------------------+
```

**Por qué el worker SSH corre en un proceso hijo (`_worker` o `ssh`):**
- Si una conexión SSH entra en estado zombi o queda colgada a nivel de socket tras un cambio de interfaz de red o suspensión, el supervisor puede terminar el proceso hijo de forma determinante (`kill` + `wait`) y relanzarlo limpio sin perder su propio estado ni su reloj de backoff.
- En Windows, el proceso hijo y el supervisor lanzado por `session start` o la TUI se crean con `CREATE_NO_WINDOW` (`0x08000000`) para evitar ventanas de consola emergentes y sobrevivir al cierre de Git Bash o de la terminal interactiva.

### 2. Máquina de estados del supervisor y watchdog anti-zombi

```text
  [stopped] --(up / session start)--> [reconnecting] --(spawn worker)--> [running]
     ^                                     ^                                 |
     |                                     |                                 |
  (SIGTERM / Ctrl+C)              (sleep backoff:                 (1) hijo termina, o
                                   3s,5s,10s,20s,30s)             (2) max_failures (3)
                                           |                          seguidos en watchdog
                                           +---(mata hijo)-------------------+
```

Detalles exactos de ejecución del supervisor:
1. **Resolución de host dinámico:** si `ssh_host = "auto"`, antes de cada arranque lee `state/cloud-<perfil>.json` para obtener la IP activa y `tunnel_port`. Si la instancia se recreó con nueva IP, el siguiente ciclo la toma automáticamente.
2. **Sonda inicial y periódica:** ejecuta una sonda a los `2s` de arrancar y luego cada `check_interval_secs` (`20s` por defecto):
   - Prueba conexión TCP a `local_bind` (timeout `5s`; traduce `0.0.0.0` a `127.0.0.1` y `::` a `::1`).
   - Si hay `health_url`, ejecuta un `GET` HTTP (timeout `5s`, sin seguir redirecciones). En modo `local`, un fallo de transporte HTTP también incrementa el contador de fallos (detecta túneles TCP abiertos cuyo extremo remoto murió).
3. **Detección de suspensión del equipo:** en cada tick compara el reloj de pared (`SystemTime`) contra el intervalo esperado; si detecta un salto mayor a `check_interval_secs + 15s`, registra la reanudación tras suspensión y evalúa el túnel de inmediato.
4. **Reset de backoff:** tras `60s` continuos sin fallos consecutivos (`consecutive_failures == 0`), el backoff regresa a `3s`.
5. **Reconciliación de PID (`status` / TUI):** al leer `state/<perfil>.json`, si el `supervisor_pid` guardado ya no existe en el sistema (`/proc/<pid>/stat` distinto de `Z`/`X` en Linux; `OpenProcess` + `STILL_ACTIVE` en Windows), el estado efectivo se degrada automáticamente a `stopped`.

### 3. Flujo de aprovisionamiento `cloud create` / `session start`

```text
  Leer ssh_key_path (~/.ssh/id_ed25519.pub)
         |
         v
  Limpiar instancias huérfanas con la misma etiqueta (`label_prefix-perfil`)
         |
         v
  ensure_ssh_key() --> GET /ssh-keys (reutiliza si existe) o POST /ssh-keys
         |
         v
  POST /instances (region, plan, os_id, sshkey_id, user_data base64 cloud-init)
         |
         +--> [Si falla después de crear] --> DELETE /instances/{id} automático
         |
         v
  Polling GET /instances/{id} cada 5s (hasta 60 intentos) -> status == "active" + IP != 0.0.0.0
         |
         v
  Polling TCP a <IP>:<tunnel_port> cada 5s (hasta 36 intentos) -> SSH + cloud-init listos
         |
         v
  Guardar state/cloud-<perfil>.json (atómico, permisos 0600 en Unix)
```

---

## Instalación y compilación

### Requisitos para compilar desde fuente
- Rust **1.89+** (`rustc --version`).
- En Linux: compilador C estándar (`gcc`/`clang`) y `cmake` (requeridos por `aws-lc-sys` dentro de `russh`/`rustls`).
- En Windows: toolchain `x86_64-pc-windows-msvc` (Visual Studio Build Tools).

```bash
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl

# Compilación release local
cargo build --release
./target/release/tetherctl --help
```

### Compilación estática para distribución

```bash
# Linux x86_64 estático (musl) usando cargo-zigbuild
cargo zigbuild --release --target x86_64-unknown-linux-musl

# Windows x86_64 estático (CRT embebido, en PowerShell)
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc
```

> El workflow [`.github/workflows/release.yml`](.github/workflows/release.yml) automatiza pruebas en `ubuntu-latest` y `windows-latest`, compilación estática para ambas plataformas y publicación de artefactos `.tar.gz`, `.zip` y `SHA256SUMS.txt` al etiquetar `v*`.

---

## Referencia completa de `tether.toml` y variables `TETHER_*`

Tanto `[cloud]` como `[profiles.*]` usan deserialización estricta (`deny_unknown_fields`): **cualquier campo desconocido (por ejemplo `password` o `api_key`) provoca un error inmediato de parseo**.

### Sección `[cloud]` (opcional si solo usas hosts estáticos)

| Campo | Tipo | Default | Descripción |
| --- | --- | --- | --- |
| `provider` | `string` | `"vultr"` | Proveedor cloud (actualmente solo `"vultr"`) |
| `api_key_env` | `string` | `"TETHER_VULTR_API_KEY"` | Nombre de la variable de entorno / entrada de keyring |
| `default_region` | `string` | `"mia"` | Slug de región Vultr por defecto |
| `default_plan` | `string` | `"vc2-1c-1gb"` | Plan Vultr por defecto |
| `default_os` | `string` | `"ubuntu-24.04"` | Nombre o ID numérico del SO en `/v2/os` |
| `ssh_key_path` | `string` | `"~/.ssh/id_ed25519.pub"` | Ruta a la clave pública SSH (`~` se expande en Linux y Windows) |
| `hourly_rate_usd` | `float?` | `None` | Sobreescribe la tarifa/hora estimada (si se omite, consulta `/v2/plans` con fallback interno) |
| `duckdns_token_env` | `string` | `"TETHER_DUCKDNS_TOKEN"` | Variable de entorno con el token para `cloud update-dns` |

### Sección `[profiles.<nombre>]`

| Campo | Tipo | Requerido / Default | Validación / Significado |
| --- | --- | --- | --- |
| `mode` | `"local" \| "reverse"` | **Obligatorio** | `"local"` (`-L`) o `"reverse"` (`-R`) |
| `ssh_host` | `string` | **Obligatorio** | IP, dominio o `"auto"` (resuelve IP viva de `cloud-<perfil>.json`) |
| `ssh_port` | `u16` | `22` | Puerto SSH del servidor remoto (`>= 1`) |
| `tunnel_port` | `u16?` | `None` | Puerto adicional que `cloud-init` abre en `sshd` y `ufw`; si `ssh_host = "auto"`, se usa para conectar |
| `ssh_user` | `string` | **Obligatorio** | Usuario SSH (no vacío) |
| `identity_file` | `string` | **Obligatorio** | Ruta a la llave privada SSH (soporta `~`; sin passphrase para operación desatendida) |
| `local_bind` | `string` | **Obligatorio** | `host:puerto` o `[ipv6]:puerto` local |
| `remote_bind` | `string` | **Obligatorio** | `host:puerto` o `[ipv6]:puerto` remoto |
| `health_url` | `string?` | `None` | Debe iniciar con `http://` o `https://`; si se omite, se usa `http://<local_bind>/` |
| `check_interval_secs` | `u64` | `20` | Segundos entre sondas del watchdog (`>= 1`) |
| `max_failures` | `u32` | `3` | Fallos consecutivos antes de matar y relanzar el hijo SSH (`>= 1`) |
| `backend` | `"russh" \| "openssh"` | `"russh"` | Motor SSH (`russh` embebido recomendado) |
| `known_hosts_file` | `string?` | `"~/.ssh/known_hosts"` | Ruta al archivo `known_hosts` |
| `cloud_ttl_hours` | `u64` | `0` | `> 0` = efímero (horas hasta autodestrucción); `0` = persistente |
| `auto_destroy_on_stop` | `bool` | `false` | Si es `true`, `session stop` destruye la instancia automáticamente |
| `label_prefix` | `string` | `"tether"` | Prefijo para etiqueta `<label_prefix>-<perfil>` en Vultr |
| `cloud_region` | `string?` | `None` | Sobreescribe `[cloud].default_region` para este perfil |
| `cloud_plan` | `string?` | `None` | Sobreescribe `[cloud].default_plan` para este perfil |
| `cloud_os` | `string?` | `None` | Sobreescribe `[cloud].default_os` para este perfil |
| `duckdns_domain` | `string?` | `None` | Subdominio o dominio completo DuckDNS para `cloud update-dns` |

### Variables de entorno

| Variable | Función | Default |
| --- | --- | --- |
| `TETHER_CONFIG` | Ruta alternativa a `tether.toml` | `tether.toml` |
| `TETHER_PROFILE` | Perfil por defecto cuando no se pasa `--profile` | _(ninguno)_ |
| `TETHER_LOG` | Nivel de log (`error`, `warn`, `info`, `debug`, `trace`) | `info` |
| `TETHER_VULTR_API_KEY` | API key de Vultr v2 (si falta, consulta el keyring del SO) | _(obligatoria para `cloud`)_ |
| `TETHER_DUCKDNS_TOKEN` | Token de actualización DuckDNS | _(opcional)_ |
| `TETHER_STATE_DIR` | Directorio alternativo para estado y logs (útil en tests o aislamiento) | Directorio de datos local del SO |

#### Ejemplo completo (`tether.toml.example`)

```toml
[cloud]
provider = "vultr"
api_key_env = "TETHER_VULTR_API_KEY"
default_region = "mia"
default_plan = "vc2-1c-1gb"
default_os = "ubuntu-24.04"
ssh_key_path = "~/.ssh/id_ed25519.pub"

[profiles.lab-http]
mode = "local"
ssh_host = "auto"
ssh_port = 22
tunnel_port = 8080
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
cloud_ttl_hours = 0
auto_destroy_on_stop = false
label_prefix = "tether"
duckdns_domain = "mi-equipo"
```

---

## Interfaz TUI interactiva (modo por defecto)

Ejecutar `tetherctl` sin subcomandos (o `tetherctl tui` / `tetherctl status --tui`) abre la TUI en pantalla completa (`alternate screen`), con un guard de limpieza (`Drop` + panic hook) que siempre restaura la terminal al salir. Para obtener salida plana sin TUI pasa `--no-tui`.

```text
+----------------------------------------------------------+-------------------------------+
| tetherctl  Perfil: lab-http | UTC | Costo | TTL | OK 200 | (spinner) Creando instancia... |
+--------------------+-------------------------------------+-------------------------------+
| Perfiles           | Instancia Cloud                                                     |
| > [RUN] lab-http   | ID, IP, región, plan, uptime, TTL restante, costo USD,              |
|     (L/EFIM)       | aviso: "apagar NO detiene el cobro; solo destruir detiene el cobro" |
|   [OFF] lab-eth    +---------------------------------------------------------------------+
|     (R/PERS)       | Túneles SSH                                                         |
|                    | PROFILE | MODE | LOCAL_BIND | REMOTE_BIND | PID | STATE | HEALTH |  |
+--------------------+---------------------------------------------------------------------+
| Logs [Nivel: TODOS] | Filtro texto: '...'                                                |
| [16:40:12] INFO  Túnel iniciado y bajo supervisión...                                    |
+------------------------------------------------------------------------------------------+
| [Tab] Panel [j/k] Navegar [s] Start [x] Stop [c] Crear [d] Destruir [h] Health [?] Ayuda |
+------------------------------------------------------------------------------------------+
```

### Atajos y modales

| Tecla | Acción |
| --- | --- |
| `Tab` / `Shift+Tab` | Cambiar foco entre paneles (`Perfiles`, `Instancia Cloud`, `Túneles SSH`, `Logs`) |
| `↑` / `↓` o `j` / `k` | Navegar la lista de perfiles o hacer scroll en el panel `Logs` |
| `Enter` | Abrir modal de detalle del perfil seleccionado |
| `s` | Iniciar el supervisor del túnel en segundo plano (`spawn_detached_supervisor`) |
| `x` | Detener supervisor y proceso SSH del perfil seleccionado (`stop_profile_tunnel`) |
| `c` | Abrir modal de confirmación para **crear** (o **recrear** si ya existe) instancia en Vultr |
| `d` | Abrir modal de confirmación destructiva para detener túneles y **destruir** instancia cloud |
| `h` | Ejecutar sonda HTTP local en segundo plano con spinner y actualizar estado |
| `r` | Refrescar inmediatamente estado en disco y logs |
| `l` | Rotar filtro de logs (`TODOS` -> `INFO` -> `WARN` -> `ERROR`) |
| `Ctrl+l` | Limpiar la vista actual del stream de logs |
| `/` | Activar barra de búsqueda incremental sobre los logs (`Enter`/`Esc` para fijar) |
| `?` | Mostrar modal con la tabla completa de atajos |
| `q` | Salir (si hay túneles activos, exige confirmación explícita en modal) |
| `Ctrl+c` | Salida inmediata segura |

> En modo TUI, el logger escribe **únicamente** en el archivo de logs rotativos para evitar que mensajes de `stderr` ensucien la pantalla alternativa.

---

## Ciclo de vida cloud automático (Vultr API v2) y `cloud-init`

### Configuración de la API key

- **Linux / Git Bash:** `export TETHER_VULTR_API_KEY="tu_clave"`
- **PowerShell:** `$env:TETHER_VULTR_API_KEY = "tu_clave"`
- **Keyring del sistema:** si la variable de entorno no está definida, `tetherctl` consulta el almacén nativo del SO (`linux-keyutils` en Linux, Credential Manager en Windows) con servicio `"tetherctl"` y cuenta `<api_key_env>`.

### Qué inyecta `cloud-init` exactamente al crear una instancia

Al invocar `POST /v2/instances`, `tetherctl` codifica en Base64 un bloque `#cloud-config` que escribe `/etc/ssh/sshd_config.d/99-tetherctl.conf` con:

```text
Port 22
Port <tunnel_port>              # solo si tunnel_port != 22
AllowTcpForwarding yes
GatewayPorts no
PermitRootLogin prohibit-password
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
ClientAliveInterval 15
ClientAliveCountMax 3
```

Además ejecuta `ufw allow 22/tcp`, `ufw allow <tunnel_port>/tcp` (si aplica), `ufw --force enable` y reinicia `ssh`/`sshd`.

### Flujo completo: Crear -> Usar -> Monitorear -> Reportar -> Destruir

```bash
# 1. Crear instancia + levantar túnel + comprobar salud HTTP en un paso
tetherctl session start --profile lab-http

# 2. Consultar estado cloud (uptime, TTL restante, tarifa/hora y costo acumulado)
tetherctl cloud status

# 3. Ver estado de túneles
tetherctl status --no-tui

# 4. Generar reporte técnico auditado (Markdown + JSON)
tetherctl report --profile lab-http --out report.md --json out.json

# 5. Al terminar, detener túnel y destruir la instancia para detener el cobro
tetherctl session stop --profile lab-http --destroy
```

### Operaciones avanzadas de recuperación

- `tetherctl cloud recreate --profile <p> --yes`: destruye la instancia actual, crea una nueva, espera `active` + SSH y devuelve la nueva IP.
- `tetherctl cloud list --profile <p>`: consulta directamente la API de Vultr filtrando por `label_prefix` (útil si se perdió el disco local).
- `tetherctl cloud adopt --profile <p> --instance-id <uuid>`: reconstruye `state/cloud-<perfil>.json` (`0600`) a partir de una instancia existente.
- `tetherctl cloud update-dns --profile <p>`: actualiza `https://www.duckdns.org/update` con la IP viva de la instancia usando `TETHER_DUCKDNS_TOKEN`.
- **Tarifas de referencia (fallback cuando `/v2/plans` no responde o `hourly_rate_usd` no está definido):** `vc2-1c-0.5gb` = `$0.004/h`, `vc2-1c-1gb` = `$0.007/h`, `vc2-1c-2gb` = `$0.015/h`, `vc2-2c-4gb` = `$0.030/h`, `vc2-4c-8gb` = `$0.060/h`.

---

## Modos de vida: Efímero vs. Persistente

| Aspecto | Modo Efímero | Modo Persistente |
| --- | --- | --- |
| **Condición en `tether.toml`** | `cloud_ttl_hours > 0` o `auto_destroy_on_stop = true` | `cloud_ttl_hours = 0` y `auto_destroy_on_stop = false` |
| **Comportamiento de `cloud watchdog`** | Cada `300s` (5 min) evalúa `created_at + ttl_hours`; al vencer, detiene túneles activos y destruye la instancia | Cada `300s` evalúa el estado y **nunca** destruye la instancia |
| **Comportamiento de `session stop`** | Destruye la instancia si `auto_destroy_on_stop = true` o si se pasa `--destroy` | Solo detiene los procesos del túnel (salvo `--destroy` explícito) |
| **Escenario recomendado** | Pruebas y auditorías acotadas (horas/días) | Enlaces permanentes de laboratorio durante semanas o meses |

---

## Caso de uso: Túnel de larga duración por Ethernet (semanas o meses)

Para mantener un equipo Linux interno conectado por Ethernet enlazado de forma continua con túnel inverso (`-R`):

1. Configura `[profiles.lab-ethernet]` con `mode = "reverse"`, `cloud_ttl_hours = 0` y `auto_destroy_on_stop = false`.
2. Instala el servicio `systemd` (de sistema para arrancar sin login, o de usuario con `linger`):

```bash
# Instalación a nivel de sistema (recomendada para equipo Ethernet sin sesión gráfica)
sudo ./tetherctl --config /etc/tetherctl/tether.toml install-service --profile lab-ethernet --system

# O instalación por usuario con persistencia sin sesión activa:
./tetherctl --config ~/.config/tetherctl/tether.toml install-service --profile lab-ethernet
loginctl enable-linger "$USER"
```

La unidad `systemd` generada garantiza:
- `After=network-online.target` y `Wants=network-online.target`
- `Restart=always` y `RestartSec=5`
- `WantedBy=multi-user.target` (con `--system`) o `WantedBy=default.target` (usuario)

**Qué ocurre ante incidentes reales:**
- **Corte o reconexión del cable Ethernet:** el watchdog de `20s` o el keepalive SSH (`15s × 3`) detecta la ruptura, termina el worker y reintenta indefinidamente (`3s -> 5s -> 10s -> 20s -> 30s`) hasta recuperar el enlace.
- **Suspensión y despertar del equipo:** el detector de salto de reloj dispara verificación inmediata y reabre el túnel.
- **Cierre de terminal o reinicio del sistema:** el demonio corre bajo `systemd` (o Scheduled Task en Windows con `<BootTrigger>`, `S4U` y `<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>`) independiente de cualquier shell o sesión Git Bash.
- **Discos a salvo tras meses:** los logs rotan automáticamente al alcanzar `5 MiB` manteniendo como máximo 3 archivos rotados.

### Instalación de servicios en Windows

```powershell
# Ejecutar como Administrador para que arranque al inicio sin sesión interactiva:
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --profile lab-ethernet --system

# Opcional: instalar también el watchdog TTL como tarea programada independiente:
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --profile lab-http --watchdog --system

# Inspeccionar el XML generado sin modificar el sistema:
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --profile lab-ethernet --system --dry-run
```

---

## Referencia completa de comandos CLI

### Opciones globales
- `--config <RUTA>` (`TETHER_CONFIG`, default `tether.toml`)
- `--log <NIVEL>` (`TETHER_LOG`, default `info`: `error|warn|info|debug|trace`)
- `--no-tui`: cuando se ejecuta `tetherctl` sin subcomando, muestra la tabla de estado en lugar de abrir la TUI.

### Subcomandos

| Comando | Opciones principales | Descripción |
| --- | --- | --- |
| `tetherctl` / `tetherctl tui` | `-p/--profile`, `--refresh-secs <2>` | Abre la interfaz TUI interactiva a pantalla completa |
| `tetherctl up` | `-p/--profile` | Ejecuta el supervisor de túnel en primer plano |
| `tetherctl status` | `--tui`, `--json`, `-p/--profile`, `--refresh-secs` | Muestra las 9 columnas (`PROFILE`, `MODE`, `LOCAL_BIND`, `REMOTE_BIND`, `PID`, `UPTIME`, `STATE`, `LAST_HEALTH`, `HTTP_STATUS`) |
| `tetherctl health` | `-p/--profile`, `--json` | Realiza un `GET` HTTP local y reporta latencia, código y cabeceras no sensibles |
| `tetherctl report` | `-p/--profile`, `--out <md>`, `--json <file>`, `--no-probe` | Emite reporte técnico en Markdown y/o JSON (imprime Markdown en stdout si no se pasan rutas) |
| `tetherctl install-service` | `-p/--profile`, `--system`, `--watchdog`, `--dry-run` | Instala unidad `systemd` (Linux) o Scheduled Task (Windows) |
| `tetherctl uninstall-service` | `-p/--profile`, `--system`, `--watchdog` | Detiene y elimina el servicio o tarea programada |
| `tetherctl cloud create` | `-p/--profile`, `--ttl <horas>` | Crea instancia Vultr, inyecta `cloud-init`, espera SSH y guarda estado |
| `tetherctl cloud destroy` | `-p/--profile`, `--yes`, `--force` | Destruye instancia en Vultr y elimina estado local (`--force` detiene túneles activos) |
| `tetherctl cloud recreate` | `-p/--profile`, `--yes` | Destruye y vuelve a crear la instancia devolviendo la nueva IP |
| `tetherctl cloud status` | `-p/--profile`, `--json` | Lista instancias locales con uptime, costo estimado y TTL restante |
| `tetherctl cloud adopt` | `-p/--profile`, `--instance-id <id>` | Importa una instancia existente al estado local |
| `tetherctl cloud list` | `-p/--profile`, `--json` | Consulta la API de Vultr filtrando por `label_prefix` |
| `tetherctl cloud watchdog` | `-p/--profile` | Bucle cada 5 min que destruye instancias efímeras expiradas |
| `tetherctl cloud update-dns` | `-p/--profile` | Actualiza el dominio DuckDNS del perfil con la IP cloud activa |
| `tetherctl session start` | `-p/--profile`, `--fresh`, `--ttl <h>`, `--json` | Crea/verifica instancia + inicia supervisor + espera bind + ejecuta health |
| `tetherctl session stop` | `-p/--profile`, `--destroy` | Detiene túnel y destruye instancia si `--destroy` o `auto_destroy_on_stop = true` |

---

## Contratos de archivos de estado, rotación de logs y esquemas JSON

### Directorios por sistema operativo
Si `TETHER_STATE_DIR` está definida, se usa como raíz directa para los archivos JSON de estado (`<TETHER_STATE_DIR>/<perfil>.json` y `<TETHER_STATE_DIR>/cloud-<perfil>.json`) y `<TETHER_STATE_DIR>/logs/tetherctl.log`.
En caso contrario:
- **Linux:** `~/.local/share/tetherctl/state/` y `~/.local/share/tetherctl/logs/tetherctl.log`
- **Windows:** `%LOCALAPPDATA%\tetherctl\state\` y `%LOCALAPPDATA%\tetherctl\logs\tetherctl.log`

### Rotación de logs
- Archivo activo: `logs/tetherctl.log`
- Umbral por archivo: **5 MiB** (`5 * 1024 * 1024` bytes)
- Retención: hasta **3 rotaciones** (`tetherctl.log.1`, `tetherctl.log.2`, `tetherctl.log.3`)

### Esquema `state/<perfil>.json` (`ProfileRuntimeState`, igual en `status --json`)

```json
{
  "profile": "lab-http",
  "mode": "local",
  "local_bind": "127.0.0.1:8080",
  "remote_bind": "127.0.0.1:9000",
  "ssh_host": "203.0.113.88",
  "ssh_port": 8080,
  "state": "running",
  "supervisor_pid": 14210,
  "tunnel_pid": 14211,
  "started_at": "2026-12-16T18:00:00Z",
  "updated_at": "2026-12-16T18:05:00Z",
  "restart_count": 0,
  "consecutive_failures": 0,
  "last_health": {
    "checked_at": "2026-12-16T18:05:00Z",
    "url": "http://127.0.0.1:8080/login.php",
    "reachable": true,
    "http_status": 200,
    "status_text": "OK",
    "latency_ms": 12,
    "headers": {
      "Content-Type": "text/html",
      "Server": "nginx/1.24.0"
    },
    "error": null
  },
  "recent_errors": []
}
```

### Esquema `state/cloud-<perfil>.json` (`CloudInstanceState`, permisos `0600` en Unix)

```json
{
  "profile": "lab-http",
  "provider": "vultr",
  "instance_id": "inst-smoke-001",
  "ip": "203.0.113.88",
  "region": "mia",
  "plan": "vc2-1c-1gb",
  "os": "ubuntu-24.04",
  "created_at": "2026-12-16T18:00:00Z",
  "label": "tether-lab-http",
  "tunnel_port": 8080,
  "ttl_hours": 48,
  "hourly_rate_usd": 0.007,
  "status": "active"
}
```

### Esquema `report --json` (`TunnelReport`)

```json
{
  "timestamp": "2026-12-16T21:26:24Z",
  "profile": "lab-http",
  "mode": "local",
  "lifecycle_mode": "efímero",
  "local_bind": "127.0.0.1:8080",
  "remote_bind": "127.0.0.1:9000",
  "ssh_host": "203.0.113.88",
  "ssh_port": 8080,
  "state": "running",
  "pid": 14211,
  "uptime_secs": 300,
  "uptime": "5m 0s",
  "restart_count": 0,
  "cloud": {
    "provider": "vultr",
    "instance_id": "inst-smoke-001",
    "ip": "203.0.113.88",
    "region": "mia",
    "plan": "vc2-1c-1gb",
    "os": "ubuntu-24.04",
    "label": "tether-lab-http",
    "status": "active",
    "created_at": "2026-12-16T18:00:00Z",
    "uptime_hours": 3.5,
    "hourly_rate_usd": 0.007,
    "estimated_cost_usd": 0.0245,
    "ttl_hours": 48,
    "ttl_remaining": "1d 20h 30m 0s",
    "billing_notice": "AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro."
  },
  "last_health": {
    "checked_at": "2026-12-16T21:26:24Z",
    "url": "http://127.0.0.1:8080/login.php",
    "reachable": true,
    "http_status": 200,
    "status_text": "OK",
    "latency_ms": 14,
    "headers": {
      "Content-Type": "text/html",
      "Server": "nginx/1.24.0"
    },
    "error": null
  },
  "recent_errors": []
}
```

---

## Guía de operación para Agentes de IA y pipelines CI/CD

### Reglas obligatorias para agentes automatizados

1. **Nunca lances `tetherctl` sin subcomando en entornos no TTY:** abrirá la TUI y bloqueará el proceso. Usa siempre un subcomando explícito o `--no-tui`.
2. **Usa salidas JSON estructuradas:** `--json` está disponible en `status`, `health`, `cloud status`, `cloud list`, `session start` y `report --json <archivo>`.
3. **Evita bloqueos por prompts de confirmación:** usa `--yes` en `cloud destroy` y `cloud recreate`, y añade `--force` en `cloud destroy` si el perfil tiene un túnel activo.
4. **Valida servicios antes de instalar:** ejecuta `install-service ... --dry-run` primero para inspeccionar el unit file o XML exacto.
5. **No filtres credenciales al contexto ni a reportes:** usa `TETHER_VULTR_API_KEY` y `TETHER_DUCKDNS_TOKEN` por entorno; nunca las imprimas ni las escribas en `tether.toml`.
6. **Higiene de costos al finalizar tareas:** antes de terminar un flujo temporal, comprueba `tetherctl cloud status --json` y destruye cualquier instancia efímera creada con `tetherctl cloud destroy --profile <p> --yes --force`.

### Contrato de códigos de salida

| Código | Significado |
| --- | --- |
| `0` | Operación completada con éxito (en `health`, endpoint HTTP alcanzable) |
| `1` | Error de configuración, credenciales faltantes, error de red/API o cancelación |
| `2` | `health` ejecutado correctamente, pero el destino local no respondió (error de conexión/timeout) |

---

## Seguridad, sanitización e invariantes de diseño

Cualquier colaborador o agente que proponga cambios debe preservar **todas** estas invariantes:

1. **Sin contraseñas ni secretos en configuración:** `Config`, `CloudConfig` y `ProfileConfig` mantienen `#[serde(deny_unknown_fields)]`. La autenticación SSH es exclusivamente por llave pública (`identity_file`).
2. **Semántica estricta `-N` en SSH:** tanto `russh` como el fallback `openssh` solo realizan port forwarding (`direct-tcpip` y `tcpip_forward`); nunca abren canales de sesión, PTY, shell ni ejecución de comandos remotos.
3. **Validación de llaves de host (`accept-new`):** rechaza conexiones si una llave ya registrada en `known_hosts` cambia (`KeyChanged`), protegiendo contra MITM sin romper el primer arranque automatizado.
4. **Sanitización previa a cualquier persistencia o salida:** `sanitize_text` y `sanitize_url` redactan `Authorization`, `Bearer`, `Cookie`, `Set-Cookie`, pares `password=`, `passwd=`, `token=`, `secret=`, `api_key=`, `tether_vultr_api_key=`, `tether_duckdns_token=`, userinfo en URL (`user:pass@`), query strings y bloques `PRIVATE KEY`.
5. **Health check ciego al cuerpo:** `check_health` desactiva redirecciones (`Policy::none()`), descarta el objeto de respuesta sin leer el body y filtra las cabeceras con una lista blanca estricta (`Server`, `X-Powered-By`, `Content-Type`).
6. **Permisos mínimos:** archivos de estado en Unix se crean de forma atómica (`.tmp` + `rename`) con modo `0600` (y directorio `0700`).

---

## Puntos de extensión y hoja de ruta para propuestas de mejora

Si deseas proponer mejoras o abrir un PR sin inspeccionar primero todo el código, estas son las interfaces limpias y los módulos donde viven:

### 1. Cómo añadir un nuevo proveedor cloud (Hetzner, DigitalOcean, AWS Lightsail, Linode)
El módulo `src/cloud.rs` desacopla la orquestación de la nube mediante el trait `Provider`:
- `fn name(&self) -> &str`
- `fn ensure_ssh_key(&self, name: &str, public_key: &str) -> impl Future<Output = Result<String>> + Send`
- `fn create_instance(&self, req: &CreateInstanceRequest) -> impl Future<Output = Result<ProviderInstance>> + Send`
- `fn get_instance(&self, id: &str) -> impl Future<Output = Result<Option<ProviderInstance>>> + Send`
- `fn list_instances(&self, label_prefix: Option<&str>) -> impl Future<Output = Result<Vec<ProviderInstance>>> + Send`
- `fn delete_instance(&self, id: &str) -> impl Future<Output = Result<()>> + Send`
- `fn plan_hourly_rate(&self, plan: &str) -> impl Future<Output = Result<f64>> + Send`

Implementando este trait para un nuevo `struct HetznerProvider` y enrutando `[cloud].provider` en `Config::validate()` + una factoría común, todas las funciones (`cloud create/destroy/recreate/adopt/list/watchdog`, `session start/stop` y la TUI) funcionarán sin reescribir lógica de ciclo de vida.

### 2. Mejoras recomendadas (Hoja de ruta abierta a contribuciones)

| Mejora propuesta | Módulo principal | Impacto / Valor |
| --- | --- | --- |
| **Soporte de `ssh-agent` y llaves con passphrase** | `src/ssh.rs` | Actualmente `russh::keys::load_secret_key(..., None)` requiere llaves sin passphrase para modo desatendido; conectar `AgentClient` ampliaría compatibilidad corporativa |
| **Sonda end-to-end en túneles inversos (`-R`)** | `src/supervisor.rs` | Hoy el watchdog verifica el puerto local; en modo `-R` sería útil validar además tráfico de vuelta o salud del servicio remoto |
| **Multi-proveedor cloud (`hetzner`, `digitalocean`)** | `src/cloud.rs`, `src/config.rs` | Reducir dependencia de un único proveedor usando el trait `Provider` existente |
| **Proveedores DNS adicionales (Cloudflare, Route53)** | `src/cloud.rs`, `src/config.rs` | Generalizar `cloud update-dns` más allá de DuckDNS mediante un trait `DnsProvider` |
| **Servicio nativo Windows SCM (`windows-service`)** | `src/service.rs` | Complementar Scheduled Tasks (`schtasks`) con un Windows Service nativo cuando se requiera gestión desde `services.msc` |
| **Soporte `launchd` en macOS** | `src/service.rs` | Añadir generación de `.plist` en `~/Library/LaunchAgents` para desarrolladores macOS |
| **Exportador de métricas (`/metrics` Prometheus)** | `src/supervisor.rs`, `src/cli.rs` | Exponer uptime, reinicios, latencia HTTP y costo estimado para tableros Grafana |
| **Edición interactiva de perfiles desde la TUI** | `src/tui.rs` | Añadir formularios modales (`tui-textarea`) para crear/editar perfiles sin abrir editor externo |

---

## Diagnóstico y resolución de problemas (Troubleshooting)

| Síntoma | Causa probable | Solución recomendada |
| --- | --- | --- |
| `Error: No se encontró la API key en 'TETHER_VULTR_API_KEY'` | Variable no exportada o ausente en el keyring del SO | Exporta `TETHER_VULTR_API_KEY` en tu shell o guárdala en el keyring bajo servicio `tetherctl` |
| `El perfil 'X' usa ssh_host = "auto" pero no hay instancia cloud activa` | Se ejecutó `up` antes de crear la instancia | Ejecuta `tetherctl session start --profile X` o primero `tetherctl cloud create --profile X` |
| `La llave del servidor SSH no coincide con known_hosts` | La IP fue reutilizada por una instancia nueva o cambió la host key | Si recreaste la instancia manualmente, limpia la entrada vieja en `~/.ssh/known_hosts` (`ssh-keygen -R <ip>`) |
| `No se pudo cargar la llave privada SSH` | La llave tiene passphrase o la ruta en `identity_file` no existe | Verifica la ruta en `tether.toml` y usa una llave Ed25519 dedicada de laboratorio sin passphrase (o `backend = "openssh"` con agente) |
| En Linux, el servicio de usuario `systemd` se detiene al cerrar sesión | Falta habilitar *linger* para el usuario | Ejecuta `loginctl enable-linger "$USER"` o instala con `--system` usando `sudo` |
| En Windows, `install-service --system` falla por acceso denegado | `LogonType=S4U` / `BootTrigger` requiere consola elevada | Abre PowerShell o terminal como **Administrador** y vuelve a ejecutar el comando |
| `status` muestra `stopped` tras caída | El proceso supervisor murió externamente | Comportamiento esperado por reconciliación de PID; revisa `logs/tetherctl.log` y relanza con `up` o `session start` |

---

## Estructura del repositorio y licencia

```text
tether-ctl/
├── .github/workflows/release.yml   # CI (Ubuntu/Windows) y publicación de releases estáticos
├── tether.toml.example             # Plantilla completa ([cloud], efímero, persistente y estático)
├── LICENSE                         # Licencia MIT
├── Cargo.toml                      # Manifiesto del crate binario tetherctl (edición 2024)
├── README.md                       # Este manual
└── src/
    ├── main.rs                     # Entrypoint, logger rotativo, despacho de comandos y salida
    ├── cli.rs                      # Definición CLI (clap derive) y variables TETHER_*
    ├── config.rs                   # Parseo estricto TOML y validación de perfiles/[cloud]
    ├── cloud.rs                    # Trait Provider, VultrProvider, cloud-init, watchdog TTL, session, DuckDNS
    ├── ssh.rs                      # Motor SSH russh (-N, keepalives, accept-new, -L/-R) y args OpenSSH
    ├── supervisor.rs               # Supervisor, backoff 3..30s, watchdog 20s, rotación de logs, PID/estado
    ├── health.rs                   # Sonda HTTP/TCP y sanitización de cabeceras, URLs y errores
    ├── report.rs                   # Generador de reportes técnicos Markdown y JSON sin secretos
    ├── service.rs                  # Generador/instalador systemd (Linux) y Task Scheduler XML (Windows)
    └── tui.rs                      # Interfaz TUI completa (ratatui + tui-popup + throbber)
```

Distribuido bajo licencia **[MIT](LICENSE)**.
