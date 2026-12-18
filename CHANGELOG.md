# Changelog (`tetherctl`)

Todos los cambios relevantes del proyecto se documentan en este archivo.

## [0.5.7] - 2026-12-18 — Actualizador seguro local y remoto desde GitHub Releases (`update` + `remote update`)

### Añadido y mejorado
- **Nuevo módulo [`src/update.rs`](src/update.rs) y subcomandos `tetherctl update` (alias `self-update`) + `tetherctl remote update`:**
  - **Local (`tetherctl update`):** soporta `--check`, `--version <tag>`, `--force`, `--from-dir <carpeta>` (USB offline), `--yes` y `--json`.
  - **Remoto (`tetherctl remote update` / RPC `self_update`):** permite actualizar endpoints ya desplegados (`>= v0.5.7`) como mecanismo de respaldo cuando falte un comando nuevo. Solo acepta Releases oficiales de `Trsitamskull/tether-ctl` (nunca URLs ni `from_dir` remotos), exige `allow_remote_admin = true` + `--yes` (`-32002`), registra en `state/audit.log` y finaliza el agente con código `75` para que `systemd` (`Restart=always`) o Task Scheduler (`RestartOnFailure`) recarguen automáticamente el binario actualizado.
  - **Mantenimiento acotado (`maint` / Windows JEA):** [`scripts/setup_maint_ssh.sh`](scripts/setup_maint_ssh.sh) añade `update --check --json` y `update --yes` a `/etc/sudoers.d/tether-maint`, y [`scripts/setup_maint_jea.ps1`](scripts/setup_maint_jea.ps1) expone `Invoke-TetherUpdate`.
  - **Garantías criptográficas y atómicas:** validación SHA-256 en tiempo constante contra `SHA256SUMS.txt` antes de descomprimir, bloqueo de *path traversal* en `.tar.gz`/`.zip`, chequeo previo de permisos de escritura, prueba `--version` sobre binario temporal y rollback automático (`.bak` en Linux, `.exe.old` en Windows) sin tocar `tether.toml`, llaves ni tokens.
- **Paleta TUI (`src/tui.rs`):** nuevo comando `:check-update` (`Comprobar actualización`) en segundo plano.
- **Pruebas unitarias y documentación:** nuevas pruebas en [`src/update.rs`](src/update.rs), [`src/agent.rs`](src/agent.rs) (`self_update_rpc_enforces_remote_admin_and_confirmation`) y [`src/setup.rs`](src/setup.rs), más sincronización de [`README.md`](README.md), [`docs/02-instalacion.md`](docs/02-instalacion.md), [`docs/03-guia-tui.md`](docs/03-guia-tui.md), [`docs/05-referencia-comandos.md`](docs/05-referencia-comandos.md) y [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md).

## [0.5.6] - 2026-12-18 — Acceso de mantenimiento acotado a la conexión, `repair` y `rotate-log`

### Añadido y mejorado
- **Subcomandos locales de reparación (`src/cli.rs`, `src/supervisor.rs`, `src/main.rs`):**
  - `tetherctl repair [--profile <p>] [--reset-known-hosts] [--dry-run] [--yes] [--json]`: limpia `state/<p>.lock` huérfanos cuyo PID murió (respetando locks vivos), respalda `state/<p>.json` corruptos a `.json.bak` (`0600`), reconcilia inconsistencias entre `state/<p>.json` y `state/agent.json` (`dead_pid_state_drift`, `agent_channel_drift`) y opcionalmente respalda y limpia entradas de `known_hosts`.
  - `tetherctl rotate-log [--json]`: fuerza la rotación inmediata de `logs/tetherctl.log` (`log -> .log.1..3`) creando un archivo nuevo con permisos `0600`.
  - `strip_host_from_known_hosts` extraído como helper compartido en `src/supervisor.rs` (reutilizado en `src/agent.rs`).
