# Capítulo 4 — Guía completa de `tether.toml` y variables `TETHER_*`

El archivo `tether.toml` le dice a `tetherctl` qué túneles existen, a qué VPS conectarse y cómo vigilar su salud.
Para proteger tus credenciales, `tetherctl` usa validación estricta (`deny_unknown_fields`):
- **Si escribes un campo inventado** (por ejemplo `password = "..."`), `tetherctl` **rechaza arrancar** y te avisa de inmediato.
- Las llaves secretas (`TETHER_AGENT_TOKEN`, `TETHER_VULTR_API_KEY`) **nunca van en `tether.toml`**: se leen de variables de entorno o del llavero del sistema operativo.

> **Plantilla lista para copiar:** revisa [`tether.toml.example`](../tether.toml.example) en la raíz del proyecto.

---

## 1. Sección `[profiles.<nombre>]` (los túneles)

Puedes crear tantos bloques `[profiles.<nombre>]` como necesites (por ejemplo `[profiles.lab-http]`, `[profiles.lab-ethernet]`).

| Campo | Obligatorio | Por defecto | Qué significa en palabras simples y cuándo cambiarlo |
| --- | --- | --- | --- |
| `mode` | **Sí** | — | `"local"` (`-L`: trae tráfico del VPS hacia tu PC) o `"reverse"` (`-R`: empuja acceso desde la red interna hacia el VPS) |
| `ssh_host` | **Sí** | — | IP o dominio del VPS puente (o `"auto"` si usas Vultr API para que lea el último VPS creado para ese perfil) |
| `ssh_port` | No | `22` | Puerto SSH principal del VPS (ej. `8080` si el firewall bloquea el `22`) |
| `tunnel_ports` | No | `[]` | Lista ordenada de puertos a probar si el principal falla (ej. `[8080, 443, 22]`). Sustituye a `tunnel_port` singular |
| `tunnel_port` | No | `None` | Alternativa de un único puerto extra si no usas `tunnel_ports` |
| `ssh_user` | **Sí** | — | Usuario SSH en el VPS (por ejemplo `"root"` o `"audit"`) |
| `identity_file` | No | `None` | Ruta a tu **llave privada** SSH (ej. `~/.ssh/id_ed25519`). Si la omites usa `ssh-agent` del SO. **En servicios SYSTEM de Windows/Linux usa ruta absoluta** (sin `~`) |
| `known_hosts_file` | No | `~/.ssh/known_hosts` | Archivo donde se guarda la huella pública del VPS. Pon ruta absoluta en servicios de sistema |
| `local_bind` | **Sí** | — | **En `local`**: dónde escuchar en tu PC (`127.0.0.1:8080`). **En `reverse`**: destino alcanzable DESDE el equipo interno (acepta IP o hostname DNS, ej. `172.31.x.x:80` o `portal.interno:80`) |
| `remote_bind` | **Sí** | — | Dirección en el loopback del VPS (`127.0.0.1:9000`) que une ambos extremos |
| `health_url` | No | `http://<local_bind>/` | URL probada cada `check_interval_secs` para comprobar respuesta HTTP (`200 OK`, latencia, cabeceras seguras) |
| `check_interval_secs` | No | `20` | Cada cuántos segundos revisa el watchdog que el túnel sigue vivo |
| `max_failures` | No | `3` | Cuántos fallos consecutivos dispara el reinicio automático del túnel |
| `keepalive_jitter_secs` | No | `0` | Variación ± en segundos alrededor de `ServerAliveInterval=15` (ej. `3` → entre `12s` y `18s`) |
| `backend` | No | `"russh"` | Motor SSH: `"russh"` (integrado, recomendado, sin `ssh.exe`) u `"openssh"` (usa binario del SO) |
| `proxy_command` | No | `None` | Solo si tu red exige pasar por proxy HTTP CONNECT (ej. `"nc -X connect -x proxy:8080 %h %p"`) |
| `cloud_ttl_hours` | No | `0` | `0` = **persistente** (no se destruye solo). `> 0` = **efímero** (el watchdog cloud destruye el VPS al cumplirse las horas) |
| `auto_destroy_on_stop` | No | `false` | Si es `true`, `tetherctl session stop` destruye también el VPS |
| `max_cost_usd` | No | `None` | Tope máximo en dólares (ej. `2.00`): si se alcanza, el watchdog detiene y destruye el VPS |
| `remote_agent` | No | `None` | Nombre del `[endpoints.<nombre>]` asociado a este perfil para que `remote` lo use por defecto |
| `duckdns_domain` | No | `None` | Subdominio DuckDNS opcional para `cloud update-dns` tras `recreate` |
| `label_prefix` / `cloud_*` | No | `"tether"` / `None` | Prefijo y overrides de región/plan/OS para Vultr API |

