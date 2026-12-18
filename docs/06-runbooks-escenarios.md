# Capítulo 6 — Runbooks operativos por escenario (Linux / Windows y Sede Remota)

Este capítulo contiene las guías operativas completas paso a paso para **todos los escenarios autorizados de laboratorio**:
1. **[Parte 1 — Las 4 combinaciones de sistemas operativos](#parte-1--runbooks-operativos-por-combinación-de-sistemas-operativos-linux--windows)** (Linux → Linux, Windows → Linux, Windows → Windows, Linux → Windows), preparación del VPS, tabla de equivalencia OpenSSH ↔ `tetherctl` y flujo en **TUI** + **CLI**.
2. **[Parte 2 — Runbook: Endpoint Linux preconfigurado en sede remota por Ethernet (acceso persistente y control remoto)](#parte-2--runbook-endpoint-linux-preconfigurado-en-sede-remota-por-ethernet-acceso-persistente-y-control-remoto)** (`PRU-005`), con secciones **A–G**, captura automática offline (`diag`), árbol de decisión de 3 niveles, remediación remota segura, salvavidas offline USB (checklist de 5 minutos) y troubleshooting específico de sede remota.
3. **[Apéndice — Ejemplo del laboratorio (`PRU-005`, datos reales de referencia)](#apéndice-ejemplo-del-laboratorio-pru-005-datos-reales-de-referencia)** (valores concretos para sustituir por los de tu entorno).

> **Sobre los marcadores:** en todo el flujo principal verás marcadores como `<VPS_IP>`, `<SSH_PORT>`, `<CONTROL_PORT>`, `<REMOTE_BIND_PORT>`, `<LOCAL_BIND_PORT>`, `<INTERNAL_TARGET_IP>`, `<INTERNAL_TARGET_PORT>`, `<INTERNAL_HOSTNAME>` y `<TOKEN>`. Los valores concretos del entorno de pruebas están reunidos únicamente en el **Apéndice final**.

---

## Parte 1 — Runbooks operativos por combinación de sistemas operativos (Linux & Windows)

```text
  [Endpoint Interno]                              [VPS Relay]                           [Controlador Externo]
  Windows o Linux                                 127.0.0.1:<CONTROL_PORT>               Linux (Fedora/Ubuntu) o Win11
        │                                         127.0.0.1:<REMOTE_BIND_PORT>                 │
        ├── SSH -R (agent: JSON-RPC :9010) ─────► sshd :<SSH_PORT> (y :22) ◄──── SSH -L ─────────┤ tetherctl remote / TUI
        └── SSH -R (túnel reverse -> target) ───►                               ◄──── SSH -L ────┤ tetherctl attach / TUI (a)
```

### Semántica explícita de `mode = "reverse"` vs `mode = "local"`
- **En `mode = "reverse"` (lado interno):**
  - `local_bind` = **destino TCP alcanzable desde el equipo interno** hacia donde el túnel reenvía las conexiones (por ejemplo `<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>` o `<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>`, **no necesariamente `127.0.0.1`**).
  - `remote_bind` = socket loopback en el VPS (`127.0.0.1:<REMOTE_BIND_PORT>`).
  - Equivale a `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT> root@<VPS_IP>`.
- **En `mode = "local"` (lado externo):**
  - `local_bind` = puerto local en tu estación externa (`127.0.0.1:<LOCAL_BIND_PORT>`).
  - `remote_bind` = socket loopback del VPS que empuja el interno (`127.0.0.1:<REMOTE_BIND_PORT>`).
  - Equivale a `ssh -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> root@<VPS_IP>`.

---

### Preparación del VPS (una sola vez, si no se crea con `cloud create`)

#### Opción 1: VPS ya existente creado manualmente
Ejecuta una sola vez como `root` en el VPS (Ubuntu 24.04/26.04 o Debian):

```bash
cat <<'EOF' > /etc/ssh/sshd_config.d/99-tether.conf
Port 22
Port 443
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

sshd -t
sshd -T | grep -iE 'clientalive|tcpkeepalive|allowtcpforwarding'
ufw allow <SSH_PORT>/tcp
ufw allow 443/tcp
ufw reload
systemctl restart ssh || systemctl restart sshd
ss -tlnp | grep sshd
```

> **CRÍTICO (cambios Ethernet ↔ Wi-Fi / cortes sin cierre limpio):** `ClientAliveInterval 15` y `ClientAliveCountMax 3` son **obligatorios** en el VPS. Si el VPS queda con `clientaliveinterval 0` (valor por defecto en muchas imágenes Linux), cuando el endpoint pasa de Ethernet a Wi-Fi la sesión SSH vieja queda colgada (*zombi*) reteniendo `127.0.0.1:<REMOTE_BIND_PORT>` y `127.0.0.1:<CONTROL_PORT>`, y bloquea las reconexiones nuevas aunque el equipo vuelva a tener red. Con `ClientAliveInterval 15` + `ClientAliveCountMax 3`, `sshd` libera la sesión muerta en **≤45 segundos** automáticamente.

> **Si el VPS fue creado a mano en el panel web:** `tetherctl cloud` no conoce instancias creadas fuera de su flujo. Al finalizar puedes **(a)** destruirlo desde el panel web del proveedor o **(b)** adoptarlo por CLI con `tetherctl cloud adopt --profile <perfil> --instance-id <INSTANCE_ID>` y luego destruirlo con `tetherctl cloud destroy --profile <perfil> --yes --force`.

#### Opción 2: VPS aprovisionado automáticamente con `tetherctl cloud create`
Desde **`v0.3.1+`**, `cloud create` configura `cloud-init` automáticamente deshabilitando `ssh.socket`, abriendo `tunnel_ports` en `sshd`/`ufw`, y restringiendo `/root/.ssh/authorized_keys` con `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` para **`tunnel_ports`**, **`remote_bind`** y **`control_port`** (ej. `9010`).

---

> **Vía rápida (`v0.5.0`, 3 comandos en interno + 2 en externo):** si ya tienes `tether.toml` y tu llave privada, puedes sustituir los pasos manuales de carpetas, `icacls`/`chmod`, `Add-MpPreference`, variables de entorno, `doctor --skip-network` e `install-service` por un solo comando `tetherctl --config <RUTA> setup --token-file <ARCHIVO> --key-from <LLAVE> --system --yes` seguido de `tetherctl up --profile <PERFIL> --system --yes`, y en el equipo externo usar `tetherctl setup-controller --endpoint <NOMBRE> --vps <VPS_IP>:<SSH_PORT> --identity <LLAVE>` + `tetherctl attach --profile <NOMBRE>-local --wait`. Abajo se detalla también el procedimiento paso a paso completo.

---

### Runbook 1 — Endpoint interno Linux → Controlador externo Linux

#### Paso 1 (Interno Linux)
1. Instala `tetherctl` con el instalador oficial ([Capítulo 2](02-instalacion.md)):
   ```bash
   curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system
   ```
2. Genera llave Ed25519 **sin passphrase** e instálala en el VPS:
   ```bash
   sudo mkdir -p /etc/tetherctl/keys
   sudo ssh-keygen -t ed25519 -N "" -f /etc/tetherctl/keys/id_ed25519
   sudo chmod 600 /etc/tetherctl/keys/id_ed25519
   sudo ssh-keyscan -p <SSH_PORT> -H <VPS_IP> | sudo tee -a /etc/tetherctl/known_hosts
   # Copia /etc/tetherctl/keys/id_ed25519.pub en /root/.ssh/authorized_keys del VPS.
   ```
3. Crea `/etc/tetherctl/tether.toml`:
   ```toml
   [agent]
   listen = "127.0.0.1:<CONTROL_PORT>"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "/etc/tetherctl/keys/id_ed25519"
   known_hosts_file = "/etc/tetherctl/known_hosts"
   profiles = ["target-rev"]
   allow_remote_destroy = false
   allow_remote_admin = true
   audit_log = true
   name = "endpoint-linux"

   [profiles.target-rev]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   tunnel_ports = [8080, 443, 22]
   ssh_user = "root"
   identity_file = "/etc/tetherctl/keys/id_ed25519"
   known_hosts_file = "/etc/tetherctl/known_hosts"
   local_bind = "<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   keepalive_jitter_secs = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   ```
4. Exporta el token, valida con `doctor` e instala **solo el servicio del agente** (`--agent`) —o deja que **`setup`** haga pasos 2–4 en un comando— porque `tetherctl agent` ya arranca y supervisa automáticamente todos los perfiles listados en `[agent].profiles` (también desde la TUI con **`I`**):
   ```bash
   # Vía ergonómica en un paso (v0.5.0):
   printf '%s' '<TOKEN>' > /tmp/tether_tok.txt && chmod 600 /tmp/tether_tok.txt
   sudo tetherctl --config /etc/tetherctl/tether.toml setup --token-file /tmp/tether_tok.txt --system --yes
   rm -f /tmp/tether_tok.txt

   # O paso a paso:
   export TETHER_AGENT_TOKEN="<TOKEN>"
   sudo tetherctl --config /etc/tetherctl/tether.toml doctor --profile target-rev
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system --yes
   # Nota: NO ejecutes también `install-service --profile target-rev` mientras `target-rev`
   # esté en `[agent].profiles` (evita doble supervisor compitiendo por el mismo puerto).

   sudo systemctl edit tetherctl-agent.service
   # [Service]
   # Environment="TETHER_AGENT_TOKEN=<TOKEN>"
   sudo chmod 600 /etc/systemd/system/tetherctl-agent.service.d/override.conf
   sudo systemctl daemon-reload && sudo systemctl restart tetherctl-agent
   ```

#### Paso 2 (Externo Linux)
1. Configura `tether.toml` en tu equipo externo:
   ```toml
   [endpoints.endpoint-linux]
   vps_host = "<VPS_IP>"
   vps_port = <SSH_PORT>
   vps_user = "root"
   identity_file = "~/.ssh/id_ed25519"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"

   [profiles.salto-local]
   mode = "local"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "~/.ssh/id_ed25519"
   local_bind = "127.0.0.1:<LOCAL_BIND_PORT>"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   remote_agent = "endpoint-linux"
   ```
2. Exporta `TETHER_AGENT_TOKEN` y opera desde la **TUI** o por **CLI**:
   - **Desde la TUI:** ejecuta `tetherctl --config tether.toml` → `Tab` a `Endpoints` → elige `endpoint-linux` → **`D`** (doctor remoto) → **`s`** (start) → `Tab` a `Perfiles` → elige `salto-local` → **`a`** (`attach`) → **`h`** (health) → **`R`** (`w` guardar reporte).
   - **Por CLI (uso puntual en primer plano):**
     ```bash
     export TETHER_AGENT_TOKEN="<TOKEN>"
     tetherctl doctor --profile salto-local
     tetherctl remote --endpoint endpoint-linux status --json
     tetherctl attach --profile salto-local --wait --timeout 120
     curl -i "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
     tetherctl report --profile salto-local --pru-id PRU-001 --out report.md --json out.json
     ```

   > **Persistencia del salto local (`-L`) en el controlador (cierre de terminal, suspensión y reinicio):**
   > Recuerda que hay **dos procesos separados**: (1) en el equipo interno corre `TetherCtl-Agent` / `tetherctl-agent.service` (nunca depende de ninguna terminal), y (2) en tu equipo externo el comando `attach` corre en primer plano dentro de tu terminal: si cierras la terminal en tu PC, se cierra `127.0.0.1:<LOCAL_BIND_PORT>` aunque el `-R` del interno siga vivo en el VPS.
   > Para olvidarte de `tmux`/`nohup` y lograr que el salto `-L` en tu controlador **sobreviva a cerrar cualquier terminal, reconecte automáticamente tras suspender/despertar el equipo** (vía watchdog TCP cada 20s + detección de salto de reloj + backoff exponencial) **y vuelva solo tras reiniciar**:
   > ```bash
   > # Opción A: al configurar el controlador por primera vez:
   > tetherctl --config ~/ctrl/tether.toml setup-controller --endpoint endpoint-linux --vps <VPS_IP>:<SSH_PORT> --identity ~/.ssh/id_ed25519 --install-service
   >
   > # Opción B: sobre un tether.toml ya creado (Linux systemd --user con auto-linger, o Task Scheduler en Windows):
   > tetherctl --config ~/ctrl/tether.toml install-service --profile salto-local --yes
   > # Verificar en Linux / Windows:
   > systemctl --user is-active tetherctl-salto-local.service
   > ```
   > Para desmontarlo al terminar la prueba: `tetherctl --config ~/ctrl/tether.toml uninstall-service --profile salto-local`.

---

### Runbook 2 — Endpoint interno Windows → Controlador externo Linux

#### Paso 1 (Interno Windows — PowerShell como Administrador)
`tetherctl.exe` usa `russh` embebido: **no requiere `ssh.exe`, WSL ni Git Bash**.
1. Instala en `C:\tetherctl\` y desbloquea descarga / exclusión Defender:
   ```powershell
   $script = Join-Path $env:TEMP "install-tetherctl.ps1"
   Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile $script
   & $script -System
   Add-MpPreference -ExclusionPath "C:\tetherctl"
   New-Item -ItemType Directory -Force -Path "C:\tetherctl\keys" | Out-Null
   ```
2. Genera llave sin passphrase en ruta absoluta (evita `~` en servicios `S4U`) y restringe su ACL:
   ```powershell
   ssh-keygen -t ed25519 -N '""' -f "C:\tetherctl\keys\id_ed25519"
   icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"
   # Copia C:\tetherctl\keys\id_ed25519.pub a /root/.ssh/authorized_keys del VPS.
   ```
3. Crea `C:\tetherctl\tether.toml` usando rutas absolutas (`C:\\tetherctl\\keys\\id_ed25519` y `C:\\tetherctl\\known_hosts`) idéntico en lógica al Runbook 1.
4. Fija variables de máquina e instala **solo la tarea programada `S4U` del agente** (con **`setup`** en 1 comando o paso a paso; también previsualizable en la TUI con **`I`**):
   ```powershell
   # Vía ergonómica en un paso (v0.5.0: crea dirs, copia llave con icacls, persiste env Machine, Defender, doctor e install-service --agent):
   C:\tetherctl\tetherctl.exe --config C:\tetherctl\tether.toml setup --token "<TOKEN>" --key-from "$env:USERPROFILE\Downloads\id_ed25519" --system --yes
   C:\tetherctl\tetherctl.exe up --profile target-rev --system --yes

   # O paso a paso:
   setx /M TETHER_AGENT_TOKEN "<TOKEN>"
   setx /M TETHER_CONFIG "C:\tetherctl\tether.toml"
   $env:TETHER_AGENT_TOKEN = "<TOKEN>"
   $env:TETHER_CONFIG = "C:\tetherctl\tether.toml"

   C:\tetherctl\tetherctl.exe doctor --profile target-rev
   C:\tetherctl\tetherctl.exe install-service --agent --system --yes
   # Usa `install-service --profile target-rev --system` únicamente si NO usas `--agent`
   # o si quitaste `target-rev` de `[agent].profiles`.
   ```

#### Paso 2 (Externo Linux)
Exactamente igual al Paso 2 del Runbook 1 (tanto en TUI con `a`/`D`/`g`/`E` como por CLI).

---

### Runbook 3 — Endpoint interno Windows → Controlador externo Windows

- **Interno Windows:** igual al Paso 1 del Runbook 2.
- **Externo Windows (Windows Terminal / PowerShell):**
  1. Instala `tetherctl.exe` en usuario (`irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex`).
  2. Configura `[endpoints.endpoint-win]` y `[profiles.salto-local]` en `tether.toml` (puedes crearlo con `tetherctl.exe` sin argumentos usando el asistente visual).
  3. Define el token (`$env:TETHER_AGENT_TOKEN = "<TOKEN>"`):
     - **En la TUI (Windows Terminal):** `tetherctl.exe --config tether.toml` → opera `endpoint-win` en `Endpoints` y lanza `attach` con **`a`**.
     - **En CLI:**
       ```powershell
       tetherctl.exe remote --endpoint endpoint-win status --json
       tetherctl.exe attach --profile salto-local --wait --timeout 120
       curl.exe -i "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
       ```

---

### Runbook 4 — Endpoint interno Linux → Controlador externo Windows

- **Interno Linux:** sigue el Paso 1 del Runbook 1 (`install.sh --system`, `/etc/tetherctl/tether.toml`, `systemd` con drop-in de token).
- **Externo Windows:** sigue el Paso 2 del Runbook 3 en Windows Terminal (`tetherctl.exe` TUI o PowerShell `remote` + `attach --wait`).

---

### Patrón 1 Endpoint Interno → Múltiples Equipos Externos (Linux y Windows, con separación Admin vs Solo Web)

Un único equipo interno (Linux o Windows) atendiendo por `tetherctl agent` + perfil `reverse` puede dar acceso **simultáneo** a varios equipos externos a través del mismo VPS (`tokio::spawn` independiente por cada conexión TCP entrante en `-R`), separando estrictamente quién administra y quién solo navega el portal:

```text
                                                      ┌──► Externo 1 (Admin: TUI + remote :9010 + web :9000)
  [1 Interno (Linux/Win)]                             │
   ├── agent  -R 127.0.0.1:<CONTROL_PORT> ──► [VPS] ──┼──► Externo 2 (Windows --web-only: solo web :9000)
   └── tunnel -R 127.0.0.1:<REMOTE_PORT>              │
                                                      └──► Externo 3 (Linux --web-only: solo web :9000)
```

| Rol en equipo externo | Llave en `/root/.ssh/authorized_keys` del VPS | Tiene `TETHER_AGENT_TOKEN` | Qué puede hacer |
| --- | --- | --- | --- |
| **Administrador (tú)** | `restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>",permitopen="127.0.0.1:<CONTROL_PORT>" <PUBKEY_ADMIN>` | **Sí** | Abrir web (`attach`), TUI completa, `remote status/doctor/diag/set-local-bind/reload-config/restart` |
| **Invitado Solo Web (`--web-only`)** | `restrict,port-forwarding,permitopen="127.0.0.1:<REMOTE_BIND_PORT>" <PUBKEY_GUEST>` | **No** | **Únicamente** abrir el portal local (`attach` → `http://127.0.0.1:<LOCAL_BIND_PORT>/...`); SSH bloquea cualquier acceso a `:9010` o shell |

#### Alta de cada nuevo equipo externo en 3 pasos (Linux o Windows)
1. **En el equipo externo nuevo:** instala `tetherctl` (`install.ps1` en Windows o `install.sh` en Linux) y genera una **llave exclusiva** para ese equipo (`ssh-keygen -t ed25519 -f ~/.ssh/id_tether_guest`).
2. **Configura en 1 comando (`--web-only` para invitados o normal para Admin):**
   ```bash
   # Invitado Solo Web (Linux o Windows):
   tetherctl setup-controller --endpoint sede-remota --vps <VPS_IP>:<SSH_PORT> --identity ~/.ssh/id_tether_guest --remote-bind 127.0.0.1:<REMOTE_BIND_PORT> --health-url "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php" --web-only --yes
   ```
   El comando imprime automáticamente la línea endurecida exacta con `permitopen` lista para pegar en `/root/.ssh/authorized_keys` del VPS.
3. **Conectar y revocar:** el invitado ejecuta `tetherctl attach --profile sede-remota-local --wait`. Para revocarle el acceso sin afectar al interno ni a otros usuarios, **borra solo su línea** en `/root/.ssh/authorized_keys` del VPS.

> **Nota si administras varias sedes internas a la vez desde un mismo VPS:** asigna puertos loopback distintos por sede (ej. Sede A `9000/9010` → local `8080`; Sede B `9001/9011` → local `8081`) y tokens distintos (`TETHER_AGENT_TOKEN_SEDEA`, `TETHER_AGENT_TOKEN_SEDEB`). En `tetherctl` (`[agent]` y `[profiles]`) usa `tunnel_ports = [443, 8080, 22]` (con `Port 443` habilitado en el VPS) para maximizar conectividad en redes restringidas.

---

### Tabla de equivalencia OpenSSH manual ↔ `tetherctl`

| Procedimiento manual (OpenSSH) | Configuración y comando equivalente en `tetherctl` |
| --- | --- |
| `ssh -p <SSH_PORT> -N -R 127.0.0.1:<REMOTE_BIND_PORT>:<INTERNAL_TARGET_IP>:<PORT> root@<VPS_IP>` | Perfil `mode = "reverse"` con `local_bind = "<INTERNAL_TARGET_IP>:<PORT>"` y `remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"` |
| `ssh -N -L <LOCAL_BIND_PORT>:127.0.0.1:<REMOTE_BIND_PORT> root@<VPS_IP>` | Perfil `mode = "local"` con `tetherctl attach --wait` (o tecla **`a`** en TUI) |
| Sesión SSH adicional `-R 127.0.0.1:<CONTROL_PORT>:127.0.0.1:<CONTROL_PORT>` | Automática con `tetherctl agent` (`listen` + `control_port` + `TETHER_AGENT_TOKEN`) |
| `sshd_config` + `ufw` + `permitlisten` | Manual una vez en VPS existente, o automático en `cloud create` (`v0.3.1+`) |
| Dejar dos terminales abiertas y relanzar a mano | `install-service` (`systemd` / `schtasks` `S4U`) + watchdog cada `20s` + backoff ±20% |

---

## Parte 2 — Runbook: Endpoint Linux preconfigurado en sede remota por Ethernet (acceso persistente y control remoto)

Este runbook cubre el escenario **`PRU-005`**: un equipo Linux preconfigurado **antes de entregarlo** a un compañero funcionario en otra sede conectada por Ethernet institucional. Al conectar cable y corriente, levanta agente + túnel inverso persistente sin intervención, permite **control/remediación remota** si el canal de control sigue vivo y deja **snapshots offline exportables por USB** como salvavidas físico.

### Sección A — Arquitectura y semántica `reverse`

```text
  SEDE REMOTA (Ethernet institucional)              INTERNET (VPS Relay)              EQUIPO EXTERNO AUDITOR
┌───────────────────────────────────────────┐      ┌───────────────────────────┐      ┌────────────────────────────────────────┐
│ Portal interno objetivo                   │      │ sshd :22 y :<SSH_PORT>    │      │ tetherctl (TUI o CLI remote/attach)    │
│  http://<INTERNAL_TARGET_IP>:<PORT>/...   │      │ AllowTcpForwarding yes    │      │                                        │
│  (o <INTERNAL_HOSTNAME>:<PORT>)           │      │ GatewayPorts no           │      │ Canal de control [endpoints.sede]:     │
│              ▲                            │      │                           │      │  -L -> 127.0.0.1:<CONTROL_PORT>        │
│ ┌────────────┴──────────────────────────┐ │      │ Loopback del VPS:         │      │  (doctor, diag, probe, set-local-bind, │
│ │ Linux preconfigurado                  │ │      │  127.0.0.1:<CONTROL_PORT> │◄─-L──┤   reload-config, forget-host-key)      │
│ │ 1) tetherctl-agent (-R <CTRL>)        ├─┼──-R──►  (independiente)          │      │                                        │
│ │ 2) tetherctl-<perfil> (-R <R_BIND>)   ├─┼──-R──► 127.0.0.1:<REMOTE_BIND>   │◄─-L──┤ Perfil local + attach (tecla [a])      │
│ │ 3) Fallback offline: state/diag/*.json│ │      │                           │      │  http://127.0.0.1:<LOCAL_BIND_PORT>/   │
│ └───────────────────────────────────────┘ │      └───────────────────────────┘      └────────────────────────────────────────┘
└───────────────────────────────────────────┘
```

- **Tres puertos distintos:** `ssh_port`/`tunnel_ports` (ej. `8080`, entrada al VPS), `remote_bind` (`127.0.0.1:9000` en VPS para datos) y `control_port` (`9010` en VPS para JSON-RPC del agente).
- **Semántica de `reverse`:** `local_bind` apunta al destino **interno alcanzable desde el Linux entregado** (`<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>` o `<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>`, no a `127.0.0.1:8080`).
- **Independencia del canal de control:** aunque el túnel de datos caiga porque cambió el DNS o la IP interna, el canal `-R` del agente sigue respondiendo para que operes desde la TUI o `tetherctl remote` sin pedir SSH interactivo.

---

### Sección B — Preparación previa del Linux (antes de entregarlo)

1. **BIOS / UEFI y SO:**
   - BIOS: activa **`Restore on AC Power Loss = Power On`** (opcional Wake-on-LAN).
   - Deshabilita suspensión automática:
     ```bash
     sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
     sudo timedatectl set-ntp true
     ```
2. **Instalación del binario estático:**
   ```bash
   curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system
   tetherctl --version
   ```
3. **Llaves SSH, `known_hosts` y `TETHER_AGENT_TOKEN`:**
   ```bash
   sudo mkdir -p /etc/tetherctl/keys
   sudo ssh-keygen -t ed25519 -f /etc/tetherctl/keys/id_ed25519 -N "" -C "tetherctl-sede-remota"
   sudo chmod 700 /etc/tetherctl/keys
   sudo chmod 600 /etc/tetherctl/keys/id_ed25519
   sudo ssh-keyscan -p <SSH_PORT> -H <VPS_IP> | sudo tee -a /etc/tetherctl/known_hosts
   sudo chmod 644 /etc/tetherctl/known_hosts
   openssl rand -hex 32   # guarda este <TOKEN> para systemd y para tu equipo externo
   ```
   Asegúrate en `/root/.ssh/authorized_keys` del VPS de autorizar esta llave pública (y si usas `restrict,port-forwarding`, incluir `permitlisten` para `<REMOTE_BIND_PORT>` y `<CONTROL_PORT>`).
4. **`/etc/tetherctl/tether.toml` completo:**
   ```toml
   [agent]
   listen = "127.0.0.1:<CONTROL_PORT>"
   control_port = <CONTROL_PORT>
   token_env = "TETHER_AGENT_TOKEN"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   ssh_user = "root"
   identity_file = "/etc/tetherctl/keys/id_ed25519"
   known_hosts_file = "/etc/tetherctl/known_hosts"
   profiles = ["lab-remote-linux"]
   allow_remote_destroy = false
   allow_remote_admin = true
   remote_admin_allowlist = [
     "local_bind", "remote_bind", "health_url", "tunnel_ports",
     "check_interval_secs", "max_failures", "keepalive_jitter_secs",
   ]
   audit_log = true
   name = "endpoint-sede-remota"

   [diag]
   enabled = true
   on_fail = true
   max_snapshots = 5
   interval_secs = 60
   include_system_info = true
   max_snapshot_bytes = 262144

   [profiles.lab-remote-linux]
   mode = "reverse"
   ssh_host = "<VPS_IP>"
   ssh_port = <SSH_PORT>
   tunnel_ports = [8080, 443, 22]
   ssh_user = "root"
   identity_file = "/etc/tetherctl/keys/id_ed25519"
   known_hosts_file = "/etc/tetherctl/known_hosts"
   local_bind = "<INTERNAL_TARGET_IP>:<INTERNAL_TARGET_PORT>"
   # Alternativa DNS interno: local_bind = "<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>"
   remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
   health_url = "http://<INTERNAL_TARGET_IP>/visionweb/login.php"
   check_interval_secs = 20
   max_failures = 3
   keepalive_jitter_secs = 3
   backend = "russh"
   cloud_ttl_hours = 0
   auto_destroy_on_stop = false
   label_prefix = "tether"
   # proxy_command = "nc -X connect -x <PROXY>:8080 %h %p"   # solo si proxy obligatorio
   ```
   ```bash
   sudo chmod 600 /etc/tetherctl/tether.toml
   ```
5. **Validación previa sin red interna (`--skip-network`):**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml doctor --profile lab-remote-linux --skip-network
   sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual
   ```
6. **Instalación del servicio `systemd` persistente (CLI o tecla `I` en TUI):**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system --dry-run
   sudo tetherctl --config /etc/tetherctl/tether.toml install-service --agent --system
   # Como `lab-remote-linux` ya está dentro de `[agent].profiles`, `tetherctl-agent` lo inicia
   # y supervisa automáticamente. No instales `install-service --profile lab-remote-linux`
   # a la vez salvo que quites el perfil de `[agent].profiles`.

   sudo systemctl edit tetherctl-agent.service
   # Añade:
   # [Service]
   # Environment="TETHER_AGENT_TOKEN=<TOKEN>"
   sudo chmod 600 /etc/systemd/system/tetherctl-agent.service.d/override.conf
   sudo systemctl daemon-reload && sudo systemctl restart tetherctl-agent.service
   ```
   *(Confirma `After=network-online.target`, `Wants=network-online.target`, `ExecStartPre=-` multi-puerto no bloqueante, `Restart=always`, `RestartSec=5`, `WantedBy=multi-user.target`. En servicio sin `--system` usa `loginctl enable-linger <usuario>`. No hace falta `--watchdog` con `cloud_ttl_hours = 0`.)*

   **Alternativa recomendada (`v0.5.2` — estándares FHS + `agent.token` + validación automática):** en lugar de usar `/etc/tetherctl` y poner `TETHER_AGENT_TOKEN` inline en `override.conf`, puedes instalar el endpoint directamente con rutas estándar en `/var/lib/<service-name>/`, archivo `agent.token` (`0600` vía `TETHER_AGENT_TOKEN_FILE`) y defaults operativos (`keepalive_jitter_secs = 15`, `check_interval_secs = 60`, `tunnel_ports = [443, 8080, 22]`):
   ```bash
   sudo tetherctl --config /tmp/tether.toml setup \
     --standard-paths --service-name tetherctl-lab1 \
     --token-file /tmp/agent.token.src \
     --key-from /tmp/id_ed25519 \
     --system --yes
   # Validar los 12 puntos antes de enviar el equipo:
   sudo scripts/validate_deployment.sh --service-name tetherctl-lab1
   ```
   *(Recuerda: `--standard-paths` ordena rutas, permisos y frecuencia HTTP/keepalive manteniendo el watchdog TCP en 20s, pero el protocolo en el cable sigue siendo SSH `russh`; consulta el README para ver qué cubre y qué no cubre.)*
7. **Checklist de entrega al compañero:**
   - Equipo + cable Ethernet + fuente + etiqueta *"Prueba de conectividad autorizada — NO desconectar ni cambiar configuración"*.
   - **Instrucción única al compañero:** *"Conecta el cable Ethernet, enciende el equipo y espera 2–3 minutos; no necesitas iniciar sesión ni abrir ninguna aplicación; si se reinicia, se recupera solo."*
   - **Qué NO hacer:** no suspender, no cambiar de puerto/red tras validar, no instalar software.

---

### Sección C — Comportamiento al conectar Ethernet en la sede remota

- **Arranque:** `network-online.target` espera DHCP → `ExecStartPre` prueba salida al VPS → `agent` abre `-R <CONTROL_PORT>` → `lab-remote-linux` abre `-R <REMOTE_BIND_PORT>` hacia el portal interno → watchdog + `health` cada `20s`.
- **Corte de cable o luz:** backoff `3, 5, 10, 20, 30s` (±20% jitter) hasta recuperar enlace; si vuelve la electricidad, BIOS enciende el equipo y `systemd` reactiva todo solo.
- **Cambio de IP o DNS interno:** si `local_bind` usa hostname (`<INTERNAL_HOSTNAME>:<INTERNAL_TARGET_PORT>`), se resuelve dentro del Linux; si falla, puedes comprobar `getent hosts` / `curl` o alternar remotamente a IP fija con `remote set-local-bind` + `reload-config` (o TUI tecla **`E`**).
- **Nota 802.1X / Port Security / VLAN:** si el puerto Ethernet pide autenticación de red o cae en VLAN aislada, primero debe quedar autorizado el puerto antes de asumir fallo del túnel.

---

### Sección D — Operación, diagnóstico y remediación remota desde el equipo externo (TUI y CLI)

En tu equipo externo (Fedora/Windows):
```toml
[endpoints.sede-remota]
vps_host = "<VPS_IP>"
vps_port = <SSH_PORT>
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = <CONTROL_PORT>
token_env = "TETHER_AGENT_TOKEN"

[profiles.lab-http]
mode = "local"
ssh_host = "<VPS_IP>"
ssh_port = <SSH_PORT>
ssh_user = "root"
identity_file = "~/.ssh/id_ed25519"
local_bind = "127.0.0.1:<LOCAL_BIND_PORT>"
remote_bind = "127.0.0.1:<REMOTE_BIND_PORT>"
health_url = "http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php"
remote_agent = "sede-remota"
cloud_ttl_hours = 0
auto_destroy_on_stop = false
```

#### Cómo operarlo 100% en la TUI (`tetherctl`)
1. `Tab` → `Endpoints` → selecciona **`sede-remota`**.
2. **`D`** (`remote doctor`) · **`g`** (abre visor `diag` de **4 pestañas**, **`e`** descarga paquete al PC) · **`L`** (logs remotos) · **`s`/`x`/`h`** (start/stop/health).
3. **`E`** (`Remediar endpoint remoto`): edita `local_bind`, `health_url`, `tunnel_ports` o `forget_host_key` con confirmación y `audit.log`.
4. **`I`**: previsualizar/instalar/quitar servicios remotos (`allow_remote_admin = true`).
5. Vuelve a `Perfiles` (`lab-http`) y pulsa **`a`** (`attach`): espera al VPS, levanta `-L` y te avisa la URL lista; **`R`** + **`w`** exporta el reporte `PRU-005`.

#### Comandos CLI equivalentes
```bash
export TETHER_AGENT_TOKEN="<TOKEN>"
tetherctl remote list
tetherctl remote --endpoint sede-remota status --json
tetherctl remote --endpoint sede-remota doctor --profile lab-remote-linux --json
tetherctl remote --endpoint sede-remota diag --profile lab-remote-linux --latest --json
tetherctl remote --endpoint sede-remota diag pull --endpoint sede-remota --profile lab-remote-linux --out ./diag-sede-remota
tetherctl remote --endpoint sede-remota probe-target --profile lab-remote-linux --json
tetherctl remote --endpoint sede-remota network --json

# Remediación segura (allow_remote_admin = true + --yes + audit.log):
tetherctl remote --endpoint sede-remota set-local-bind --profile lab-remote-linux --bind <INTERNAL_TARGET_IP>:80 --yes
tetherctl remote --endpoint sede-remota set-profile-option --profile lab-remote-linux --key tunnel_ports --value '[8080,443]' --yes
tetherctl remote --endpoint sede-remota reload-config --yes
tetherctl remote --endpoint sede-remota restart-profile --profile lab-remote-linux --yes

# Salto local y prueba HTTP:
tetherctl attach --profile lab-http --wait --timeout 120
curl -v http://127.0.0.1:<LOCAL_BIND_PORT>/visionweb/login.php
```

#### Prioridad de diagnóstico en 3 niveles, mantenimiento acotado (`maint`/JEA) y Salvavidas USB offline
1. **Nivel 1 — Canal de control vivo:** usa **`D`** / **`g`** / **`E`** en TUI (o `remote doctor/diag/network/probe-target` + `set-local-bind` + `reload-config`).
2. **Nivel 2 — Canal caído, VPS alcanzable:** entra al VPS y revisa `ss -tlnp | grep -E '<REMOTE_BIND_PORT>|<CONTROL_PORT>'` para confirmar si el equipo salió o si hay sesiones `sshd-session` zombis (requiere `ClientAliveInterval 15` / `ClientAliveCountMax 3`).
3. **Nivel 2B — Acceso de mantenimiento acotado a la conexión (sin root completo):**
   - **En Linux Mint preconfigurado:** antes de enviar el equipo, instala el usuario restringido **`maint`** (sin acceso a `/home/*`, sin `rm -rf` ni editores directos):
     ```bash
     sudo bash scripts/setup_maint_ssh.sh \
       --service-name tetherctl-lab1 \
       --authorized-key /tmp/maint_admin.pub
     ```
     Expón opcionalmente el puerto SSH local (`22`) por un **perfil `reverse` separado** hacia el VPS. Si en campo falla `known_hosts`, queda un `.lock` huérfano, se corrompe un `.json` o necesitas ajustar `tether.toml`:
     ```bash
     # Lockfile / estado / drift en 1 comando:
     sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml repair --yes
     # Si recreaste el VPS y cambió su host key:
     sudo tetherctl --config /var/lib/tetherctl-lab1/tether.toml repair --reset-known-hosts --yes
     # Editar tether.toml con validación automática (hace backup .bak y corre doctor --skip-network):
     sudo tetherctl-edit-config /var/lib/tetherctl-lab1/tether.toml
     sudo systemctl restart tetherctl-lab1.service
     ```
   - **En Windows:** la vía principal es `tetherctl remote ...`; como respaldo acotado de archivos local, ejecuta como Administrador `scripts/setup_maint_jea.ps1 -ServiceName TetherCtl-Agent -DataDir C:\ProgramData\tetherctl-agent` para habilitar el endpoint PowerShell **JEA (`ConstrainedLanguage`)**.
4. **Nivel 3 — Sin canal ni salida (Salvavidas físico USB):** al recuperar el equipo, en los primeros 5 minutos ejecuta:
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml diag show --profile lab-remote-linux --latest
   sudo tetherctl --config /etc/tetherctl/tether.toml diag collect --profile lab-remote-linux --reason manual
   sudo tetherctl --config /etc/tetherctl/tether.toml diag export --profile lab-remote-linux --out /media/usb/diag-lab-remote-linux.tar.gz
   # En tu equipo de análisis:
   tetherctl diag import --in /media/usb/diag-lab-remote-linux.tar.gz --json
   ```
   El `.tar.gz` incluye `diag/*.json`, `state/*.json`, logs sanitizados (`tetherctl.log`, `audit.log`), `README.txt` y `SHA256SUMS.txt`.

---

### Sección E — Verificación, evidencias y registro (`PRU-005`)
```bash
tetherctl health --profile lab-http --json
tetherctl remote --endpoint sede-remota report --profile lab-remote-linux --pru-id PRU-005
tetherctl report --profile lab-http --pru-id PRU-005 --out report-PRU-005.md --json report-PRU-005.json
```
El JSON y Markdown incluyen `session_started_at`, `session_ended_at`, `effective_uptime`, `reconnect_count`, `tunnel_port_active`, `sanitized_payload_sha256` y la fila `registro_pruebas_row` lista para `registro_pruebas.md` (anotando si se usó Nivel 1, 2 o 3). Para demostrar estabilidad multi-día usa `remote status --json`, el `Sparkline` en la TUI y los logs rotativos `5 MiB × 3`.

---

### Sección F — Desmontaje limpio
1. **Remoto:** `tetherctl remote --endpoint sede-remota stop --profile lab-remote-linux` (y opcionalmente `uninstall-service ... --yes` si `allow_remote_admin = true`). En el externo detén `attach`.
2. **Linux entregado (presencial):**
   ```bash
   sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --agent --system
   # Si además habías instalado un servicio de perfil suelto (sin [agent].profiles):
   # sudo tetherctl --config /etc/tetherctl/tether.toml uninstall-service --profile lab-remote-linux --system
   sudo tetherctl clean --all --yes
   sudo tetherctl diag clear --all --yes
   ```
3. **VPS y credenciales:** quita la llave pública de `/root/.ssh/authorized_keys`, rota `TETHER_AGENT_TOKEN` y destruye el VPS si era efímero (**apagar NO detiene el cobro**).

---

### Sección G — Troubleshooting específico de sede remota por Ethernet
Ver la tabla completa de síntomas, causas y comandos de solución en el **[Capítulo 8 — Troubleshooting y FAQ](08-troubleshooting-y-faq.md)**.

---

## Apéndice: Ejemplo del laboratorio (`PRU-005`, datos reales de referencia)

> **Nota de seguridad:** los siguientes valores pertenecen a un **laboratorio autorizado concreto**. Sustitúyelos por marcadores antes de versionar cualquier configuración en repositorios públicos.

| Parámetro del laboratorio | Valor de referencia (`PRU-005`) | Notas |
| --- | --- | --- |
| **VPS Relay** | `149.28.100.218` | Ubuntu 26.04 LTS, `sshd` en `22` y `8080`, `ufw allow 8080/tcp` |
| **Portal interno objetivo** | `http://172.31.75.151/visionweb/login.php` (puerto `80`) | HTTP sin TLS (`:443` rechazado internamente); esperado `HTTP/1.1 200 OK`, `Server: Apache/2.2.26 (Unix)`, `X-Powered-By: PHP/5.1.6` |
| **Nombre interno (split-horizon)** | `eliseo.defensoria.gov.co` → `172.31.75.151` | Resuelve únicamente dentro de la red interna |
| **Perímetro público institucional** | `170.246.113.163` (`/26`) | `:80` y `:443` en timeout desde internet; no es ruta de acceso |
| **Puertos `tetherctl`** | `ssh_port = 8080`, `remote_bind = 127.0.0.1:9000`, `control_port = 9010` | Equivalente manual a `-R 127.0.0.1:9000:172.31.75.151:80` y `-L 8080:127.0.0.1:9000` |
| **Ciclo de vida** | `cloud_ttl_hours = 0`, `auto_destroy_on_stop = false` | Persistente (semanas); VPS manual adoptable con `cloud adopt` |

**`/etc/tetherctl/tether.toml` en el Endpoint Linux (`PRU-005`):**
```toml
[agent]
listen = "127.0.0.1:9010"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"
ssh_host = "149.28.100.218"
ssh_port = 8080
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
profiles = ["lab-remote-linux"]
allow_remote_destroy = false
allow_remote_admin = true
audit_log = true
name = "sede-remota"

[diag]
enabled = true
on_fail = true
max_snapshots = 5
interval_secs = 60
include_system_info = true
max_snapshot_bytes = 262144

[profiles.lab-remote-linux]
mode = "reverse"
ssh_host = "149.28.100.218"
ssh_port = 8080
tunnel_ports = [8080, 443, 22]
ssh_user = "root"
identity_file = "/etc/tetherctl/keys/id_ed25519"
known_hosts_file = "/etc/tetherctl/known_hosts"
local_bind = "172.31.75.151:80"         # o "eliseo.defensoria.gov.co:80"
remote_bind = "127.0.0.1:9000"
health_url = "http://172.31.75.151/visionweb/login.php"
check_interval_secs = 20
max_failures = 3
keepalive_jitter_secs = 3
cloud_ttl_hours = 0
auto_destroy_on_stop = false
```

**`tether.toml` en el Equipo Externo Fedora (`PRU-005`):**
```toml
[endpoints.sede-remota]
vps_host = "149.28.100.218"
vps_port = 8080
vps_user = "root"
identity_file = "~/.ssh/id_ed25519"
control_port = 9010
token_env = "TETHER_AGENT_TOKEN"

[profiles.lab-http]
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
remote_agent = "sede-remota"
```

---

**Anterior:** [← Capítulo 5: Comandos CLI](05-referencia-comandos.md) | **Siguiente:** [Capítulo 7 — Cloud, costos y seguridad →](07-cloud-costos-y-seguridad.md)
