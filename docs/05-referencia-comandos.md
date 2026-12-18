# Capítulo 5 — Diccionario completo de comandos CLI

Si prefieres la interfaz visual usa **`tetherctl`** (o **`tetherctl tui`**). Si estás automatizando scripts, conectándote por SSH sin pantalla o prefieres línea de comandos, aquí tienes **todos los comandos y subcomandos** explicados uno por uno.

> **Opciones globales (funcionan delante de cualquier subcomando):**
> - `--config <ruta>` (o `TETHER_CONFIG`): ruta a un archivo distinto a `tether.toml`.
> - `--log <error|warn|info|debug|trace>` (o `TETHER_LOG`): nivel de detalle en consola/archivo.
> - `--no-tui`: si llamas `tetherctl` sin subcomando, muestra tabla plana en vez de abrir la pantalla interactiva.

---

## 1. Arranque, asistente y operación diaria

### `tetherctl` / `tetherctl tui`
- **Para qué sirve:** abre la interfaz visual interactiva a pantalla completa ([Capítulo 3](03-guia-tui.md)).
- **Cuándo usarlo:** siempre que operes manualmente desde tu terminal.

### `tetherctl init [--out tether.toml]`
- **Para qué sirve:** asistente paso a paso por consola que te pregunta modo (`local`/`reverse`), IP/puerto del VPS, usuario, ruta de llave, `local_bind`, `remote_bind`, `health_url` y TTL, y escribe un `tether.toml` válido.
- **En la TUI:** pulsa `n`.

### `tetherctl up --profile <nombre> [--system] [--yes]`
- **Para qué sirve:** levanta el túnel del perfil (`local` `-L` o `reverse` `-R`) y lo mantiene vivo supervisado con backoff exponencial (±20% jitter) y watchdog anti-zombi cada `check_interval_secs`. Desde `v0.5.0` crea un lockfile exclusivo `state/<perfil>.lock` para impedir supervisores duplicados.
- **Con `--system`:** instala (si falta) el servicio persistente adecuado (`--agent` si el perfil está en `[agent].profiles`, o el servicio del perfil en caso contrario), arranca la tarea/unidad del sistema y muestra el estado tras 5 segundos.

### `tetherctl setup --config <ruta> [--profile <p>] [--token <T> | --token-file <f>] [--key-from <k>] [--system] [--standard-paths] [--service-name <nombre>] [--force] [--yes] [--json]`
- **Para qué sirve:** configura un endpoint completo de forma idempotente en un paso: crea directorios (`keys/`), copia y aplica permisos estrictos (`chmod 600` / `icacls`) a la llave privada, inicializa `known_hosts`, persiste `TETHER_CONFIG` y el token en el sistema (drop-in `systemd` `0600` o variable `Machine` en Windows + exclusión Defender, **nunca** en `tether.toml`), ejecuta `doctor --skip-network` e instala únicamente el servicio correcto (limpiando servicios duplicados si `--agent` ya supervisa el perfil).
- **Con `--standard-paths` (`v0.5.2`):** sigue convenciones FHS/OS en `/var/lib/<service-name>/` (`0700` Linux) o `C:\ProgramData\<service-name>\` (Windows), guarda el secreto en `agent.token` (`0600` / `SYSTEM:(F)` + `Administrators:(F)`) referenciado por `TETHER_AGENT_TOKEN_FILE` (no en `Environment="TETHER_AGENT_TOKEN=..."`), define `TETHER_DATA_DIR`, aplica defaults operativos (`keepalive_jitter_secs = 15`, `check_interval_secs = 60`, `tunnel_ports = [443, 8080, 22]`) donde el perfil no los sobreescriba y rechaza contenido previo ajeno salvo `--force`.
- **Con `--service-name <nombre>` (`v0.5.2`):** fija el nombre de la unidad systemd / tarea programada y de la carpeta de datos (default `tetherctl-agent`; válido `[a-zA-Z0-9:_.-]+`, útil para múltiples instalaciones como `tetherctl-lab1`, `tetherctl-lab2`).

### `tetherctl setup-controller --endpoint <e> --vps <host:port> --identity <ruta> [--token <T> | --token-file <f>] [--local-bind 127.0.0.1:8080] [--remote-bind 127.0.0.1:9000] [--health-url <url>] [--web-only] [--install-service] [--system] [--yes] [--json]`
- **Para qué sirve:** configura este equipo externo en un solo comando creando/actualizando `[endpoints.<e>]` y `[profiles.<e>-local]` en `tether.toml` (sin guardar el token en disco), imprime la línea exacta `permitopen` recomendada para `/root/.ssh/authorized_keys` del VPS, prueba `remote --endpoint <e> status` si dispone de token e imprime tanto el comando `attach --wait` como `install-service --profile <e>-local`.
- **Con `--web-only` (`v0.5.1`):** modo invitado sin privilegios de administración: crea **solo** `[profiles.<e>-local]` (omite `[endpoints.<e>]`, `remote_agent` y el chequeo con `TETHER_AGENT_TOKEN`) e imprime la línea `restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>"` sin acceso al puerto de control `:9010`.
- **Con `--install-service` (`v0.5.2`):** instala y arranca de inmediato el servicio persistente del perfil `<e>-local` (`systemd --user` con auto-linger en Linux, o Task Scheduler en Windows; usa `--system` si lo deseas a nivel de sistema), haciendo innecesario usar `tmux` o `nohup`.