---

## 2. Sección `[agent]` (en el equipo interno controlado remotamente)

Solo la pones en el equipo que va a recibir órdenes remotas vía `tetherctl agent`.

| Campo | Por defecto | Qué hace |
| --- | --- | --- |
| `listen` | `"127.0.0.1:9010"` | Dirección interna donde escucha el servidor JSON-RPC (no cambiar salvo conflicto) |
| `control_port` | `9010` | Puerto en `127.0.0.1` del VPS que expone este canal con `-R` |
| `token_env` | `"TETHER_AGENT_TOKEN"` | **Nombre** de la variable de entorno (o keyring) que guarda el secreto compartido (¡NO pongas aquí el secreto literal!) |
| `ssh_host` / `ssh_port` / `ssh_user` | `"auto"` / `22` / `"root"` | Dónde vive el VPS por el que el agente mantiene su canal `-R` |
| `tunnel_ports` | `[]` (hereda de `profiles`) | Lista ordenada de puertos SSH de fallback para el canal de control del agente (ej. `[443, 8080, 22]`). Si se omite, hereda `[profiles.<p>].tunnel_ports` (`v0.5.1`) |
| `identity_file` / `known_hosts_file` | `None` / `~/.ssh/known_hosts` | Llave privada y `known_hosts` que usa el agente (ruta absoluta en servicios de sistema) |
| `profiles` | `[]` | Lista de nombres de perfiles de datos que el agente puede supervisar/arrancar/parar |
| `allow_remote_destroy` | `false` | Si es `true`, permite que desde el externo se ejecute `remote destroy-cloud` |
| `allow_remote_admin` | `false` | Si es `true`, habilita remediación remota segura (`reload-config`, `set-local-bind`, `set-profile-option`, `restart-*`, `install/uninstall-service`, `forget-host-key`), siempre exigiendo `--yes` y dejando huella en `audit.log` |
| `remote_admin_allowlist` | Lista segura de 7 claves | Campos que pueden modificarse remotamente (`local_bind`, `remote_bind`, `health_url`, `tunnel_ports`, `check_interval_secs`, `max_failures`, `keepalive_jitter_secs`). Nunca permite cambiar `ssh_user`, llaves ni `token_env` |
| `audit_log` | `true` | Guarda todas las órdenes administrativas remotas en `state/audit.log` (`0600`) |
| `name` | `"local-agent"` | Nombre visible del equipo en `agent.json` y en la TUI |

---

## 3. Sección `[endpoints.<nombre>]` (en el equipo externo controlador)

Define cómo llegar desde tu laptop externa hasta el canal de control de cada equipo remoto (se acepta `[endpoints.<nombre>]` o el alias heredado `[remote_endpoints.<nombre>]`).

| Campo | Obligatorio | Por defecto | Qué hace |
| --- | --- | --- | --- |
| `vps_host` (alias `ssh_host`) | **Sí** | — | IP o dominio del VPS puente (o `"auto"`) |
| `vps_port` (alias `ssh_port`) | No | `22` | Puerto SSH del VPS (ej. `8080`) |
| `vps_user` (alias `ssh_user`) | No | `"root"` | Usuario SSH en el VPS |
| `identity_file` / `known_hosts_file` | No | `None` | Tu llave privada en la laptop (si se omite usa `ssh-agent`) |
| `control_port` | No | `9010` | Debe coincidir con el `control_port` configurado en el `[agent]` remoto |
| `token_env` | No | `"TETHER_AGENT_TOKEN"` | Nombre de la variable que contiene el mismo token compartido que tiene el agente remoto |

---

## 4. Sección `[diag]` (captura automática offline cuando falla la red)

