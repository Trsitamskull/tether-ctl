# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust (`v0.3.0`) para administrar túneles SSH locales (`-L`) e inversos (`-R`), con control remoto de endpoints a través del VPS, interfaz TUI interactiva a pantalla completa, ciclo de vida automático en Vultr API v2, watchdog anti-zombi/anti-TTL/anti-sobrecosto, diagnóstico `doctor`, `attach` y reportes técnicos auditables.**

Diseñada para **diagnóstico de conectividad y auditoría de infraestructura autorizada** en **Linux x86_64** y **Windows x86_64** (consola nativa, PowerShell o Git Bash), compilada como **un único binario estático** sin Python, Node ni runtimes externos.

---

## Tabla de contenidos

1. [Advertencia crítica de facturación cloud](#advertencia-crítica-de-facturación-cloud)
2. [Resumen de capacidades (`v0.3.0`)](#resumen-de-capacidades-v030)
3. [Arquitectura interna y canal de control remoto](#arquitectura-interna-y-canal-de-control-remoto)
4. [Control remoto de endpoints (`agent` + `remote`)](#control-remoto-de-endpoints-agent--remote)
5. [Instalación y compilación](#instalación-y-compilación)
6. [Referencia completa de `tether.toml` y variables `TETHER_*`](#referencia-completa-de-tethertoml-y-variables-tether_)
7. [Interfaz TUI interactiva (modo por defecto)](#interfaz-tui-interactiva-modo-por-defecto)
8. [Comandos `attach`, `doctor`, `cloud` y DuckDNS tras `recreate`](#comandos-attach-doctor-cloud-y-duckdns-tras-recreate)
9. [Modos de vida y túneles de larga duración por Ethernet](#modos-de-vida-y-túneles-de-larga-duración-por-ethernet)
10. [Contratos de estado, logs rotativos y esquemas JSON/Reporte](#contratos-de-estado-logs-rotativos-y-esquemas-jsonreporte)
11. [Guía de operación para Agentes de IA y automatización](#guía-de-operación-para-agentes-de-ia-y-automatización)
12. [Seguridad, invariantes y puntos de extensión](#seguridad-invariantes-y-puntos-de-extensión)
13. [Estructura del repositorio y licencia](#estructura-del-repositorio-y-licencia)

---

## Advertencia crítica de facturación cloud

> **AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.**

En Vultr y proveedores equivalentes, una instancia apagada continúa facturando por hora. La única forma de detener el cobro es destruir la instancia con:
- `tetherctl cloud destroy --profile <p> [--yes] [--force]`
- `tetherctl session stop --profile <p> --destroy`
- `tetherctl cloud reap --prefix <prefijo> --yes` (limpia huérfanas no registradas en disco)
- El **Botón de Pánico (`P`)** o tecla `d` en la TUI
- O automáticamente con `tetherctl cloud watchdog --profile <p>` al vencer `cloud_ttl_hours` **o** alcanzar `max_cost_usd`.

---

## Resumen de capacidades (`v0.3.0`)

| Área | Capacidad implementada |
| --- | --- |
| **Control remoto de endpoints** | `tetherctl agent` (daemon JSON-RPC 2.0 + canal `-R` propio) y `tetherctl remote` (cliente `-L` desde Fedora/externo hacia endpoint C vía VPS) |
| **TUI moderna por defecto** | `ratatui` + `crossterm` + `ratatui-textarea` + `tui-popup` + `throbber-widgets-tui`: panel **Endpoints**, **Sparkline** de latencia (60 checks), **barra Costo/TTL** (alerta 75%/90%), botón de pánico `P`, visor Markdown `R`, editor de perfiles `e` |
| **Operación local/inversa** | `up`, `attach --wait` (verifica `<vps>:<remote_bind>` antes de enlazar), `doctor` (preflight completo) y fallback ordenado en `tunnel_ports` |
| **Motor SSH (`russh`)** | Semántica estricta `-N` (sin shell/exec), llave privada o `ssh-agent` (`SSH_AUTH_SOCK` en Linux, Named Pipe/Pageant en Windows), keepalives `15s×3`, `ExitOnForwardFailure=yes`, `StrictHostKeyChecking=accept-new` |
| **Endurecimiento Cloud (Vultr v2)** | `cloud-init` restringe `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"`, tope duro `max_cost_usd` y `cloud reap` para huérfanas |
| **Reportes auditables** | `session_started_at`, `session_ended_at`, `reconnect_count`, `effective_uptime`, `tunnel_port_active`, `sanitized_payload_sha256` y fila lista para `registro_pruebas.md` (`--pru-id`) |

---

## Arquitectura interna y canal de control remoto

```text
+---------------------------+          +----------------------------+          +---------------------------+
| Equipo Externo (Fedora)   |          | VPS / Relay (Vultr)        |          | Endpoint Interno (C)      |
|                           |          | 127.0.0.1:<control_port>   |          | Windows o Linux           |
| tetherctl remote / TUI    |--SSH -L->|   (default 9010)           |<--SSH -R-| tetherctl agent           |
|  - hello (token)          |          |                            |          |  - JSON-RPC 2.0 :9010     |
|  - status/start/stop/     |          | 127.0.0.1:<remote_bind>    |          |  - Supervisa hijos datos  |
|    health/logs/report/    |          |   (ej. 127.0.0.1:9000)     |          |  - state/agent.json       |
|    set_host/destroy_cloud |--SSH -L->|                            |<--SSH -R-|  - state/<perfil>.json    |
+---------------------------+          +----------------------------+          +---------------------------+
```

1. **Canal de control independiente (`agent`):** `tetherctl agent` abre en el endpoint C un servidor JSON-RPC 2.0 delimitado por líneas en `127.0.0.1:9010` y mantiene su **propia** conexión SSH `-N` hacia el VPS con `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>`, independiente de los túneles de datos, con su propio backoff `3..30s`.
2. **Autenticación obligatoria:** toda conexión TCP entrante en `agent.listen` exige como primer mensaje `hello` con `protocol_version = "1.0"` y el token leído de `TETHER_AGENT_TOKEN` (o keyring del SO), comparado en tiempo constante. Sin token válido responde `-32001` y cierra la conexión.
3. **Resiliencia de datos:** cada perfil supervisado corre en un proceso hijo (`_worker` o `ssh`) vigilado cada `20s` por el watchdog anti-zombi (`3` fallos -> mata y relanza) con detección de salto de reloj tras suspensión.

---

## Control remoto de endpoints (`agent` + `remote`)

### Paso 1: En el endpoint interno (Linux o Windows)

Define el token compartido en entorno o keyring y arranca el agente (o instálalo como servicio):

```bash
export TETHER_AGENT_TOKEN="token-largo-aleatorio-de-laboratorio"

# Ejecutar en primer plano o instalar como servicio persistente tras reinicios:
tetherctl --config tether.toml agent
sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
```

En Windows (PowerShell como Administrador):
```powershell
$env:TETHER_AGENT_TOKEN = "token-largo-aleatorio-de-laboratorio"
.\tetherctl.exe --config C:\tetherctl\tether.toml install-service --agent --system
```

### Paso 2: Desde el equipo externo (Fedora)

Con `TETHER_AGENT_TOKEN` exportado en Fedora, opera el endpoint C sin tocarlo:

```bash
# Listar endpoints configurados
tetherctl remote list

# Ver estado remoto (admite --endpoint antes o después del subcomando; si se omite usa remote_agent)
tetherctl remote --endpoint endpoint-c status --json
tetherctl remote status --endpoint endpoint-c --json

# Iniciar / detener el túnel de datos remoto
tetherctl remote start --endpoint endpoint-c --profile lab-http
tetherctl remote stop --endpoint endpoint-c --profile lab-http

# Health check local dentro del endpoint remoto y logs sanitizados
tetherctl remote health --endpoint endpoint-c --profile lab-http
tetherctl remote logs --endpoint endpoint-c --tail 50

# Obtener reporte Markdown y JSON del endpoint remoto
tetherctl remote report --endpoint endpoint-c --profile lab-http --pru-id PRU-012

# Actualizar IP/host en el tether.toml del endpoint remoto (ej. tras cloud recreate)
tetherctl remote set-host --endpoint endpoint-c --profile lab-http --host 203.0.113.55

# Destrucción cloud remota (solo funciona si allow_remote_destroy = true en [agent])
tetherctl remote destroy-cloud --endpoint endpoint-c --profile lab-http --yes
```

---

## Instalación y compilación

```bash
git clone https://github.com/Trsitamskull/tether-ctl.git
cd tether-ctl

cargo build --release
./target/release/tetherctl --help
```

Binarios estáticos:
```bash
# Linux musl
cargo zigbuild --release --target x86_64-unknown-linux-musl

# Windows MSVC con CRT estático
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc
```

---

## Referencia completa de `tether.toml` y variables `TETHER_*`

Todas las secciones usan `#[serde(deny_unknown_fields)]`: nunca se aceptan contraseñas, tokens ni API keys en texto plano dentro de `tether.toml`.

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

```toml
[endpoints.endpoint-c]
vps_host = "149.28.100.218"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
```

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

### Nuevos campos en `[profiles.<nombre>]` (v0.3.0)

| Campo | Default | Descripción |
| --- | --- | --- |
| `identity_file` | `None` | Opcional: si se omite autentica vía `SSH_AUTH_SOCK` (Linux) o OpenSSH pipe/Pageant (Windows) |
| `tunnel_ports` | `[]` | Lista ordenada de puertos SSH de respaldo (ej. `[8080, 443, 80, 8443, 2222]`); reemplaza a `tunnel_port` |
| `remote_agent` | `None` | Nombre lógico de `[endpoints.<nombre>]` (o `[remote_endpoints.<nombre>]`) asociado al perfil |
| `max_cost_usd` | `None` | Tope duro de costo en USD; el watchdog detiene túneles y destruye la instancia al alcanzarlo |
| `keepalive_jitter_secs` | `0` | Variación ± en segundos sobre `ServerAliveInterval=15s` (ej. `3` → `12..=18s`) para evitar patrones rígidos de keepalive |
| `proxy_command` | `None` | **Uso exclusivo para entornos con proxy obligatorio** (por ejemplo HTTP CONNECT: `"nc -X connect -x proxy:8080 %h %p"`). Sustituye tokens `%h`/`%p` en `russh` y pasa `-o ProxyCommand=...` en `openssh` |

### Variables de entorno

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

## Interfaz TUI interactiva (modo por defecto)

Ejecutar `tetherctl` sin argumentos abre la TUI completa:

- **Barra superior:** perfil activo, hora UTC, costo acumulado, TTL restante, badge de salud (`OK`/`WARN`/`ERR`), indicador de canal de control y spinner `throbber`.
- **Panel izquierdo superior (`Perfiles`):** lista con estado (`[RUN]`/`[REC]`/`[OFF]`), dirección (`L`/`R`) y modo (`EFIM`/`PERS`).
- **Panel izquierdo inferior (`Endpoints`):** muestra **Local** (`[CTRL-OK]` / `[CTRL-DOWN]` / `[LOCAL]`) y todos los endpoints remotos con estado, HTTP status, uptime y alerta roja **`[CAIDO]`** si el canal de control cayó.
- **Panel derecho superior (`Instancia Cloud / Costo y TTL`):** metadata de instancia + barra `Gauge` de consumo TTL/presupuesto con alerta amarilla al **75%** y roja al **90%**.
- **Panel derecho medio (`Túneles SSH` + `Latencia HTTP`):** tabla de túneles con columna `PORT` activo y **Sparkline** de las últimas 60 mediciones HTTP.
- **Panel inferior (`Logs`):** stream rotativo en vivo con scroll, filtro por nivel (`l`) y búsqueda (`/`).

### Atajos clave de la TUI

| Tecla | Acción |
| --- | --- |
| `Tab` / `Shift+Tab` | Cambiar panel (`Perfiles`, `Endpoints`, `Cloud`, `Túneles`, `Logs`) |
| `↑` / `↓` o `j` / `k` | Navegar perfiles/endpoints o hacer scroll en logs |
| `s` / `x` / `h` | Start / Stop / Health sobre el endpoint seleccionado (**Local o Remoto**) |
| `c` / `d` | Crear-Recrear / Destruir cloud (**doble confirmación** en endpoints remotos) |
| `P` | **Botón de pánico**: detiene todos los túneles y destruye todas las instancias efímeras |
| `R` | **Visor de reporte**: abre el Markdown actual con scroll y copia al portapapeles (`y`/`c`) |
| `n` | **Nuevo perfil (wizard)**: asistente modal validado para crear un perfil y guardar `tether.toml` |
| `e` | **Editor de perfil** (`ratatui-textarea`): edita y valida campos guardando `tether.toml` |
| `Enter` / `r` / `l` / `/` / `?` / `q` | Detalle / Refrescar / Nivel logs / Buscar / Ayuda / Salir (confirma si hay túneles activos) |

---

## Comandos `init`, `clean`, `attach`, `doctor`, `cloud` y DuckDNS tras `recreate`

### `init` (asistente de configuración) y `clean` (limpieza local)
```bash
# Asistente guiado que valida y genera tether.toml (también accesible en TUI con tecla 'n')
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

### Endurecimiento cloud, `tunnel_ports`, `max_cost_usd`, `cloud reap` y DuckDNS
- **Restricción en `/root/.ssh/authorized_keys`:** `cloud create` genera `cloud-init` abriendo todos los puertos de `tunnel_ports` en `sshd` y `ufw`, y antepone a la clave pública:
  `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` (repitiendo `permitlisten` por cada puerto configurado).
- **Fallback de puertos (`tunnel_ports`):** al conectar o crear, se prueban en orden y se guarda el primero alcanzable en `active_tunnel_port`.
- **Etiquetado cloud (`tags`):** además del `label` (`<label_prefix>-<perfil>`), `cloud create` envía tags `["owner:<TETHER_OWNER>", "profile:<perfil>", "purpose:<TETHER_PURPOSE>"]` (incluyendo `owner` y `purpose` cuando sus variables están definidas) y los muestra en `cloud status` (`TAGS`).
- **Resiliencia con jitter:** la reconexión automática aplica backoff exponencial (`3, 5, 10, 20, 30s`) con aleatoriedad **±20%**, y `keepalive_jitter_secs` permite variar `ServerAliveInterval` alrededor de `15s`.
- **Tope duro de costo (`max_cost_usd`):** si el costo estimado alcanza `max_cost_usd`, `cloud watchdog` detiene los túneles, destruye la instancia y registra el evento en `state/<perfil>.json` para auditoría.
- **Limpieza de huérfanas (`cloud reap`):**
  ```bash
  # Vista previa de instancias en Vultr con prefijo 'tether' sin estado local
  tetherctl cloud reap --prefix tether
  # Destruir únicamente esas huérfanas (sin tocar instancias activas registradas)
  tetherctl cloud reap --prefix tether --yes
  ```
- **DuckDNS tras `cloud recreate`:** cuando recreas la instancia del VPS y cambia su IP pública, actualiza DuckDNS y el endpoint remoto sin perder persistencia:
  ```bash
  tetherctl cloud recreate --profile lab-ethernet --yes
  tetherctl cloud update-dns --profile lab-ethernet
  ```
  Los endpoints configurados con `ssh_host = "mi-equipo.duckdns.org"` reconectarán automáticamente contra la nueva IP al resolverse el DNS; también puedes forzar un host puntual con `tetherctl remote set-host`.

---

## Modos de vida y túneles de larga duración por Ethernet

- **Efímero (`cloud_ttl_hours > 0` o `auto_destroy_on_stop = true`):** `cloud watchdog` destruye al superar TTL o `max_cost_usd`.
- **Persistente (`cloud_ttl_hours = 0`):** sin autodestrucción por TTL; pensado para equipos Linux conectados por Ethernet semanas o meses usando:
  ```bash
  sudo tetherctl --config /etc/tetherctl/tether.toml install-service --profile lab-ethernet --system
  sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
  ```
  Ambas unidades `systemd` incluyen `After=network-online.target`, `Wants=network-online.target`, `Restart=always`, `RestartSec=5`, logs rotativos (`5 MiB × 3`) y (para perfiles/agentes con host concreto distinto de `"auto"`) `ExecStartPre=/bin/sh -c 'for i in $(seq 1 30); do nc -z <ssh_host> <ssh_port> && exit 0; sleep 2; done; exit 1'` antes de lanzar el túnel.

---

## Contratos de estado, logs rotativos y esquemas JSON/Reporte

- **`state/agent.json` (`0600`):** `{ name, listen, control_port, ssh_host, connected, pid, last_error, updated_at }`.
- **`state/<perfil>.json` (`0600`):** añade `active_tunnel_port`, `control_channel_connected`, `remote_endpoint_name`, `latency_history` (últimos 60 checks) y `session_ended_at`.
- **`tetherctl report --profile <p> --pru-id PRU-001 --out report.md --json out.json`:** incluye `session_started_at`, `session_ended_at`, `reconnect_count`, `effective_uptime`, `tunnel_port_active`, `sanitized_payload_sha256` (SHA-256 hex sobre payload sanitizado + cabeceras permitidas + estado) y `registro_pruebas_row` (fila Markdown lista para pegar en `registro_pruebas.md`).

---

## Guía de operación para Agentes de IA y automatización

1. **Nunca ejecutes `tetherctl` sin subcomando en entornos no interactivos:** usa subcomandos o `--no-tui`.
2. **Usa `--json`** en `status`, `health`, `doctor`, `cloud status|list|reap`, `session start` y `remote *`.
3. **Usa `--yes` (y `--force`)** en `cloud destroy`, `cloud recreate`, `cloud reap` y `remote destroy-cloud`.
4. **Inspecciona servicios con `--dry-run`** antes de instalar unidades `systemd` o tareas de Windows.
5. **Códigos de salida:** `0` éxito; `1` error de config/red/API/doctor `FAIL`; `2` `health` ejecutado con destino no alcanzable.
6. **Limpieza final obligatoria:** verifica `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether` para no dejar instancias cobrando.

---

## Seguridad, invariantes y puntos de extensión

- **Invariantes preservadas:** SSH estrictamente `-N` (sin shell ni exec remoto); sin contraseñas ni tokens en `tether.toml`; `authorized_keys` cloud bloqueado con `restrict,port-forwarding,permitlisten=...`; sanitización integral de logs/errores/URLs; health check sin lectura de cuerpo y con lista blanca `Server`, `X-Powered-By`, `Content-Type`; estado JSON atómico con permisos `0600` en Unix; rotación de logs `5 MiB × 3`.
- **Extensibilidad:** implementa el trait `Provider` en `src/cloud.rs` para nuevos proveedores cloud, o añade métodos al despachador JSON-RPC en `src/agent.rs` manteniendo el handshake obligatorio `hello` + verificación de token en tiempo constante (`src/rpc.rs`).

---

## Estructura del repositorio y licencia

```text
tether-ctl/
├── .github/workflows/release.yml   # CI (Ubuntu/Windows) y publicación de releases estáticos
├── tether.toml.example             # Plantilla v0.3.0 ([cloud], [agent], [endpoints], [profiles])
├── LICENSE                         # MIT
├── Cargo.toml                      # Crate binario tetherctl v0.3.0 (edición 2024)
├── README.md                       # Manual técnico completo
└── src/
    ├── main.rs                     # Entrypoint, logger rotativo y despacho CLI
    ├── cli.rs                      # CLI clap: TUI, agent, remote, attach, doctor, cloud, session, service
    ├── config.rs                   # Validación estricta TOML y persistencia atómica Config::save
    ├── rpc.rs                      # Protocolo JSON-RPC 2.0 por líneas, framing y auth por token
    ├── agent.rs                    # Daemon tetherctl agent, canal de control -R y state/agent.json
    ├── remote.rs                   # Cliente tetherctl remote vía SSH -L y JSON-RPC
    ├── cloud.rs                    # Provider/VultrProvider, cloud-init restringido, max_cost_usd, reap, DuckDNS
    ├── ssh.rs                      # russh (-N), ssh-agent, fallback de puertos, banner y probe known_hosts
    ├── supervisor.rs               # Watchdog anti-zombi, backoff 3..30s, attach, doctor y logs rotativos
    ├── health.rs                   # Sonda HTTP/TCP y sanitización de cabeceras, URLs y errores
    ├── report.rs                   # Reportes Markdown/JSON con SHA-256 y fila registro_pruebas.md
    ├── service.rs                  # Unidades systemd y Task Scheduler XML (túnel, watchdog y agent)
    └── tui.rs                      # TUI completa: Endpoints, Sparkline, Cost/TTL Gauge, Pánico, Visor y Editor
```

Distribuido bajo licencia **[MIT](LICENSE)**.