### `tetherctl attach --profile <nombre> [--wait] [--timeout 120]`
- **Para qué sirve:** pensado para perfiles en modo **`local` (`-L`)**. Antes de abrir tu puerto local, pregunta al VPS si el equipo remoto ya está escuchando en `remote_bind` (con `--wait` reintenta cada 3s hasta `--timeout`).
- **Importante (primer plano vs servicio):** `attach` corre en la terminal activa; si cierras esa ventana de terminal, el `-L` local muere (aunque el túnel `-R` del equipo interno en el VPS sigue vivo). Para que el salto local sobreviva a cerrar terminales, suspensión y reinicios del controlador sin `tmux`, instala el perfil con `tetherctl install-service --profile <nombre>` (o `setup-controller --install-service`).
- **Diferencia con `up`:** `up` abre `-L` de inmediato aunque nadie esté al otro lado; `attach` verifica primero que el remoto está empujando el túnel.
- **En la TUI:** pulsa `a` o `: attach`.

### `tetherctl status [--profile <nombre>] [--json] [--tui] [--refresh-secs 2]`
- **Para qué sirve:** muestra tabla con `PROFILE`, `MODE`, `LOCAL_BIND`, `REMOTE_BIND`, `PORT` activo, `PID`, `UPTIME`, `STATE`, `LAST_HEALTH` y `HTTP_STATUS`.
- **Con `--json` (`v0.5.0`):** devuelve primero los campos clave (`profile`, `state`, `control_channel_connected` con fallback desde `state/agent.json`, `http_status`, `tunnel_pid`, `recent_errors` con `stderr_tail` sanitizado y `restart_count`) seguidos del detalle técnico.

### `tetherctl health --profile <nombre> [--json]`
- **Para qué sirve:** ejecuta un `GET` HTTP contra `health_url`, mide latencia en milisegundos, muestra código HTTP (`200`, `302`, `502`, etc.) y **solo cabeceras no sensibles** (`Server`, `X-Powered-By`, `Content-Type`). **Nunca imprime cuerpos HTML ni cookies.**

### `tetherctl report --profile <nombre> [--out report.md] [--json out.json] [--no-probe] [--pru-id PRU-001]`
- **Para qué sirve:** genera reporte auditable en Markdown y JSON con:
  - Timestamps `session_started_at` y `session_ended_at`
  - `reconnect_count`, `effective_uptime`, `tunnel_port_active`
  - Último health check y errores recientes sanitizados
  - Datos cloud si aplica (`instance_id`, región, plan, horas, costo estimado)
  - Hash `sanitized_payload_sha256` y una fila lista para pegar en `registro_pruebas.md` (`--pru-id`).
- **En la TUI:** pulsa `R` (y `w` para guardar).

### `tetherctl clean [--profile <nombre> | --all] [--yes]`
- **Para qué sirve:** borra archivos locales de estado (`state/<perfil>.json`, `state/cloud-<perfil>.json`) y logs rotados antiguos sin tocar **ningún servidor cloud**.

### `tetherctl repair [--profile <nombre>] [--reset-known-hosts] [--dry-run] [--yes] [--json]`
- **Para qué sirve:** reparación local en un paso cuando una conexión queda bloqueada tras un corte de red o energía. Inspecciona y repara de forma segura:
  1. **Lockfiles huérfanos (`state/<perfil>.lock`):** si el PID grabado ya no existe, borra el `.lock`; si el PID sigue vivo, **no lo toca**.
  2. **Estado JSON corrupto (`state/<perfil>.json`):** lo respalda atómicamente a `.json.bak` (`0600`) para que el servicio lo regenere limpio.
  3. **Inconsistencias (`drift`) entre estado del perfil y `state/agent.json`:** normaliza PIDs muertos a `stopped` y sincroniza `control_channel_connected`.
  4. **`known_hosts` (solo con `--reset-known-hosts`):** crea respaldo `known_hosts.bak` y borra la entrada vieja del `ssh_host` del perfil.