- **Acceso de mantenimiento acotado en Linux (`scripts/setup_maint_ssh.sh`, `scripts/tetherctl-edit-config.sh`):**
  - Usuario local `maint` sin contraseña ni forwarding SSH (`Match User maint` en `/etc/ssh/sshd_config.d/98-tether-maint.conf`).
  - Allowlist auditable `/etc/sudoers.d/tether-maint` (`0440`, validada con `visudo -c -f` y compatible tanto con `sudo` clásico como con `sudo-rs` sin wildcards ni `requiretty`) comentada regla por regla: lectura acotada (`ls`/`stat`/`du` solo sobre `state/`, `logs/`, `keys/`, `/run/tetherctl/` y archivos fijos), `mv` a `.bak`, `rm -f` de archivos fijos concretos (`repair --yes` maneja `*.lock`/`*.json` dinámicos sin `rm -rf`, sin `/home/*`, sin `nano`/`vim`/`visudo` directos, sin `apt`/`dnf`/`bash`/`su`).
  - Helper `/usr/local/bin/tetherctl-edit-config` que resuelve rutas canónicas (`realpath -m`), rechaza symlinks, baja privilegios con `runuser` a `maint` para `nano --restricted`, valida `tether.toml` con `doctor --skip-network --json` y revierte si hay errores; soporte completo `--uninstall` e idempotencia.
