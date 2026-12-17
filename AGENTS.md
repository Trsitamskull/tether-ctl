# `AGENTS.md` — Guía obligatoria para agentes de IA y colaboradores

> Lee **`AGENTS.md`** y **`MEMORY.md`** al inicio de cualquier sesión antes de proponer o aplicar cambios en `tether-ctl`.

---

## 1. Propósito del proyecto y stack obligatorio

- **Proyecto:** `tetherctl` (repositorio `tether-ctl`, licencia MIT), utilidad CLI/TUI multiplataforma (**Linux `x86_64`** y **Windows `x86_64`**) para administrar túneles SSH locales (`-L`) e inversos (`-R`) en **diagnóstico de conectividad y auditoría de infraestructura autorizada**.
- **Stack técnico:**
  - **Lenguaje:** Rust edición `2024` (MSRV `1.89`, binario único estático sin Python/Node/`ssh.exe`).
  - **CLI:** `clap` (derive) en [`src/cli.rs`](src/cli.rs).
  - **TUI:** `ratatui` + `crossterm` + `ratatui-textarea` + `throbber-widgets-tui` + `tui-popup` en [`src/tui.rs`](src/tui.rs).
  - **SSH:** `russh` embebido (preferido) + fallback opcional `openssh` en [`src/ssh.rs`](src/ssh.rs).
  - **Async:** `tokio` · **Config:** `serde` + `toml` · **HTTP/Cloud:** `reqwest` (`rustls`).
  - **Empaquetado offline:** `tar` + `flate2` + `zip` + `sha2` (Rust puro, sin dependencias C nativas).

---

## 2. Invariantes de seguridad (NO negociables)

Todo cambio o PR debe preservar **todas** estas reglas sin excepciones:

1. **SSH solo con `-N` y forwarding `-L`/`-R`:** jamás habilitar shell remota interactiva ni ejecución de comandos arbitrarios por SSH ni por JSON-RPC.
2. **Solo autenticación por llave SSH o agente (`ssh-agent`):** nunca aceptar contraseñas en texto plano ni almacenar credenciales dentro de `tether.toml`.
3. **Esquema estricto (`#[serde(deny_unknown_fields)]`):** en [`src/config.rs`](src/config.rs), ningún bloque puede aceptar campos desconocidos (bloquea `password`, `api_key`, etc.).
4. **`authorized_keys` endurecido en cloud-init:** [`src/cloud.rs`](src/cloud.rs) debe anteponer `restrict,port-forwarding,permitlisten="127.0.0.1:<p>"` cubriendo `tunnel_ports`, `remote_bind` y `control_port`.
5. **Control remoto seguro (`agent` / `remote`):**
   - Handshake `hello` obligatorio con token leído de `TETHER_AGENT_TOKEN` (o keyring) comparado en tiempo constante ([`src/rpc.rs`](src/rpc.rs)).
   - Verbos administrativos restringidos a `allow_remote_admin = true`, validación contra `remote_admin_allowlist`, `--yes` (`confirmed: true`, sino `-32002`), rate limit (`10 req/min`) y auditoría en `state/audit.log` (`0600`).
6. **Health checks sin cuerpo ni cookies:** [`src/health.rs`](src/health.rs) y `probe_target` solo leen código HTTP, latencia y cabeceras en lista blanca (`Server`, `X-Powered-By`, `Content-Type`). Nunca `Cookie`, `Set-Cookie`, `Authorization`, tokens ni cuerpo HTML.
7. **Sanitización y permisos en disco:** `sanitize_text`/`sanitize_url` en logs, errores, reportes y snapshots `diag`. Escritura atómica `.tmp` + `rename` con permisos **`0600`** en Unix. Rotación `5 MiB × 3` en `logs/tetherctl.log` y `2 MiB × 3` en `state/audit.log`.
8. **Privacidad en documentación y ejemplos:** usar marcadores (`<VPS_IP>`, `<INTERNAL_TARGET_IP>`, `<TOKEN>`) en el flujo principal de documentación y en `tether.toml.example`. Cualquier valor concreto de laboratorio debe quedar aislado exclusivamente en el apéndice explícito de laboratorio.

---

## 3. Regla obligatoria de sincronización de documentación y ayuda interna