- **Modo seguro:** sin `--yes` o con `--dry-run`, únicamente muestra lo encontrado sin modificar archivos.

### `tetherctl rotate-log [--json]`
- **Para qué sirve:** fuerza la rotación inmediata del log activo (`logs/tetherctl.log` → `.log.1` → `.log.2` → `.log.3`) creando un archivo nuevo con permisos `0600` (útil en mantenimiento acotado si un log creció antes de alcanzar `5 MiB`).

### `tetherctl update [--check] [--version <tag>] [--force] [--from-dir <dir>] [--yes] [--json]`
*(Alias visible: `tetherctl self-update`.)*
- **Para qué sirve:** comprueba y actualiza de forma segura el binario **local** de `tetherctl` desde GitHub Releases (`Trsitamskull/tether-ctl`) o desde una carpeta offline con `SHA256SUMS.txt` (`--from-dir`).
- **Cómo protege el sistema:**
  - Verifica firma hash **SHA-256 en tiempo constante** del archivo `.tar.gz`/`.zip` contra `SHA256SUMS.txt` antes de extraer.
  - Valida ausencia de *path traversal* al descomprimir.
  - Comprueba permisos de escritura antes de descargar, ejecuta prueba `--version` sobre el binario temporal antes de sustituir el ejecutable actual y aplica respaldo/rollback automático (`.bak` en Linux, `.exe.old` en Windows).
  - Si tienes servicios `systemd` o tareas de Windows corriendo, muestra al final el recordatorio exacto de reinicio. Nunca modifica `tether.toml`, llaves ni `agent.token`.

---

## 2. Diagnóstico preflight y snapshots offline (`doctor` y `diag`)

### `tetherctl doctor --profile <nombre> [--skip-network | --offline] [--json]`
- **Para qué sirve:** revisa en cadena config TOML, permisos/existencia de `identity_file` (o `ssh-agent`), archivo de token (`agent_token_file` si existe `TETHER_AGENT_TOKEN_FILE` o `agent.token` junto a `tether.toml`, validando `0600` / ACL y que no esté vacío sin imprimirlo), `known_hosts` (detecta cambios MITM `KeyChanged` en modo con red o presencia local en `--skip-network`), DNS, puerto SSH en `tunnel_ports`, destino `reverse_target`, `health_url` y presupuesto cloud.
- **Cuándo usar `--skip-network`:** **antes de entregar un equipo preconfigurado** que todavía no está conectado a la red final; valida archivos, sintaxis, llaves, `agent.token` y `known_hosts` sin exigir red.
- **En la TUI:** pulsa `D`.

### `tetherctl diag collect --profile <nombre> [--reason boot|fail|manual] [--out <dir>] [--json]`
- **Para qué sirve:** toma una fotografía técnica completa (red local `ip`, `ethtool`, DHCP/802.1X, DNS interno, rutas, estado de servicios `systemd`/`schtasks`, últimas líneas sanitizadas de `journalctl`/`tetherctl.log`, checks de `doctor` y acciones sugeridas) y la guarda atómicamente en `state/diag/` (`0600`). **Funciona aunque no haya Internet** (nunca falla por falta de red).

### `tetherctl diag show [--profile <nombre>] [--latest] [--json]`
- **Para qué sirve:** lee el último snapshot guardado y muestra un resumen `PASS/WARN/FAIL` + acciones sugeridas.
- **En la TUI:** pulsa `g` (abre visor con 4 pestañas).

### `tetherctl diag export [--profile <nombre>] --out <archivo.tar.gz|archivo.zip> [--json]`
- **Para qué sirve:** empaqueta snapshots de `state/diag/`, archivos `state/*.json`, logs sanitizados (`tetherctl.log` y `audit.log`), una guía `README.txt` y el archivo `SHA256SUMS.txt` para llevarlos en una memoria USB.
- **En la TUI:** pulsa `g` y luego `e`, o `: diag-export`.