| Campo | Por defecto | Qué hace |
| --- | --- | --- |
| `enabled` | `true` | Activa los snapshots automáticos en `state/diag/` |
| `on_fail` | `true` | Captura automáticamente en fallos al arrancar, al superar `max_failures` o al caer el canal de control |
| `max_snapshots` | `5` | Cuántos snapshots históricos conserva por perfil antes de rotar los más viejos |
| `interval_secs` | `60` | Tiempo mínimo entre snapshots mientras el fallo siga activo (`>= 10s`) |
| `include_system_info` | `true` | Incluye salida sanitizada de `ip`, rutas, DNS, `ethtool`, `nmcli`, `systemctl`/`schtasks` y últimas líneas de log |
| `max_snapshot_bytes` | `262144` | Tope de `256 KiB` por archivo para no llenar el disco nunca |

---

## 5. Sección `[cloud]` (opcional — solo si quieres que `tetherctl` cree/destruya VPS en Vultr)

| Campo | Por defecto | Qué hace |
| --- | --- | --- |
| `provider` | `"vultr"` | Proveedor cloud |
| `api_key_env` | `"TETHER_VULTR_API_KEY"` | Variable de entorno (o keyring `"tetherctl"`) con tu API key de Vultr |
| `default_region` / `default_plan` / `default_os` | `"mia"` / `"vc2-1c-1gb"` / `"ubuntu-24.04"` | Región, tamaño del VPS y sistema operativo por defecto |
| `ssh_key_path` | `"~/.ssh/id_ed25519.pub"` | Ruta a tu **llave pública** que Vultr instalará en `/root/.ssh/authorized_keys` del VPS |
| `hourly_rate_usd` | `None` | Tarifa manual por hora si prefieres fijarla (sino consulta a la API de planes de Vultr) |

---

## 6. Todas las variables de entorno `TETHER_*`

| Variable | Para qué sirve |
| --- | --- |
| `TETHER_CONFIG` | Ruta por defecto a `tether.toml` cuando no pasas `--config` |
| `TETHER_PROFILE` | Perfil por defecto cuando no pasas `--profile` |
| `TETHER_LOG` | Detalle de logs: `error`, `warn`, `info` (defecto), `debug`, `trace` |
| `TETHER_AGENT_TOKEN` | Secreto compartido para autenticar `agent` y `remote` (prioridad 1 sobre archivo y keyring) |
| `TETHER_AGENT_TOKEN_FILE` | Ruta a archivo con ACL estricta (`0600` Unix o `SYSTEM`/`Administrators` en Windows) conteniendo el token del agente (prioridad 2 si `TETHER_AGENT_TOKEN` no está definida; evita exponerlo en `systemctl cat`) |
| `TETHER_VULTR_API_KEY` | Token de Vultr API v2 (solo si usas comandos `cloud` / `session`) |
| `TETHER_OWNER` / `TETHER_PURPOSE` | Etiquetas opcionales enviadas al crear instancias Vultr (`owner:<v>`, `purpose:<v>`) |
| `TETHER_DUCKDNS_TOKEN` | Token para actualizar subdominios DuckDNS automáticamente |
| `TETHER_DATA_DIR` | Directorio raíz alternativo estándar para `state/` y `logs/` (usado por `setup --standard-paths`, p. ej. `/var/lib/<service-name>`) |
| `TETHER_LOG_DIR` | Carpeta alternativa explícita para `tetherctl.log` |
| `TETHER_STATE_DIR` | Carpeta legacy alternativa directa para estados `state/`, snapshots `diag/` y `audit.log` |

> **Nota sobre `setup --standard-paths` (`v0.5.2`):** cuando instalas con `--standard-paths` y el perfil no define explícitamente estos campos, `setup` aplica como defaults operativos `keepalive_jitter_secs = 15`, `check_interval_secs = 60` (la detección de caída HTTP tarda hasta 60s, pero el **watchdog TCP anti-zombi sigue corriendo cada 20s**) y `tunnel_ports = [443, 8080, 22]`. Si el perfil ya fijó alguno de esos campos en el `tether.toml` origen, se respeta tu valor.

---

**Anterior:** [← Capítulo 3: Guía de la TUI](03-guia-tui.md) | **Siguiente:** [Capítulo 5 — Referencia completa de comandos CLI →](05-referencia-comandos.md)
