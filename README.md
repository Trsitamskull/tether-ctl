# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust (`v0.5.7`) para administrar túneles SSH locales (`-L`) e inversos (`-R`) en infraestructura autorizada — con actualización segura desde GitHub Releases (`tetherctl update`), consola visual interactiva completa, registros estilo consola con auto-scroll inteligente, visor `diag` en español, instalación estándar FHS/hardening (`setup --standard-paths --service-name`), reparación local (`repair`/`rotate-log`), acceso de mantenimiento acotado (`maint`/JEA), modo `1 Interno -> N Externos` con aislamiento `--web-only`, fallback multi-puerto en `[agent]`, instaladores verificados y control remoto vía VPS.**

Funciona igual en **Linux (`x86_64`)** y **Windows (`x86_64`)** como **un único binario estático** sin Python, Node, Git Bash ni `ssh.exe` (lleva `russh` embebido).

> **ADVERTENCIA DE FACTURACIÓN CLOUD:** **apagar un servidor en Vultr NO detiene el cobro; únicamente destruir la instancia (`cloud destroy` / `cloud reap` o tecla `d`/`P`) detiene el cobro.**

---

## Instalación rápida en 1 línea (con verificación SHA-256)

### Linux (`x86_64`)
```bash
# Usuario actual (~/.local/bin):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh

# Global en el sistema (/usr/local/bin, recomendado para servicios systemd --system):
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system
```
También hay paquetes nativos **`.deb`** (Ubuntu/Debian) y **`.rpm`** (Fedora/RHEL) en [`Releases`](https://github.com/Trsitamskull/tether-ctl/releases/latest).

### Windows 10 / 11 (`x86_64`)
- **PowerShell (usuario):**
  ```powershell
  [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
  irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex
  ```
- **CMD (usuario):**
  ```bat
  powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
  ```
- **Git Bash:**
  ```bash
  MSYS_NO_PATHCONV=1 powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
  ```
*(Para instalación global Administrador en `C:\tetherctl\` con `-System`, método manual CMD, instalación offline USB o compilación, ver [Capítulo 2 — Instalación](docs/02-instalacion.md)).*

### Actualización segura en 1 comando (`tetherctl update` y `tetherctl remote update`)
Una vez instalado, puedes actualizar tanto tu equipo local como endpoints remotos ya desplegados usando únicamente Releases oficiales verificadas con SHA-256:
```bash
# 1. Local (Fedora / Ubuntu / Windows):
tetherctl update --check            # consulta si hay una versión más reciente en GitHub Releases
tetherctl update                    # descarga, verifica SHA-256, prueba `--version` y reemplaza con rollback automático
tetherctl update --from-dir /mnt/usb --yes   # actualización offline desde USB con SHA256SUMS.txt

# 2. Remoto por canal de control (endpoint Linux/Windows >= v0.5.7 con allow_remote_admin = true):
tetherctl remote --endpoint <nombre> update --check
tetherctl remote --endpoint <nombre> update --yes
```
*(En instalaciones globales `/usr/local/bin` o `C:\tetherctl`, en local usa `sudo tetherctl update` o PowerShell Administrador; en remoto también queda expuesto como respaldo vía usuario acotado `maint` o JEA `Invoke-TetherUpdate`.)*

### Setup ergonómico rápido (`v0.5.2`: endpoint estándar y controlador en pocos comandos)
- **Endpoint interno estándar FHS/ACL (Linux `sudo` o Windows PowerShell Admin):** instala siguiendo convenciones estándar (`/var/lib/<service-name>/` en Linux `0700`/`0600`, `C:\ProgramData\<service-name>\` en Windows), token en `agent.token` vía `TETHER_AGENT_TOKEN_FILE`, defaults operativos (`keepalive_jitter_secs=15`, `check_interval_secs=60`, `tunnel_ports=[443, 8080, 22]`) y nombre de unidad configurable:
  ```bash
  sudo tetherctl --config /tmp/tether.toml setup --standard-paths --service-name tetherctl-lab1 --token-file /tmp/token.txt --key-from ~/.ssh/id_ed25519 --system --yes
  ```
- **Endpoint interno clásico (`/etc/tetherctl` o `C:\tetherctl`):** si prefieres la disposición anterior sin `--standard-paths`:
  ```bash
  tetherctl --config /etc/tetherctl/tether.toml setup --token-file /tmp/token.txt --key-from ~/.ssh/id_ed25519 --system --yes
  ```
- **Controlador externo Admin (Fedora / Ubuntu / Windows):** genera `[endpoints.<e>]` + `[profiles.<e>-local]`, valida `remote status` y conecta. Añade `--install-service` si quieres dejar el salto local `-L` corriendo en segundo plano de forma persistente (sobrevive a cerrar terminal, suspensión y reinicio, sin necesidad de `tmux`):
  ```bash
  # Uso en primer plano (se cierra al cerrar la terminal):
  tetherctl setup-controller --endpoint sede-a --vps <VPS_IP>:8080 --identity ~/.ssh/id_ed25519 --remote-bind 127.0.0.1:9000
  tetherctl attach --profile sede-a-local --wait

  # O persistente en un paso (sobrevive a cerrar terminal, suspensión y reinicio):
  tetherctl setup-controller --endpoint sede-a --vps <VPS_IP>:8080 --identity ~/.ssh/id_ed25519 --remote-bind 127.0.0.1:9000 --install-service
  ```
- **Múltiples invitados externos solo-web (Windows / Linux sin control remoto):** un único endpoint interno soporta conexiones concurrentes desde varios PCs externos. Añade `--web-only` para no entregar `TETHER_AGENT_TOKEN` y restringir su llave en el VPS a `permitopen="127.0.0.1:9000"` (también puedes combinar `--web-only --install-service`):
  ```bash
  tetherctl setup-controller --endpoint sede-a --vps <VPS_IP>:8080 --identity ~/.ssh/id_guest --web-only --install-service
  ```

---

## Estándares de instalación y hardening (`setup --standard-paths`)

Cuando un laboratorio autorizado exige seguir convenciones estándar del sistema operativo (FHS en Linux, `ProgramData` en Windows, credenciales en archivos con ACL estricta en lugar de variables de entorno globales y menor frecuencia de sondas HTTP), usa `setup --standard-paths`:

```bash
sudo tetherctl --config ./tether.toml setup \
  --standard-paths \
  --service-name tetherctl-lab1 \
  --token-file /tmp/agent.token.src \
  --key-from ~/.ssh/id_ed25519 \
  --system --yes
```

- **Rutas Linux (`--system`):**
  - Servicio systemd configurable en `/etc/systemd/system/<service-name>.service` (default: `tetherctl-agent.service`; las instalaciones de paquete `.deb`/`.rpm` emplean `/usr/lib/systemd/system/`). Puedes distinguir varios despliegues usando `--service-name tetherctl-lab1`, `tetherctl-lab2`, etc. (`[a-zA-Z0-9:_.-]+`, sin espacios ni `/`).
  - Directorio de datos en `/var/lib/<service-name>/` (`0700`): `tether.toml` (`0600`), `keys/id_ed25519` (`0600`), `known_hosts` (`0644`), `agent.token` (`0600`), `state/` (`0700`) y `logs/` (`0700`).
  - El drop-in `override.conf` (`0600`) define `TETHER_CONFIG`, `TETHER_DATA_DIR` y **`TETHER_AGENT_TOKEN_FILE=/var/lib/<service-name>/agent.token`** (el secreto nunca aparece en `systemctl cat` ni en `tether.toml`).
- **Rutas Windows (`--system`):** directorio `C:\ProgramData\<service-name>\` con `agent.token` y `tether.toml` protegidos por ACL (`SYSTEM:(F)`, `Administrators:(F)`), variables de ámbito `Machine` (`TETHER_CONFIG`, `TETHER_DATA_DIR`, `TETHER_AGENT_TOKEN_FILE`) y tarea programada `<service-name>`.
- **Protección contra sobrescritura e idempotencia:** reejecutar `setup --standard-paths` sobre una instalación propia es idempotente; si la carpeta destino contiene archivos previos ajenos sin marcador de gestión, `setup` rechaza sobrescribirlos salvo que añadas `--force`.
- **Defaults operativos aplicados solo si el perfil no los sobreescribe:**
  - `keepalive_jitter_secs = 15`: varía el intervalo `ServerAliveInterval` evitando un patrón constante de paquetes.
  - `check_interval_secs = 60`: reduce en ~66% el volumen de sondas HTTP respecto a 20s (nota: la detección de caída del portal web tarda hasta 60s, mientras que el **watchdog TCP anti-zombi sigue ejecutándose cada 20s** independientemente).
  - `tunnel_ports = [443, 8080, 22]`: prioriza el puerto `443` outbound por compatibilidad habitual en firewalls corporativos manteniendo fallback a `8080` y `22`.
- **Validación pre-despliegue en Linux:** ejecuta `sudo scripts/validate_deployment.sh --service-name tetherctl-lab1` (soporta `--json`) para comprobar los 12 puntos del checklist antes de enviar el equipo.

### Qué cambia y qué NO cambia (limitaciones honestas)

| Aspecto | ¿Cambia con `--standard-paths`? | Explicación técnica honesta |
| --- | --- | --- |
| Rutas FHS, ACLs `0600` y nombre de unidad/tarea | **Sí** | Separa datos, llaves, estado y logs bajo `/var/lib/<service-name>/` (o `C:\ProgramData\<service-name>\`), evitando mezclar archivos en `$HOME` o `/etc/tetherctl/`. |
| Exposición del token en `systemctl cat` / entorno | **Sí** | Pasa `TETHER_AGENT_TOKEN_FILE` apuntando a un archivo `0600`; precedencia en runtime: `TETHER_AGENT_TOKEN` > `TETHER_AGENT_TOKEN_FILE` > keyring. `doctor` valida los permisos de `agent.token`. |
| Frecuencia HTTP y jitter de keepalive | **Sí** | Baja ruido HTTP (`60s`) y añade jitter (`15s`) si no estaban fijados; el watchdog TCP permanece en `20s`. |
| **Protocolo en el cable (SSH `russh`)** | **NO** | **El tráfico sigue siendo SSH.** Cualquier firewall o DPI con inspección de aplicación clasifica el flujo como SSH aunque use el puerto `443`. `--standard-paths` es higiene/convención de instalación, **no ofuscación de protocolo**. |
| **Inventario, NAC/802.1X, EDR y cuenta web** | **NO** | Un equipo nuevo en la red sigue requiriendo puerto habilitado/802.1X/NAC según la política de TI, el EDR registra procesos y las credenciales del portal objetivo deben ser legítimas y autorizadas. |

> **Advertencia y trabajo futuro:** `--standard-paths` ordena y endurece la instalación conforme a estándares del SO; no convierte al endpoint en invisible ni elude controles corporativos. Capacidades fuera de alcance en `v0.5.6`: capa de transporte TLS/WebSocket (`stunnel`/`wstunnel`), renombrado del binario compilado en `Cargo.toml`, y `auto_disconnect_minutes`.

---

## Acceso de mantenimiento acotado a la conexión (principio de mínimo privilegio)

Cuando un equipo remoto del laboratorio (como Linux Mint en sede remota o Windows en campo) sufre un problema local que impide levantar el túnel o el canal de control (por ejemplo un `lockfile` huérfano, `state/<perfil>.json` corrupto, `known_hosts` desactualizado o disco lleno de logs), **no necesitas darle acceso `root` completo ni abrir shell en JSON-RPC**.

El patrón sigue la filosofía **"Just enough administration para reparar la conexión"**: `tetherctl` continúa siendo exclusivamente `-N` sin shell ni exec en RPC, y el mantenimiento del equipo queda aislado por el sistema operativo:

### 1. En Linux Mint (`scripts/setup_maint_ssh.sh` + `tetherctl-edit-config`)
```bash
sudo bash scripts/setup_maint_ssh.sh \
  --service-name tetherctl-lab1 \
  --authorized-key /tmp/maint_admin.pub
```
- Crea un usuario sin contraseña **`maint`** (fuera de `sudo`/`wheel`), endurecido en `sshd` (`PasswordAuthentication no`, `AllowTcpForwarding no`, `X11Forwarding no`, `PermitTunnel no`).
- Instala **`/etc/sudoers.d/tether-maint`** (`0440`, validado con `visudo -c`) con reglas explícitamente acotadas por ruta exacta de `${DATA_DIR}` y `/run/tetherctl/`, comentadas una por una.
- Instala el wrapper **`/usr/local/bin/tetherctl-edit-config`** que baja privilegios durante la edición (`nano --restricted` sin escape a shell), crea `.bak` y **valida automáticamente con `tetherctl doctor --skip-network --json`** antes de aceptar el cambio.
- Para desinstalar dejando el sistema limpio: `sudo bash scripts/setup_maint_ssh.sh --uninstall --remove-user`.

| Qué SÍ permite a `maint` | Qué EXCLUYE explícitamente |
| --- | --- |
| `systemctl status/is-active/restart/stop/start <svc>.service` y `journalctl -u <svc>.service` | `sudo bash`, `sudo su`, `sudo -i`, shell `root` libre |
| `ip`, `ss -tlnp`, `nmcli device status`, `tetherctl doctor/status/diag/repair/rotate-log` | `ls`/`cat`/`grep`/`tail` sobre `/home/*`, `/root/*` o `/etc/passwd` |
| `ls -la`, `stat`, `du -sh` solo sobre `state/`, `state/diag/`, `logs/`, `keys/`, `/run/tetherctl/` y archivos fijos (`tether.toml`, `known_hosts`, `agent.token`, `agent.json`, `tetherctl.log`, `audit.log`) | Editores directos (`nano`, `vim`, `vi`, `visudo`) que permiten `:!sh` |
| `mv` solo de `known_hosts` y `state/agent.json` a `.bak` (y `tetherctl repair --yes` para `*.json`/`*.lock` por perfil) | `rm -rf` sobre directorios completos (ej. `rm -rf /var/lib/*/state/`) |
| `rm -f` solo de `known_hosts(.bak)`, `state/agent.json.bak` y `tetherctl.log.1..3` (sin wildcards `*`, compatible con `sudo` y `sudo-rs`) | `apt`, `dnf`, `pip`, `systemctl edit`, `daemon-reload`, `ssh`/`scp` |
| Edición validada solo de `tether.toml` y `override.conf` vía `sudo tetherctl-edit-config` | Modificar directivas `ExecStart=` / `User=` en `override.conf` |

#### Casos de uso concretos (recuperación paso a paso)
1. **Cambió la huella SSH del VPS tras recrearlo (`known_hosts`):**
   ```bash
   sudo mv /var/lib/tetherctl-lab1/known_hosts /var/lib/tetherctl-lab1/known_hosts.bak
   # o bien usando el comando nativo:
   sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml repair --reset-known-hosts --yes
   sudo systemctl restart tetherctl-lab1.service
   ```
2. **Un `lockfile` huérfano impide arrancar tras un corte de energía:**
   ```bash
   sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml repair --yes
   sudo systemctl restart tetherctl-lab1.service
   ```
3. **El estado JSON quedó corrupto:**
   ```bash
   sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml repair --yes
   # o si falló agent.json:
   sudo mv /var/lib/tetherctl-lab1/state/agent.json /var/lib/tetherctl-lab1/state/agent.json.bak
   sudo systemctl restart tetherctl-lab1.service
   ```
4. **Los logs crecieron más de lo previsto:**
   ```bash
   sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml rotate-log
   sudo rm -f /var/lib/tetherctl-lab1/logs/tetherctl.log.1 /var/lib/tetherctl-lab1/logs/tetherctl.log.2 /var/lib/tetherctl-lab1/logs/tetherctl.log.3
   ```
5. **Necesitas cambiar `local_bind` o `health_url` sin riesgo de romper `tether.toml`:**
   ```bash
   sudo tetherctl-edit-config /var/lib/tetherctl-lab1/tether.toml
   sudo systemctl restart tetherctl-lab1.service
   ```

### 2. En Windows (`tetherctl remote` + JEA `scripts/setup_maint_jea.ps1`)
- **Vía principal:** usar los verbos nativos sin shell de `tetherctl` (`remote doctor`, `remote diag`, `remote network`, `remote probe-target`, `remote logs`, `remote set-local-bind`, `remote forget-host-key`, `remote restart-profile`), que funcionan de forma nativa sobre el canal `:9010`.
- **Fallback para archivos locales acotados (JEA — Just Enough Administration):** Windows no tiene `sudo`; `scripts/setup_maint_jea.ps1` registra una sesión PowerShell en modo **`ConstrainedLanguage`** (`RunAsVirtualAccount`) para la cuenta local `maint` con solo 8 cmdlets acotados a `C:\ProgramData\<service-name>\` (`Get-TetherStateFiles`, `Get-TetherLogTail`, `Backup-TetherFile`, `Remove-TetherTempFile` sin `-Recurse`, `Invoke-TetherRepair`, `Invoke-TetherRotateLog`, `Get-TetherServiceStatus`, `Restart-TetherServiceTask`). Ver [Capítulo 6](docs/06-runbooks-escenarios.md) y [Capítulo 7](docs/07-cloud-costos-y-seguridad.md).

### 3. Comandos nuevos (`v0.5.6`) y propuestas técnicas para `v0.6.0`
- **Ya implementados en `v0.5.6`:**
  - `tetherctl repair [--profile <p>] [--reset-known-hosts] [--dry-run] [--yes] [--json]`: reparación local en 1 paso (elimina `.lock` de PIDs muertos, respalda `.json` corruptos a `.json.bak`, corrige inconsistencias entre `state/<p>.json` y `state/agent.json`, y opcionalmente resetea `known_hosts` con `.bak`).
  - `tetherctl rotate-log [--json]`: fuerza rotación inmediata de `logs/tetherctl.log` con permisos `0600`.
- **Propuestas documentadas para `v0.6.0` (sobre el canal RPC de `tetherctl`, sin shell):**
  - Verbos RPC acotados exclusivamente a `resolve_base_data_dir()`: `remote files-ls`, `remote file-show`, `remote file-backup`, `remote file-restore` y `remote file-delete` (solo `.bak` y `.lock` huérfanos).
  - Verbos RPC `remote repair` y `remote rotate-log` para ejecutar la reparación de estado/logs desde la TUI con doble confirmación y registro en `audit.log`.
  - Indicador visual de *drift* en el panel **`Estado del Enlace y VPS`** cuando `state/<perfil>.json` y `state/agent.json` difieran.

---

## Así se ve la TUI (`tetherctl`)

Ejecuta `tetherctl` sin argumentos. Si todavía no existe `tether.toml`, abre automáticamente un asistente guiado para crear tu primer perfil sin editar archivos a mano:

```text
╭──────────────────────────────────────────────────────────────────╮╭────────────────────────────────────╮
│ tetherctl v0.5.6  Perfil: lab-http · 2026-12-18 14:20:08 UTC     ││ Controlador · 1/1 OK · 2s          │
│                   · VPS: <VPS_IP>:8080 (pers.) · Salud:  OK 200  ││ (o ⠋ Conectando attach... / Toast) │
╰──────────────────────────────────────────────────────────────────╯╰────────────────────────────────────╯
╭─ ▶ Perfiles ───────────────────╮╭─ Estado del Enlace y VPS ────────────────────────────────────────────╮
│ [RUN] lab-http (Local·Pers)    ││ Ruta: [Tu PC 127.0.0.1:8080] ──► [VPS <VPS_IP>:8080] ──► [Remoto: OK]│
│ [RUN] lab-eth  (Inv·Pers)      ││ Estado: Enlace operativo: destino web accesible (HTTP 200, 24 ms).   │
│                                ││ Web: http://127.0.0.1:8080/login.php  ·  VPS manual (persistente)    │
│                                ││ Acciones: [h] Probar web · [D] Doctor · [g] Diag · [e] Editar · [c]  │
├────────────────────────────────┤╰──────────────────────────────────────────────────────────────────────╯
├─ Endpoints ────────────────────┤╭─ Túneles SSH ────────────────────────────────────────────────────────╮
│ [LOCAL] Este equipo            ││ PERFIL   MODO  LOCAL           REMOTO          SSH  PID   ESTADO     │
│ [OK] sede-remota · 200 · 18h   ││ lab-http local 127.0.0.1:8080  127.0.0.1:9000  8080 18422 activo     │
│                                ││ lab-eth  rev   <TARGET_IP>:80  127.0.0.1:9000  8080 18510 activo     │
│                                │╰──────────────────────────────────────────────────────────────────────╯
│                                │╭─ Latencia HTTP (60 checks · actual: 24ms · mín 18 · prom 26 · máx 83) ╮
│                                ││ ▂▃▂▄▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃ │
╰────────────────────────────────╯╰──────────────────────────────────────────────────────────────────────╯
╭─ Registros [Consola ↓ · Auto-scroll · UTC · Nivel: TODOS] ─────────────────────────────────────────────╮
│   [14:19:58] INF Sesión SSH autenticada con VPS <VPS_IP>:8080 (modo local)                             │
│ ▶ [14:20:02] INF Túnel local listo: tu PC 127.0.0.1:8080 -> VPS 127.0.0.1:9000                         │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 LOCAL  [Tab] Panel · [:] Comandos · [j/k] Nav · [a] Attach · [h] Probar web · [D] Doctor · [?] Ayuda · [q] Salir
```
*(Si el perfil usa Vultr Cloud gestionado, la tarjeta superior derecha cambia automáticamente a **Instancia Cloud / Costo y TTL** con barra `Gauge` amarilla al 75% y roja al 90%.)*

Desde la TUI puedes: iniciar/parar túneles (`s`/`x`), lanzar `attach` (`a`), hacer `doctor` local o remoto (`D`), abrir el visor **`diag` de 4 pestañas** y exportar al USB (`g` → `e`), remediar configuraciones del endpoint remoto (`E`), previsualizar/instalar servicios del SO (`I`), generar reportes Markdown/JSON (`R` → `w`), o abrir cualquier comando con **`:`** / **`Ctrl+P`**.

---

## Documentación completa por capítulos (personas y agentes de IA)

Organizamos toda la guía en 9 capítulos progresivos: si estás empezando lee del 1 al 3; si necesitas operar un escenario específico ve directo al 6.

| Capítulo | Para quién / qué explica | Enlace |
| --- | --- | --- |
| **1. Conceptos básicos** | **Empieza aquí si eres nuevo:** túnel `-L` vs `-R`, VPS, llaves SSH, `agent`, `diag` y glosario sencillo | [`docs/01-conceptos-basicos.md`](docs/01-conceptos-basicos.md) |
| **2. Instalación** | Instaladores de 1 línea (`install.sh` / `install.ps1`), paquetes `.deb`/`.rpm`, instalación USB offline, Windows `icacls`/Defender y compilar | [`docs/02-instalacion.md`](docs/02-instalacion.md) |
| **3. Guía visual de la TUI** | Explicación panel por panel, atajos, Paleta `:`, `attach`, visor `diag` por pestañas, remediación `E` y gestor de servicios `I` | [`docs/03-guia-tui.md`](docs/03-guia-tui.md) |
| **4. Configurar `tether.toml`** | Qué significa cada campo de `[profiles]`, `[agent]`, `[endpoints]`, `[diag]`, `[cloud]` y variables `TETHER_*` | [`docs/04-configuracion-tether-toml.md`](docs/04-configuracion-tether-toml.md) |
| **5. Referencia de comandos CLI** | Diccionario uno por uno de `init`, `up`, `attach`, `doctor`, `diag`, `remote *`, `cloud *`, `session *`, `report` e `install-service` | [`docs/05-referencia-comandos.md`](docs/05-referencia-comandos.md) |
| **6. Runbooks paso a paso** | **Los 4 combos Linux/Windows + Runbook completo de Endpoint Linux preconfigurado en sede remota (`PRU-005`)** + salvavidas USB + Apéndice | [`docs/06-runbooks-escenarios.md`](docs/06-runbooks-escenarios.md) |
| **7. Cloud, costos y seguridad** | Vultr API, modos efímero/persistente, `max_cost_usd`, `audit.log`, `permitlisten` y por qué la herramienta es segura | [`docs/07-cloud-costos-y-seguridad.md`](docs/07-cloud-costos-y-seguridad.md) |
| **8. Troubleshooting y FAQ** | *"Si te sale este error, significa esto y se arregla así"* + preguntas frecuentes de principiantes | [`docs/08-troubleshooting-y-faq.md`](docs/08-troubleshooting-y-faq.md) |
| **9. Guía para Agentes de IA** | **Manual autocontenido para agentes:** instalación, esquemas TOML/CLI/RPC/disco, todos los playbooks de laboratorio (`PRU-005`, combos OS), salvavidas y TUI | [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md) |
| **Reglas y Memoria para Agentes** | Reglas obligatorias al modificar código/docs y memoria persistente del proyecto | [`AGENTS.md`](AGENTS.md) · [`MEMORY.md`](MEMORY.md) |

---

## Estructura del repositorio

```text
tether-ctl/
├── .github/workflows/release.yml   # CI (Ubuntu/Windows, Clippy, tests, .deb/.rpm/.tar.gz/.zip + pruebas de instaladores)
├── scripts/
│   ├── install.sh                  # Instalador verificado SHA-256 para Linux x86_64
│   ├── install.ps1                 # Instalador verificado SHA-256 para Windows x86_64 (PowerShell)
│   ├── setup_maint_ssh.sh          # Configura usuario maint acotado + /etc/sudoers.d/tether-maint (Linux)
│   ├── tetherctl-edit-config.sh    # Wrapper restringido que valida tether.toml con doctor antes de guardar
│   ├── setup_maint_jea.ps1         # Endpoint PowerShell JEA ConstrainedLanguage para mantenimiento (Windows)
│   └── validate_deployment.sh      # Checklist pre-despliegue de 12 puntos (--standard-paths, Linux)
├── docs/                           # Manual por capítulos (01–09) para humanos y agentes de IA
├── src/                            # Código fuente Rust (cli, config, ssh, supervisor, agent, remote, rpc, diag, setup, cloud, health, report, service, tui)
├── tether.toml.example             # Plantilla comentada ([cloud], [agent], [diag], [endpoints], [profiles])
├── AGENTS.md                       # Instrucciones y checklist obligatorio para agentes de IA
├── MEMORY.md                       # Memoria persistente de arquitectura, decisiones y pitfalls CI
├── CHANGELOG.md                    # Historial de versiones (v0.1.0 – v0.5.6)
├── LICENSE                         # Licencia MIT
└── Cargo.toml                      # Crate binario tetherctl v0.5.6 (edición Rust 2024)
```

Distribuido bajo licencia **[MIT](LICENSE)**.