### `tetherctl diag import --in <archivo> [--json]`
- **Para qué sirve:** verifica todos los hashes `SHA256SUMS.txt` de un paquete `.tar.gz` o `.zip` traído de otro equipo y muestra el diagnóstico contenido sin alterar tu carpeta local.

### `tetherctl diag clear [--profile <nombre> | --all] [--yes]`
- **Para qué sirve:** elimina snapshots históricos en `state/diag/`.

---

## 3. Agente y control remoto de endpoints (`agent` y `remote`)

### `tetherctl agent`
- **Para qué sirve:** corre en el **equipo interno** como demonio continuo. Sirve JSON-RPC 2.0 en `[agent].listen` (default `127.0.0.1:9010`), abre su propio `-R` al VPS en `control_port` autenticado con `TETHER_AGENT_TOKEN` (comparado en tiempo constante), supervisa perfiles hijos y registra toda acción remota en `state/audit.log` (`0600`).

### Comandos `tetherctl remote ...` (se ejecutan en tu equipo externo)
Si omites `--endpoint`, usa automáticamente el `remote_agent` del perfil (o el único endpoint configurado si solo hay uno).

| Subcomando | Qué hace dentro del endpoint remoto | Requiere `allow_remote_admin` + `--yes` |
| --- | --- | --- |
| `remote list [--json]` | Lista endpoints configurados en tu `tether.toml` | No (local) |
| `remote status` | Estado de perfiles, agente y puerto activo | No |
| `remote start / stop --profile <p>` | Arranca o detiene el túnel de datos del perfil en el remoto | No (control básico) |
| `remote health --profile <p>` | Ejecuta sonda HTTP local desde el equipo remoto | No |
| `remote logs [--tail 50]` | Trae últimas `N` líneas sanitizadas de log del remoto | No |
| `remote report --profile <p> [--pru-id ...]` | Genera reporte completo dentro del endpoint remoto | No |
| `remote doctor --profile <p> [--json]` | Ejecuta el preflight `doctor` **dentro** de la red remota | No |
| `remote diag --profile <p> [--latest] [--collect] [--json]` | Consulta o fuerza nuevo snapshot `diag` en el remoto | No |
| `remote diag pull --profile <p> --out ./dir` | Descarga paquete `.tar.gz` remoto y lo extrae verificado en `./dir` | No |
| `remote probe-target --profile <p>` | Prueba TCP + HTTP directo al destino interno configurado | No |
| `remote network` | Resumen de enlaces, DHCP, rutas, DNS y salto al VPS del remoto | No |
| `remote set-host --host <ip> [--port <p>]` | Cambia `ssh_host` (y puerto) del remoto en caso de cambio de VPS | **Sí (`allow_remote_admin = true`)** |
| `remote set-local-bind --profile <p> --bind <host:port> [--health-url ...]` | Cambia destino interno `local_bind` (ej. alternar IP ↔ DNS) | **Sí (`+ --yes`)** |
| `remote set-profile-option --profile <p> --key <k> --value <v>` | Modifica campo permitido de `remote_admin_allowlist` (nunca llaves ni `ssh_user`) | **Sí (`+ --yes`)** |
| `remote reload-config` | Valida estrictamente `tether.toml` en el remoto y recarga workers sin cortar el agente | **Sí (`+ --yes`)** |
| `remote restart-profile --profile <p>` | Reinicia el worker de un perfil remoto | **Sí (`+ --yes`)** |
| `remote restart-agent` | Recarga config y reconecta el canal de control del agente | **Sí (`+ --yes`)** |
| `remote install-service` / `uninstall-service [--agent] [--system]` | Instala o quita servicio `systemd`/Task Scheduler en el remoto | **Sí (`+ --yes`)** |
| `remote forget-host-key --host <VPS_IP>` | Borra entrada obsoleta de `known_hosts` tras reconstruir VPS | **Sí (`+ --yes`)** |
| `remote update [--check] [--version <tag>] [--force] [--no-restart]` | Comprueba o actualiza el binario del endpoint remoto desde GitHub Releases (SHA-256 + rollback + reinicio automático con código `75`) | **Sí (`+ --yes` salvo `--check`)** |
| `remote destroy-cloud --profile <p> --yes` | Ordena destruir instancia cloud vinculada al remoto | **`allow_remote_destroy = true`** |

---

## 4. Servicios persistentes (`install-service` / `uninstall-service`)

