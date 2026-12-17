# Capítulo 9 — Guía técnica para Agentes de IA y automatización

Este documento resume contratos de CLI, esquemas de disco, protocolo RPC e invariantes de [`tetherctl`](../README.md) para agentes de IA y scripts de automatización sin necesidad de leer todo el código fuente.

---

## 1. Reglas de ejecución no interactiva para agentes

1. **Nunca invoques `tetherctl` sin subcomando** en un entorno sin TTY (o pasa `--no-tui`): sin subcomando abre la TUI en pantalla completa.
2. **Usa `--json` siempre que exista:** `status`, `health`, `doctor`, `diag collect|show|export|import`, `cloud status|list|reap`, `session start`, `remote *`.
3. **Usa `--yes` (y `--force`) en acciones destructivas o administrativas:** `cloud destroy --yes --force`, `cloud reap --yes`, `clean --yes`, `diag clear --yes`, `remote reload-config|set-local-bind|set-profile-option|restart-profile|restart-agent|install-service|uninstall-service|forget-host-key --yes`.
4. **Usa `--dry-run` antes de `install-service`** para inspeccionar unidades `systemd` o XML `schtasks`.
5. **Usa `doctor --skip-network` (`--offline`)** cuando valides entornos preconfigurados sin conectividad al sitio final.
6. **Códigos de salida:**
   - `0`: éxito (`doctor` PASS/WARN, `diag collect` completado incluso sin red).
   - `1`: error de configuración, error de red/API, token rechazado, o `doctor` con al menos un check `FAIL`.
   - `2`: `tetherctl health` ejecutado con destino inaccesible o respuesta de error.
7. **Limpieza Cloud obligatoria:** al terminar pruebas efímeras verifica `tetherctl cloud status --json` y `tetherctl cloud reap --prefix tether` (**apagar un VPS no detiene el cobro**).

---

## 2. Protocolo JSON-RPC 2.0 (`agent` ↔ `remote`)

- **Transporte:** TCP en loopback del equipo interno (`[agent].listen`, default `127.0.0.1:9010`), reenviado al VPS por `-R 127.0.0.1:<control_port>:127.0.0.1:<listen_port>` y consumido desde el controlador vía `-L`.
- **Framing:** líneas JSON (`\n` delimited), tamaño máximo `4 MiB` (`MAX_RPC_LINE_BYTES`).
- **Autenticación obligatoria:** el primer mensaje debe ser `hello` con `{"protocol_version": "1.0", "token": "<TETHER_AGENT_TOKEN>"}`. El token se compara en tiempo constante ([`src/rpc.rs`](../src/rpc.rs)); si falta o es incorrecto responde `-32001` (`ERR_UNAUTHORIZED`) y cierra el socket.
- **Códigos de error principales:** `-32001` no autorizado, `-32002` acción prohibida (`allow_remote_admin = false`, falta `confirmed: true`, fuera de `remote_admin_allowlist`, rate limit `> 10/min`, o `allow_remote_destroy = false`), `-32601` método desconocido, `-32602` parámetros inválidos.
- **Métodos implementados ([`src/agent.rs`](../src/agent.rs)):**
  - Solo lectura / control túnel: `hello`, `status`, `start`, `stop`, `health`, `logs`, `report`, `doctor`, `diag`, `diag_pull` (paquete tar.gz en base64 + `sha256`), `probe_target`, `network`.
  - Administrativos (requieren `allow_remote_admin = true` + `confirmed: true` + `<= 10/min` + registro en `state/audit.log`): `set_host`, `reload_config`, `set_local_bind`, `set_profile_option`, `restart_profile`, `restart_agent`, `install_service`, `uninstall_service`, `forget_host_key`.
  - Destructivo cloud (requiere `allow_remote_destroy = true`): `destroy_cloud`.

---

## 3. Contratos en disco (`TETHER_STATE_DIR` o directorio de datos del SO)

Todos los archivos de estado/auditoría se escriben atómicamente (`.tmp` + `rename`) con permisos **`0600`** en Unix:

