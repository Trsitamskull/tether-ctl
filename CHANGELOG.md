# Changelog (`tetherctl`)

Todos los cambios relevantes del proyecto se documentan en este archivo.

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