> **CON CADA CAMBIO EN EL CÓDIGO DEBES REVISAR Y ACTUALIZAR LA DOCUMENTACIÓN EXTERNA Y LA AYUDA DENTRO DE LA APP SI APLICA.** No des una tarea por terminada sin comprobar esta lista:

| Si modificas… | Debes revisar y actualizar también… |
| --- | --- |
| **Subcomandos o flags CLI (`src/cli.rs`, `src/main.rs`)** | 1) Ayudas `///` y `about` de `clap` dentro de `src/cli.rs` (`--help` en la app)<br>2) [`docs/05-referencia-comandos.md`](docs/05-referencia-comandos.md)<br>3) [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md)<br>4) [`docs/06-runbooks-escenarios.md`](docs/06-runbooks-escenarios.md) y [`README.md`](README.md) si cambia el flujo usuario |
| **Campos de `tether.toml` o variables `TETHER_*` (`src/config.rs`)** | 1) [`tether.toml.example`](tether.toml.example)<br>2) [`docs/04-configuracion-tether-toml.md`](docs/04-configuracion-tether-toml.md)<br>3) [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md) |
| **Atajos, paneles, modales o paleta TUI (`src/tui.rs`)** | 1) Ayuda interna `ModalKind::Help`, barra contextual `draw_bottom_bar` y `PALETTE_COMMANDS` dentro de [`src/tui.rs`](src/tui.rs)<br>2) [`docs/03-guia-tui.md`](docs/03-guia-tui.md)<br>3) Resumen visual de TUI en [`README.md`](README.md) |
| **Instaladores, `.deb`/`.rpm` o CI (`scripts/`, `.github/`)** | 1) [`docs/02-instalacion.md`](docs/02-instalacion.md)<br>2) Sección rápida de [`README.md`](README.md)<br>3) Pruebas de sintaxis/humo (`sh -n`, `install.sh` / `install.ps1`) |
| **Diagnóstico `diag`, RPCs `agent`, cloud o seguridad** | 1) [`docs/07-cloud-costos-y-seguridad.md`](docs/07-cloud-costos-y-seguridad.md) / [`docs/08-troubleshooting-y-faq.md`](docs/08-troubleshooting-y-faq.md) / [`docs/09-guia-para-agentes-ia.md`](docs/09-guia-para-agentes-ia.md)<br>2) `README.txt` interno generado por `export_diag_bundle` en [`src/diag.rs`](src/diag.rs) |
| **Cualquier cambio visible o cambio de versión** | 1) [`CHANGELOG.md`](CHANGELOG.md)<br>2) [`MEMORY.md`](MEMORY.md) (decisiones, arquitectura, pitfalls nuevos y estado actual) |

### Tono de la documentación
- **Para humanos (`docs/01`–`08`, `README.md`):** español claro, progresivo y didáctico pensado para personas que están aprendiendo desde cero (explicar *qué es*, *por qué*, *cuándo usarlo* y *ejemplo concreto*). Mantener emojis fuera de la TUI; usar cuadros ASCII legibles.
- **Para agentes (`docs/09`, `AGENTS.md`, `MEMORY.md`):** contratos exactos, esquemas, códigos de salida e invariantes sin ambigüedad.

---

## 4. Verificación mínima antes de hacer commit / push

1. **Si tocaste `Cargo.toml` o dependencias:** ejecuta `cargo test` primero para actualizar `Cargo.lock` y luego **`cargo test --locked`** (CI usa `--locked`).
2. **Compilación y tests sin warnings:**
   - `cargo test --locked`
   - `cargo build --release`
   - Vigila manualmente lints estrictos de Clippy (`-D warnings`) y `rustfmt`: en especial `result_large_err`, `field_reassign_with_default`, `collapsible_if`/`collapsible_else_if`, `too_many_arguments` (`<= 7`), y `#[allow(unused_mut)]` / `#[cfg_attr(target_os = "windows", allow(dead_code))]` en código condicional Linux/Windows.
3. **Si tocaste `scripts/install.sh`:** ejecuta `sh -n scripts/install.sh` y prueba el ciclo `--from-dir` → `--version` → `--uninstall`.
4. **Tras cada push:** observa GitHub Actions (`gh run watch`) hasta confirmar verde en **Ubuntu** y **Windows** (`Check formatting`, `Clippy -D warnings`, `cargo test --locked`, builds estáticos y empaquetado).
