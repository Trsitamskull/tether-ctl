# `tetherctl` (`tether-ctl`)

> **Utilidad CLI/TUI multiplataforma en Rust (`v0.5.1`) para administrar túneles SSH locales (`-L`) e inversos (`-R`) en infraestructura autorizada — con consola visual interactiva completa, setup ergonómico en pocos comandos, modo `1 Interno -> N Externos` con aislamiento `--web-only`, fallback multi-puerto en `[agent]`, instaladores verificados, control remoto vía VPS y diagnóstico offline `diag`.**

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

### Setup ergonómico rápido (`v0.5.0`: endpoint y controlador en pocos comandos)
- **Endpoint interno (Windows PowerShell Admin o Linux `sudo`):** una vez tengas tu `tether.toml` y tu llave privada, un solo comando crea directorios, copia/asegura la llave (`icacls` / `chmod 600`), guarda variables de entorno del sistema, ejecuta `doctor --skip-network` e instala únicamente el servicio correcto (detectando `[agent].profiles` sin duplicar supervisores):
  ```bash
  tetherctl --config /etc/tetherctl/tether.toml setup --token-file /tmp/token.txt --key-from ~/.ssh/id_ed25519 --system --yes
  ```
- **Controlador externo Admin (Fedora / Ubuntu / Windows):** genera `[endpoints.<e>]` + `[profiles.<e>-local]`, valida `remote status` y conecta:
  ```bash
  tetherctl setup-controller --endpoint sede-a --vps <VPS_IP>:8080 --identity ~/.ssh/id_ed25519 --remote-bind 127.0.0.1:9000
  tetherctl attach --profile sede-a-local --wait
  ```
- **Múltiples invitados externos solo-web (Windows / Linux sin control remoto):** un único endpoint interno soporta conexiones concurrentes desde varios PCs externos. Añade `--web-only` para no entregar `TETHER_AGENT_TOKEN` y restringir su llave en el VPS a `permitopen="127.0.0.1:9000"`:
  ```bash
  tetherctl setup-controller --endpoint sede-a --vps <VPS_IP>:8080 --identity ~/.ssh/id_guest --web-only
  tetherctl attach --profile sede-a-local --wait
  ```

---

## Así se ve la TUI (`tetherctl`)

Ejecuta `tetherctl` sin argumentos. Si todavía no existe `tether.toml`, abre automáticamente un asistente guiado para crear tu primer perfil sin editar archivos a mano:

```text
╭──────────────────────────────────────────────────────────────────╮╭────────────────────────────────────╮
│ tetherctl v0.5.1 Perfil: lab-http | 2026-12-17 22:15:08 UTC      ││ ⠋ Conectando attach...             │
│                  Costo: $0.0140 | TTL: 46h 00m | Salud: OK 200   ││ (o Toast / Canal ctrl: OK | 2s)    │
╰──────────────────────────────────────────────────────────────────╯╰────────────────────────────────────╯
╭─ ▶ Perfiles ───────────────╮╭─ Instancia Cloud / Costo y TTL ──────────────────────────────────────────╮
│ [RUN] lab-http (L/EFIM)    ││ ID: inst-99 | IP: <VPS_IP> | Región: mia | Plan: vc2-1c-1gb | Pto: 8080  │
│ [RUN] lab-eth  (R/PERS)    ││ Estado: active | Uptime: 2h 00m | Tarifa: $0.0070/h | Modo: efímero      │
│                            ││ AVISO: apagar NO detiene el cobro; solo destruir detiene el cobro.       │
│                            ││ ██████████░░░░░░░░░░░░░░░░░░░░ Costo $0.0140 / max $2.00 | TTL 46h (4%)  │
├────────────────────────────┤╰──────────────────────────────────────────────────────────────────────────╯
├─ Endpoints (Local/Remotos) ┤╭─ Túneles SSH ────────────────────────────────────────────────────────────╮
│ [CTRL-OK] Este equipo      ││ PROFILE   MODE  LOCAL_BIND      REMOTE_BIND    PORT PID   STATE   UPTIME │
│ [OK] sede-remota (running  ││ lab-http  local 127.0.0.1:8080  127.0.0.1:9000 8080 18422 running 2h00m  │
│   | PID 4120 | HTTP 200)   ││ lab-eth   rev   <TARGET_IP>:80  127.0.0.1:9000 8080 18510 running 18d4h  │
│                            │╰──────────────────────────────────────────────────────────────────────────╯
│                            │╭─ Latencia HTTP (últimos 60 checks, actual: 24 ms) ───────────────────────╮
│                            ││ ▂▃▂▄▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃   │
╰────────────────────────────╯╰──────────────────────────────────────────────────────────────────────────╯
╭─ Logs [Nivel: TODOS] | Filtro: '' ─────────────────────────────────────────────────────────────────────╮
│ 2026-12-16T22:15:02Z INFO  Health 'lab-http': HTTP 200 (24 ms)                                         │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 [LOCAL] [:] Comandos | [Tab] Panel | [j/k] Nav [Enter] Detalle [a] Attach [n] Nuevo [e] Editar [I] Serv [?] Ayuda
```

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
│   └── install.ps1                 # Instalador verificado SHA-256 para Windows x86_64 (PowerShell)
├── docs/                           # Manual por capítulos (01–09) para humanos y agentes de IA
├── src/                            # Código fuente Rust (cli, config, ssh, supervisor, agent, remote, rpc, diag, setup, cloud, health, report, service, tui)
├── tether.toml.example             # Plantilla comentada v0.5.1 ([cloud], [agent], [diag], [endpoints], [profiles])
├── AGENTS.md                       # Instrucciones y checklist obligatorio para agentes de IA
├── MEMORY.md                       # Memoria persistente de arquitectura, decisiones y pitfalls CI
├── CHANGELOG.md                    # Historial de versiones (v0.1.0 – v0.5.1)
├── LICENSE                         # Licencia MIT
└── Cargo.toml                      # Crate binario tetherctl v0.5.1 (edición Rust 2024)
```

Distribuido bajo licencia **[MIT](LICENSE)**.