- **`state/agent.json`:** `{ name, listen, control_port, ssh_host, connected, pid, last_error, updated_at }`
- **`state/<perfil>.json`:** incluye `profile`, `mode`, `local_bind`, `remote_bind`, `ssh_host`, `ssh_port`, `active_tunnel_port`, `control_channel_connected`, `remote_endpoint_name`, `state`, `supervisor_pid`, `tunnel_pid`, `started_at`, `session_ended_at`, `restart_count`, `consecutive_failures`, `last_health`, `latency_history` (últimos 60), `recent_errors`.
- **`state/diag/<perfil>-<UTC>.json` y `<perfil>-latest.json`:** snapshot sanitizado con `timestamp`, `profile`, `mode`, `reason`, `tetherctl_version`, `config_sha256`, `host`, `checks`, `network`, `services`, `logs_tail`, `suggested_actions`, `summary_sha256`, `snapshot_sha256` (rotado a `max_snapshots = 5`, tope `max_snapshot_bytes = 262144`).
- **`state/audit.log`:** JSON lines rotativas (`2 MiB × 3`) con `{ timestamp, agent, action, endpoint_peer, params_sanitized, ok, detail }`.
- **`logs/tetherctl.log`:** rotación automática `5 MiB × 3`.
- **Reportes (`tetherctl report`):** incluyen `session_started_at`, `session_ended_at`, `reconnect_count`, `effective_uptime`, `tunnel_port_active`, `sanitized_payload_sha256` y `registro_pruebas_row`.

---

## 4. Arquitectura de módulos e invariantes de seguridad

```text
src/
├── main.rs        # Entrypoint CLI, TUI auto-launch/zero-config y despacho de subcomandos
├── cli.rs         # Definición clap (derive) de todos los subcomandos y flags
├── config.rs      # Esquema TOML estricto (#[serde(deny_unknown_fields)]) y validación
├── rpc.rs         # Framing JSON-RPC 2.0 delimitado por líneas y verificación constante de token
├── agent.rs       # Daemon agent, canal -R, handlers RPC seguros y audit.log
├── remote.rs      # Cliente remote vía túnel SSH -L hacia agent remoto
├── diag.rs        # Recolector offline Linux/Windows, rotación, exportación .tar.gz/.zip y SHA-256
├── cloud.rs       # Trait Provider + VultrProvider, cloud-init endurecido, tags, max_cost_usd, reap, DuckDNS
├── ssh.rs         # Motor russh (-N únicamente), ssh-agent, keepalive jitter, ProxyCommand y tunnel_ports
├── supervisor.rs  # Watchdog anti-zombi, backoff ±20%, attach, wait_for_remote_bind, doctor y clean
├── health.rs      # Sonda HTTP/TCP sin cuerpo ni cookies + sanitización URLs/textos
├── report.rs      # Generador Markdown/JSON + SHA-256 + fila registro_pruebas.md
├── service.rs     # Generadores systemd (ExecStartPre) y Windows Task Scheduler XML S4U
└── tui.rs         # Consola ratatui+crossterm: Paleta (:), DiagViewer pestañas, RemoteAdminEditor, ServiceWizard
```

### Invariantes no negociables (para contribuciones o modificaciones)
- **SSH solo con `-N`:** jamás habilitar shell interactiva ni ejecución de comandos remotos por SSH o RPC.
- **Autenticación segura:** solo llave SSH / `ssh-agent` y tokens en variables de entorno o keyring; nunca secretos en `tether.toml`, `state/`, `logs/`, `diag/` o `audit.log`.
- **Health y `probe_target`:** jamás capturar cuerpo HTML, `Cookie`, `Set-Cookie` ni `Authorization`; solo código HTTP, latencia y whitelist (`Server`, `X-Powered-By`, `Content-Type`).
- **Extensibilidad:** nuevos proveedores cloud implementando `Provider` en [`src/cloud.rs`](../src/cloud.rs); nuevas acciones en la TUI añadiéndolas a `PALETTE_COMMANDS` en [`src/tui.rs`](../src/tui.rs) y sus handlers correspondientes.

---

**Anterior:** [← Capítulo 8: Troubleshooting y FAQ](08-troubleshooting-y-faq.md) | **Volver al índice:** [Portada (`README.md`) →](../README.md)