> **Regla importante si usas `[agent]`:** `tetherctl agent` arranca y supervisa automáticamente todos los perfiles incluidos en `[agent].profiles`. Por eso, instala **solo** `install-service --agent` y **no** instales también `install-service --profile <p>` para esos mismos perfiles: desde `v0.5.0`, intentar `install-service --profile <p>` cuando `<p>` está en `[agent].profiles` falla explícitamente con código `-32002` y sugerencia `install-service --agent --system` (salvo `--force`), además de existir `lockfile` exclusivo en `run_supervisor`.

### `tetherctl install-service [--profile <p> | --agent] [--watchdog] [--service-name <nombre>] [--system] [--dry-run] [--print-xml] [--force] [--yes] [--json]`
- **Linux (`systemd`):** crea unidad en `/etc/systemd/system/` (con `--system`) o `~/.config/systemd/user/` con `After=network-online.target`, `ExecStartPre=-` probando todos los `tunnel_ports` (no bloqueante ni dependiente de `nc` para garantizar fallback y captura `diag` offline desde `v0.5.1`), `Restart=always`, `RestartSec=5`, recarga `daemon-reload` y habilita al arranque. Cuando instalas un servicio de usuario (sin `--system`), intenta habilitar automáticamente `loginctl enable-linger $USER` para que el túnel arranque tras reiniciar aunque no hayas abierto sesión gráfica. Con `--service-name` personaliza el nombre de la unidad (`<nombre>.service`).
- **Windows (`Task Scheduler`):** registra tarea XML con `<BootTrigger>` y `<LogonType>S4U</LogonType>` (con `--system`, corre tras reiniciar aunque nadie haya iniciado sesión) o `<LogonTrigger>`.
- **`--dry-run`:** muestra un resumen legible en una línea de la tarea/unidad a crear sin modificar el sistema. Añade **`--print-xml`** para ver el archivo XML / `systemd` completo.
- **`--force`:** fuerza la instalación por perfil (o limpia tareas de perfil redundantes al instalar `--agent`).
- **En la TUI:** pulsa `I` (`service-manager`).

### `tetherctl uninstall-service [--profile <p> | --agent] [--watchdog] [--service-name <nombre>] [--system]`
- Detiene, deshabilita y elimina el servicio o tarea programada asociada (incluyendo drop-in `override.conf` si existe).

---

## 5. Ciclo de vida Cloud Vultr y Sesiones (`cloud` y `session`)

> **Recuerda:** apagar un VPS en Vultr **NO detiene el cobro**; solo destruirlo (`destroy`/`reap`) detiene el cobro.

- **`tetherctl cloud create --profile <p> [--ttl <horas>]`**: sube tu llave pública si hace falta, crea el VPS con firewall y `authorized_keys` endurecido (`restrict,port-forwarding,permitlisten=...`) y deshabilita `ssh.socket` en Ubuntu.
- **`tetherctl cloud destroy --profile <p> [--yes] [--force]`**: detiene túneles, borra el VPS por API y limpia estado local.
- **`tetherctl cloud recreate --profile <p> [--yes]`**: destruye y crea de nuevo en un paso devolviendo la nueva IP.
- **`tetherctl cloud adopt --profile <p> --instance-id <ID>`**: adopta un VPS existente creado manualmente en el panel para poder controlarlo o destruirlo luego por CLI/TUI.
- **`tetherctl cloud list [--prefix tether] [--json]`** y **`tetherctl cloud status [--json]`**: inspecciona instancias, tarifas, tags, costo acumulado y TTL.
- **`tetherctl cloud reap [--prefix tether] [--yes]`**: encuentra y destruye instancias huérfanas con tu prefijo que ya no figuran en el estado local.
- **`tetherctl cloud watchdog --profile <p>`**: vigila cada 5 minutos si venció `cloud_ttl_hours` o se alcanzó `max_cost_usd` y destruye automáticamente en modo efímero.
- **`tetherctl cloud update-dns --profile <p>`**: actualiza DuckDNS con la IP actual del VPS.
- **`tetherctl session start --profile <p> [--fresh] [--ttl <h>] [--json]`**: todo en uno (crea VPS si no existe → prepara → abre túnel → ejecuta health check → muestra resumen).
- **`tetherctl session stop --profile <p> [--destroy]`**: detiene túnel y, con `--destroy` o `auto_destroy_on_stop = true`, destruye el VPS.

---

**Anterior:** [← Capítulo 4: Configuración](04-configuracion-tether-toml.md) | **Siguiente:** [Capítulo 6 — Runbooks operativos por escenario (Linux/Windows y Sede Remota) →](06-runbooks-escenarios.md)