- **Equivalente Windows JEA (`scripts/setup_maint_jea.ps1`):**
  - Registra endpoint PowerShell JEA (`ConstrainedLanguage` + `RunAsVirtualAccount`) para `maint` con 8 funciones acotadas a `C:\ProgramData\<service-name>\` (`Get-TetherStateFiles`, `Get-TetherLogTail`, `Backup-TetherFile`, `Remove-TetherTempFile` sin `-Recurse`, `Invoke-TetherRepair`, `Invoke-TetherRotateLog`, `Get-TetherServiceStatus`, `Restart-TetherServiceTask`).
- **Tests y documentación:**
  - Nuevas pruebas unitarias para `rotate_log_file_now`, `repair_profile_in_dir` y `setup_maint_ssh.sh` + `tetherctl-edit-config.sh` (incluyendo `visudo -c`, tests positivos/negativos, symlinks, rollback e idempotencia), más comprobación `bash -n` en CI.
  - Documentación completa actualizada en [`README.md`](README.md), [`docs/05-referencia-comandos.md`](docs/05-referencia-comandos.md), [`docs/06-runbooks-escenarios.md`](docs/06-runbooks-escenarios.md), [`docs/07-cloud-costos-y-seguridad.md`](docs/07-cloud-costos-y-seguridad.md) y [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md).

### Propuestas técnicas documentadas para `v0.6.0`
- Verbos JSON-RPC acotados a `resolve_base_data_dir()` (sin shell, con `--yes` y `state/audit.log`): `files_ls`, `file_show` (sanitizado, nunca `keys/` ni `agent.token`), `file_backup`, `file_restore`, `file_delete` (solo `.bak` y `.lock` huérfanos), `remote repair` y `remote rotate-log`.
- Indicador de *drift* `state/<p>.json` vs `state/agent.json` visible en el panel **`Estado del Enlace y VPS`** de la TUI.

---

## [0.5.5] - 2026-12-18 — Hotfix panic UTF-8 en parser de logs de la TUI

### Corregido
- **Panic por corte UTF-8 (`str::get(..len)`) en `src/tui.rs`:** reemplazado slicing directo por índice de bytes en `strip_level_prefix`, `extract_log_sort_key` y `format_log_line_for_tui`. Un mensaje que empezaba por palabras con tilde en los primeros 5 bytes (como `"Sesión SSH autenticada..."`, donde `'ó'` ocupa los bytes `4..6`) provocaba panic al comparar contra `"ERROR"` (5 bytes) al abrir la TUI. Añadida prueba de regresión con cadenas multibyte en español.

---

## [0.5.4] - 2026-12-18 — Registros estilo consola con auto-scroll, limpieza ANSI y diagnóstico `diag`/`doctor` en español

### Añadido y corregido
- **Eliminación total de basura ANSI en logs (`src/main.rs`, `src/health.rs`):**
  - `init_logging` activa `.with_ansi(false)` también en modo daemon/CLI (`tui_mode == false`), evitando que `tracing_subscriber` escriba códigos `[2m`/`[32m`/`[0m` en `logs/tetherctl.log`.
  - `strip_ansi_sequences` integrado en `sanitize_text` limpia secuencias CSI/SGR reales o truncadas de logs antiguos en disco sin afectar etiquetas legítimas (`[OK]`, `[1]`, `[HH:MM:SS]`).
- **Panel `Registros` estilo consola con auto-scroll inteligente (`src/tui.rs`):**
  - Orden cronológico de **consola/terminal** (`extract_log_sort_key` unificando `file_logs` y `app_logs` por timestamp UTC hasta microsegundos): los eventos antiguos suben y los nuevos se añaden al final con indicador `▶`.
  - **Auto-scroll condicional (`compute_log_window`, `apply_log_scroll_up`, `apply_log_scroll_down`):** si estás al final (`Auto-scroll`), baja automáticamente con cada nuevo registro; si haces scroll hacia arriba (`↑`/`k`/rueda) para leer historial antiguo, **pausa el auto-scroll** (`PAUSADO X-Y/Total`) y solo lo reactiva al volver al fondo o pulsar `G`/`End`.
  - Traducción a español legible (`humanize_log_message`, `parse_tracing_kv`) quitando ruido como `pid=Some(...)` y explicando qué ocurrió en cada evento.
- **Visor `DiagViewer` (`[g]`) y `DoctorResult` (`[D]`) rediseñados (`src/tui.rs`, `src/diag.rs`):**
  - **`src/diag.rs`:** `collect_service_snapshot` consulta `systemd --system` y hace fallback automático a `systemctl --user` / `journalctl --user`, filtrando `-- No entries --`; `ethtool` prioriza la interfaz `UP` e indica qué interfaz se midió (`Interfaz consultada: wlp2s0 (UP)`).
  - **`src/tui.rs`:** veredicto claro arriba (`TODO OK` / `OK CON AVISOS` / `CON FALLOS`), nombres amigables (`Tarjeta de red`, `Puerto SSH VPS`, `Dirección IP`), detalles DHCP/link resumidos sin desbordar IPv6, resumen de red humano al inicio de `[2] Red y DNS`, estado de servicio/perfil sin `Some(...)` en `[3] Servicios y Logs`, guía `[4] Qué hacer` y pie de modal con rango de líneas.

---

## [0.5.3] - 2026-12-18 — Rediseño visual y de legibilidad de la TUI

### Mejorado y corregido (`src/tui.rs`)
- **Tarjeta contextual `Estado del Enlace y VPS` para VPS manuales (`draw_cloud_panel`, `build_link_diagnosis`):** cuando el perfil no usa instancia Vultr gestionada, reemplaza el mensaje confuso *"sin instancia cloud activa"* y la barra vacía por un mapa visual de ruta coloreado (`[Tu PC] ──► [VPS] ──► [Remoto]` o inversa), diagnóstico en español claro del estado real y acciones rápidas (`[h]`, `[D]`, `[g]`, `[e]`, `[c]`).
- **Corrección de `Costo: $-0.0000` y barra superior inteligente (`sanitize_display_cost`, `draw_top_bar`):** elimina el negativo flotante (`-0.0`), oculta `Costo`/`TTL` cuando no hay instancias Vultr activas (mostrando `VPS: <host>:<puerto>`) y reemplaza *"Sin agente local"* en equipos controladores por **`Controlador · X/Y OK`**.
- **Sin truncamientos ni abreviaturas opacas:** columna izquierda ampliada a `34` cols (en terminales `>= 115` cols), título de panel `Endpoints` limpio y items remotos compactos (`[OK] nombre · HTTP · uptime` / `[CAIDO] nombre · :puerto`), espaciado correcto tras `▶` en `panel_block`, perfiles etiquetados `(Local·Pers)`/`(Inv·Efím)` y tabla `Túneles SSH` con cabeceras en español (`PERFIL`, `MODO`, `LOCAL`, `REMOTO`, `SSH`, `PID`, `ESTADO`, `CHECK`, `HTTP`, `ACTIVO`).
- **Sparkline coherente con fallos (`compute_latency_stats`, `draw_latency_sparkline`):** calcula `mín`/`prom`/`máx` y, si la última sonda HTTP falló, muestra `actual: SIN RESPUESTA · último OK: Xms` en amarillo en lugar de contradecir al indicador rojo de salud.
- **Logs normalizados y sin prefijo duplicado (`format_log_line_for_tui`, `push_app_log_level`):** unifica marcas de tiempo a `[HH:MM:SS]` con nivel alineado (`INF`, `WRN`, `ERR`, `DBG`) y corrige la duplicación `INFO ERROR:` al registrar fallos internos de la TUI.
- **Barra inferior de alto contraste (`draw_bottom_bar`):** fondo oscuro `Rgb(24, 28, 36)`, badge ` LOCAL ` (cian) o ` REMOTO ` (magenta) y atajos bicolores legibles.

---

## [0.5.2] - 2026-12-17 — Estándares de instalación y hardening

### Añadido y mejorado
- **`tetherctl setup --standard-paths [--service-name <nombre>] [--force]` (`src/cli.rs`, `src/setup.rs`, `src/service.rs`, `src/main.rs`):**
  - Instala siguiendo convenciones FHS (`/var/lib/<service-name>/` con `0700`/`0600` en Linux) y `C:\ProgramData\<service-name>\` con ACL `SYSTEM:(F)` + `Administrators:(F)` en Windows.
  - Nuevo flag `--service-name` en `setup`, `install-service` y `uninstall-service` validado según reglas systemd (`[a-zA-Z0-9:_.-]+`), permitiendo múltiples instalaciones aisladas por entorno (`tetherctl-lab1`, `tetherctl-lab2`).
  - Rechaza sobrescribir contenido ajeno existente salvo `--force` y es idempotente sobre instalaciones propias.
- **Credencial en archivo con ACL (`TETHER_AGENT_TOKEN_FILE`) y `TETHER_DATA_DIR` (`src/rpc.rs`, `src/supervisor.rs`, `src/agent.rs`, `src/cloud.rs`):**
  - Orden de resolución del token: `TETHER_AGENT_TOKEN` > `TETHER_AGENT_TOKEN_FILE` > keyring del SO. En `--standard-paths`, el drop-in `systemd` usa `Environment="TETHER_AGENT_TOKEN_FILE=..."` sin exponer el token en `systemctl cat`.
  - `doctor` (incluido `--skip-network`) añade el check `agent_token_file` validando existencia, no vacío y permisos estrictos (`0600`/`0400` Unix o ACL restringida en Windows) y normaliza el nombre del check `known_hosts`.
- **Defaults operativos en `--standard-paths` y watchdog desacoplado (`src/setup.rs`, `src/supervisor.rs`):**
  - Cuando el perfil no los sobreescribe, `--standard-paths` fija `keepalive_jitter_secs = 15`, `check_interval_secs = 60` y `tunnel_ports = [443, 8080, 22]`.
  - El watchdog TCP anti-zombi se mantiene fijo a `20s` independientemente de `check_interval_secs` (HTTP health cada `60s`).
- **Persistencia nativa del controlador externo (`setup-controller --install-service`, auto-linger en `src/service.rs`):**
  - `setup-controller` añade `--install-service` (y `--system`) para instalar y arrancar en el mismo paso el servicio persistente del perfil local `-L` (`systemd --user` / `system` en Linux, Task Scheduler en Windows), evitando depender de `tmux` o `nohup` ante cierres de terminal, suspensiones y reinicios.
  - En Linux, `install-service` sin `--system` intenta activar automáticamente `loginctl enable-linger $USER` (sin fallar si requiere `sudo`).
- **Script de validación pre-despliegue (`scripts/validate_deployment.sh`):**
  - Verifica 12 puntos (systemd enabled/state, permisos `0600`/`0644`, ausencia de rutas legacy, `doctor --skip-network --json`, `sleep/suspend/hibernate/hybrid-sleep` masked, defaults TOML, `diag collect --reason manual`, limpieza de `$HOME`) con salida legible o `--json` y códigos `0`/`1`.

### Qué cambia y qué NO cambia en `v0.5.2`

| Aspecto | Cambia | No cambia |
| --- | --- | --- |
| Instalación OS y credenciales | Rutas FHS/`ProgramData`, `--service-name`, `agent.token` con `TETHER_AGENT_TOKEN_FILE` y `0600`/ACL | Nunca se guardan secretos en `tether.toml`, logs, errores ni reportes |
| Tráfico y cadencia de sondas | Jitter `15s`, health HTTP `60s`, prioridad puerto `443` (watchdog TCP sigue a `20s`) | El tráfico en el cable sigue siendo SSH (`russh`); no incluye TLS/WebSocket wrapping |
| Alcance del entorno | Validación pre-despliegue automatizada de 12 checks (`validate_deployment.sh`) | Inventario/NAC/802.1X/EDR y cuentas legítimas quedan fuera del alcance |

---

## [0.5.1] - 2026-12-17 — Despliegue a ciegas multi-puerto y aislamiento `1 Interno -> N Externos`

### Añadido y corregido
- **Fallback multi-puerto en `[agent]` (`src/config.rs`, `src/agent.rs`, `src/cloud.rs`):** nuevo campo `[agent].tunnel_ports` (y herencia automática de `[agent].profiles` si se omite). El canal de control `-R` ahora sondea los puertos candidatos en orden (`select_reachable_tunnel_port`, ej. `[443, 8080, 22]`) y guarda `active_ssh_port` en `state/agent.json`.
- **`systemd` `ExecStartPre=-` no bloqueante y multi-puerto (`src/service.rs`):** `ServiceSpec.ssh_ports` sondea todos los puertos configurados (`nc -z -w 2`), ignora el fallo si falta `nc` o todavía no hay red (`ExecStartPre=-` ... `exit 0`), garantizando que `tetherctl agent` arranque en despliegues a ciegas para ejecutar fallback real de puertos y capturar `[diag]` offline.
- **Modo invitado solo-web en `setup-controller --web-only` (`src/cli.rs`, `src/setup.rs`, `src/main.rs`):** configura únicamente `[profiles.<e>-local]` sin `[endpoints.<e>]` ni `TETHER_AGENT_TOKEN`, e imprime la línea exacta endurecida para `/root/.ssh/authorized_keys` del VPS (`restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>"` para invitados, añadiendo `<CONTROL_PORT>` solo para administradores).

### Documentación
- Añadido en [`docs/06-runbooks-escenarios.md`](docs/06-runbooks-escenarios.md) y [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md) el patrón **`1 Interno -> N Externos`** (Admin vs Solo Web con `permitopen` y revocación por llave), soporte multi-sede en VPS y `Port 443` recomendado en `sshd` del VPS. Actualizados [`README.md`](README.md), [`tether.toml.example`](tether.toml.example), [`docs/04-configuracion-tether-toml.md`](docs/04-configuracion-tether-toml.md), [`docs/05-referencia-comandos.md`](docs/05-referencia-comandos.md), [`docs/08-troubleshooting-y-faq.md`](docs/08-troubleshooting-y-faq.md) y [`MEMORY.md`](MEMORY.md).

---

## [0.5.0] - 2026-12-17 — Setup ergonómico e idempotencia

### Las 8 fricciones de despliegue resueltas en `v0.5.0`
| Fricción detectada en laboratorio | Solución implementada en `v0.5.0` |
| --- | --- |
| 1. `install.ps1 -System` / `install.sh` dejaban la ventana actual sin `PATH` actualizado | Ambos instaladores imprimen al terminar un one-liner exacto listo para copiar y refrescar el `PATH` en la sesión activa (`$env:Path = ...` / `export PATH=...`). |
| 2. Configurar token con `setx /M` fallaba por espacios o líneas compuestas | Nuevo `tetherctl setup --token / --token-file` persiste `TETHER_AGENT_TOKEN` y `TETHER_CONFIG` en ámbito `Machine` (sin exponerlos en `argv`) o en drop-in `systemd` `0600`. |
| 3. `mkdir keys`, `icacls` / `chmod 600`, `Add-MpPreference`, `known_hosts` y `doctor` manuales | `install.ps1 -System` aplica exclusión Defender por defecto (`-IncludeDefenderExclusion` / `-NoDefenderExclusion`); `install.sh --system` añade notas SELinux/AppArmor; `tetherctl setup` automatiza todo el ciclo e `install-controller` (`setup-controller`) arma el lado externo en 1 comando. |
| 4. Instalar `--agent --system` y `--profile <p> --system` a la vez creaba dos supervisores compitiendo por `:9000` | `install-service --profile <p>` (CLI, RPC y TUI `I`) rechaza perfiles ya listados en `[agent].profiles` con código `-32002` y `hint: "install-service --agent --system"` (salvo `--force`), y `install-service --agent` limpia tareas duplicadas con `--force`/`--yes` o en `setup`. |
| 5. Un segundo supervisor vivo podía sobrescribir `state/<perfil>.json` | `run_supervisor` adquiere un lockfile exclusivo `state/<perfil>.lock` (PID atómico) y verifica `check_existing_live_supervisor`, saliendo limpio con código `0` si ya hay uno vivo. |
| 6. `Error: ExitOnForwardFailure: tcpip-forward rechazado` solo se veía corriendo `_worker` a mano | `run_supervisor` captura y drena las últimas 20 líneas de `stderr` del worker en `recent_errors[*].stderr_tail` (sanitizado) al fallar, visibles directo en `tetherctl status --json`. |
| 7. `control_channel_connected` en `state/<perfil>.json` aparecía `false` aunque `-R 9010` estaba vivo | `load_or_default_state`, `run_supervisor`, `agent status` y `status --json` hidratan `control_channel_connected` leyendo `state/agent.json` como fuente de verdad/fallback. |
| 8. `install-service --dry-run` imprimía ~40 líneas de XML difícil de leer | `--dry-run` muestra por defecto un resumen en 1 línea (`render_service_summary`); añade `--print-xml` para imprimir la unidad o el XML completo. Además, `status --json` prioriza los campos clave (`state`, `control_channel_connected`, `http_status`, `tunnel_pid`, `recent_errors`, `restart_count`) y `up --system` instala/arranca el servicio del sistema en un paso. |

### Resiliencia adicional de red y diagnóstico (`src/ssh.rs`, `src/remote.rs`)
- Añadidos timeouts explícitos en `connect_russh_session` (20 s para handshake SSH) y `tcpip_forward` (15 s para binds `-R` de datos y control) para evitar bloqueos indefinidos si cambia la interfaz Ethernet ↔ Wi-Fi a mitad del handshake.
- Mensajes diagnósticos accionables en `ExitOnForwardFailure` (`tcpip_forward_rejected_message`) y en el timeout de handshake JSON-RPC (`call_remote_rpc_with_token`) señalando sesiones `sshd` zombis en el VPS cuando falta `ClientAliveInterval 15` / `ClientAliveCountMax 3`.

---

## [0.4.0] - 2026-12-16

### Añadido
- **TUI interactiva completa (`src/tui.rs`, `src/supervisor.rs`, `src/service.rs`):**
  - **`attach` directo desde la TUI (`a` / `: attach`):** espera hasta 60s a que el VPS exponga `remote_bind`, abre el túnel local `-L` y muestra un toast con la URL lista para abrir en navegador.
  - **Visor diagnóstico `diag` con 4 pestañas (`g` / `: diag`):** navega con `1-4` o `Tab` entre `[1] Checks`, `[2] Red & DNS`, `[3] Servicios & Logs` y `[4] Acciones sugeridas`; **`e`** exporta `.tar.gz` local o descarga el paquete remoto (`diag_pull`).
  - **Formulario modal de remediación remota (`E` / `: remote-edit`):** edita `local_bind`, `health_url`, `tunnel_ports` o `forget_host_key` sobre el endpoint remoto seleccionado con validación previa, modal de confirmación, `reload_config` automático y registro en `audit.log`; nuevo comando `: remote-restart-agent`.
  - **Asistente visual de servicios (`I` / `: service-manager`):** vista previa en vivo de la unidad `systemd` o tarea XML de Windows (`--dry-run`), selector de tipo (`t`: Túnel / Agente / Watchdog) y ámbito (`m`: Sistema / Usuario), e instalación/desinstalación directa (`i`/`u`) local o remota.
- **Instaladores verificados y paquetes nativos (`scripts/install.sh`, `scripts/install.ps1`, `.github/workflows/release.yml`):**
  - `install.sh` (Linux `x86_64`) e `install.ps1` (Windows `x86_64` PowerShell) con descarga, verificación estricta de `SHA256SUMS.txt`, `--from-dir` / `-FromDir` para entornos offline USB, `Unblock-File`, gestión limpia de `PATH` y `--uninstall` / `-Uninstall`.
  - Empaquetado nativo `.deb` (`amd64`) y `.rpm` (`x86_64`) en GitHub Releases + pruebas automáticas de ambos instaladores dentro de GitHub Actions.
- **Documentación por capítulos (`docs/01`–`09`), `AGENTS.md`, `MEMORY.md` y `README.md` renovado:**
  - Manual progresivo pensado tanto para personas que empiezan desde cero (analogías, glosario A–Z, guía campo por campo y diccionario CLI) como para agentes de IA (`docs/09-guia-para-agentes-ia.md`), conservando todos los runbooks por combinación OS y el caso de sede remota por Ethernet (`PRU-005`), junto con reglas de sincronización continua en [`AGENTS.md`](AGENTS.md) y memoria técnica en [`MEMORY.md`](MEMORY.md).

---

## [0.3.2] - 2026-12-16

### Añadido
- **Captura automática de diagnóstico offline (`src/diag.rs`):** nuevo módulo y comandos `tetherctl diag collect|show|export|import|clear` que capturan automáticamente snapshots sanitizados (`state/diag/<perfil>-<UTC>.json` y `-latest.json`) en fallos de arranque/watchdog/canal de control sin bloquear los reintentos, con rotación (`max_snapshots = 5`), límite de tamaño (`max_snapshot_bytes = 262144`), resumen tipo `doctor`, exportación `.tar.gz`/`.zip` con `README.txt` y `SHA256SUMS.txt` como salvavidas offline USB.
- **Diagnóstico y remediación remota estructurada (`src/agent.rs`, `src/cli.rs`, `src/main.rs`):** nuevos verbos JSON-RPC (sin shell arbitraria) y CLI: `remote doctor`, `remote diag`, `remote diag pull`, `remote probe-target`, `remote network`, más verbos administrativos protegidos por `allow_remote_admin = true` + `confirmed` (`--yes`) + rate limit (10/min) + `remote_admin_allowlist` + `state/audit.log` (`0600`): `reload-config`, `set-local-bind`, `set-profile-option`, `restart-profile`, `restart-agent`, `install-service`, `uninstall-service`, `forget-host-key`.
- **`doctor --skip-network` / `--offline` y hostname en `local_bind`:** permite validar `tether.toml`, llaves y `known_hosts` local antes de entregar un equipo preconfigurado, además de soportar resolución DNS interna (`dns_internal`) cuando `local_bind` usa hostname (ej. `eliseo.defensoria.gov.co:80`).
- **TUI ampliada (`src/tui.rs`):** `D` ejecuta `doctor` en Local o Remoto, `g` captura/muestra `diag` (Local o Remoto), y la paleta `:` añade `diag-export`, `remote-probe`, `remote-network`, `remote-reload` y `remote-restart`.

### Documentación
- Añadido en `README.md` el **"Runbook: Endpoint Linux preconfigurado en sede remota por Ethernet (acceso persistente y control remoto)"** con secciones `A`–`G`, uso 100% en TUI, salvavidas USB offline (`diag`), matriz de remediación remota y apéndice de laboratorio (`PRU-005`).

---

## [0.3.1] - 2026-12-16

### Correcciones y documentación
- **Cloud-init (`src/cloud.rs`):** `build_authorized_keys_options` / `collect_permit_listen_ports` ahora incluyen automáticamente `permitlisten="127.0.0.1:<p>"` no solo para `tunnel_ports`, sino también para el puerto de `remote_bind` (túnel inverso `-R`) y el `control_port` del agente (`[agent]` / `[endpoints]` / default `9010`), evitando que `sshd` rechace el canal de control del agente cuando la llave tiene `restrict,port-forwarding`.
- **Cloud-init Ubuntu 24.04/26.04 (`src/cloud.rs`):** deshabilita `ssh.socket` (`systemctl disable --now ssh.socket || true`) y habilita `ssh.service` antes de reiniciar `sshd` para garantizar que los puertos adicionales (`8080`, etc.) en `/etc/ssh/sshd_config.d/99-tetherctl.conf` queden escuchando de inmediato.
- **Preflight `doctor` (`src/supervisor.rs`):** en perfiles `mode = "reverse"`, `run_doctor` añade la verificación `reverse_target` sondeando por TCP `local_bind` (el destino interno alcanzable desde el equipo interno).
- **Semántica explícita de `reverse`:** ejemplos y plantillas en `README.md` y `tether.toml.example` muestran claramente que en `mode = "reverse"`, `local_bind` es el destino alcanzable desde el endpoint interno (ej. `198.51.100.20:80` o `<INTERNAL_TARGET_IP>:80`) y `remote_bind` es el bind en `127.0.0.1` del VPS (`127.0.0.1:9000`).
- Añadida la sección **"Runbooks operativos por combinación de sistemas operativos"** cubriendo las 4 combinaciones (**Linux → Linux**, **Windows → Linux**, **Windows → Windows**, **Linux → Windows**).

---

## [0.3.0] - 2026-12-16

### Añadido
- Control remoto de endpoints vía VPS (`tetherctl agent` + `tetherctl remote`) con JSON-RPC 2.0 sobre TCP y autenticación en tiempo constante (`TETHER_AGENT_TOKEN`).
- Registro `[endpoints.<nombre>]` (`vps_host`, `vps_port`, `vps_user`, `identity_file`, `control_port`, `token_env`) y soporte `ssh-agent` (`SSH_AUTH_SOCK` / Named Pipe / Pageant).
- Subcomandos `attach [--wait]`, `doctor`, `init`, `clean`, `cloud reap` y `max_cost_usd`.
- Backoff exponencial con jitter ±20%, `keepalive_jitter_secs`, `proxy_command` (para proxies obligatorios), tags cloud (`owner`, `profile`, `purpose`) y `ExecStartPre` en `systemd`.
- TUI moderna ampliada con Paleta de Comandos (`:` / `Ctrl+P`), panel `Endpoints`, `Sparkline` de latencia, barra `Gauge` Costo/TTL, botón de pánico `P`, visor de reporte `R` (`w` guarda `.md`+`.json`), `Doctor` (`D`), `Sesión completa` (`S`), logs remotos (`L`), wizard `n`, editor `e` y soporte de ratón.

---

## [0.2.0] - 2026-12-16

### Añadido
- Interfaz TUI interactiva completa como modo por defecto (`ratatui` + `crossterm`).
- Ciclo de vida cloud automático contra Vultr API v2 (`cloud create|destroy|recreate|status|adopt|list|watchdog|update-dns` y `session start|stop`).
- Modos efímero (`cloud_ttl_hours > 0`) y persistente (`cloud_ttl_hours = 0`) con soporte para enlaces por Ethernet de larga duración.

---

## [0.1.0] - 2026-12-16

### Añadido
- MVP inicial de `tetherctl`: túneles SSH `-L` / `-R` (`russh` y `openssh`), watchdog anti-zombi, health checks HTTP sanitizados, reportes Markdown/JSON, `install-service` / `uninstall-service` para `systemd` y Windows Task Scheduler.
