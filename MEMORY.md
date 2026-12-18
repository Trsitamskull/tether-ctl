# `MEMORY.md` — Memoria persistente del proyecto `tether-ctl`

> Archivo de memoria operativa para mantener continuidad entre sesiones humanas y agentes de IA. **Actualizar cada vez que cambie la arquitectura, se tome una decisión de diseño o se descubra un error/pitfall en CI o laboratorio.**

---

## 1. Estado actual del proyecto
- **Versión activa:** `0.5.6` ("Acceso de mantenimiento acotado a la conexión en Linux/Windows, `repair` y `rotate-log`").
- **Releases publicados verificados en GitHub:** `v0.3.0`, `v0.3.1`, `v0.3.2`, `v0.4.0`, `v0.5.0`, `v0.5.1`, `v0.5.2`, `v0.5.3`, `v0.5.4`, `v0.5.5` (run `50336370928` 5/5 jobs en verde en `ubuntu-latest` y `windows-latest`, 65/65 tests).
- **CI verificado en `v0.4.0` (`0bd584c`, run `49980686947`):** verde 5/5 jobs en `ubuntu-latest` y `windows-latest` (`cargo fmt --check`, `clippy -D warnings`, `cargo test --locked`, builds estáticos, empaquetado `.deb`/`.rpm` y smoke tests de `scripts/install.sh` y `scripts/install.ps1`).
- **Instaladores endurecidos:** `scripts/install.ps1` en ASCII puro (compatible PS 5.1 + PS 7, TLS 1.2, retry, reemplazo `.old` en caliente, `Unblock-File`, PATH Machine/User + sesión actual, test negativo de SHA-256) y `scripts/install.sh` con reemplazo atómico (`.new` + `mv -f`) y test negativo en CI.
- **Manual autocontenido para agentes:** `docs/09-guia-para-agentes-ia.md` ampliado en profundidad con instalación Linux/Windows/USB, esquemas `tether.toml`/CLI (todos los subcomandos + `remote` + `cloud` + `diag`), guía completa de TUI (27 comandos de paleta y modales), JSON-RPC/disco y todos los playbooks de laboratorio (`2×2` OS + `PRU-005` + Apéndice).
- **Releases previos verificados en GitHub:** `v0.3.0`, `v0.3.1`, `v0.3.2` (todos con binario estático Linux musl + Windows MSVC `+crt-static` + `SHA256SUMS.txt`). En `v0.4.0` se añaden paquetes `.deb` / `.rpm` e instaladores `install.sh` / `install.ps1`.

---

## 2. Preferencias y decisiones del propietario del proyecto
1. **La TUI es el producto central para humanos:** el usuario prefiere operar visualmente desde `tetherctl` (estilo k9s / Claude Code / Antigravity) con modales claros, vistas previas antes de ejecutar cambios, gráficos en vivo y cero memorización de flags CLI.
2. **Documentación muy extensa, didáctica y por capítulos:** el usuario está aprendiendo, así que la documentación debe explicar cada concepto, campo y comando de forma comprensible para principiantes (`docs/01`–`08`), además de mantener una guía técnica precisa para agentes de IA (`docs/09`).
3. **Instaladores reales y verificados:** `scripts/install.sh` y `scripts/install.ps1` deben comprobar siempre `SHA256SUMS.txt`, respetar `tether.toml` existente y probarse automáticamente dentro de CI en Ubuntu y Windows.
4. **Regla estricta de mantenimiento continuo:** en **cada** cambio revisar y actualizar si hace falta el `README.md`, los capítulos en `docs/`, los textos de ayuda dentro de la propia app (`src/tui.rs` ayuda/paleta/barra inferior y `src/cli.rs` `--help`), `tether.toml.example`, `CHANGELOG.md` y este `MEMORY.md`.
5. **Funcionalidades evaluadas y descartadas por el momento (no implementar salvo petición expresa):**
   - **Túnel SSH envuelto en TLS (`wss://`):** `russh` ya cifra todo; doble cifrado y mantener dominio/proxy/certificados en el VPS reducen velocidad y añaden complejidad innecesaria mientras `:8080`/`:443` directo funcione. (Solo reconsiderar si un firewall corporativo aplica DPI bloqueando el banner `SSH-2.0`).
   - **Rotación automática remota de `TETHER_AGENT_TOKEN`:** descartada por considerarse innecesaria y riesgosa en entornos pequeños.
   - **Auto-actualización remota del binario (`remote self-update`):** descartada por no aportar valor operativo frente a riesgo de rollback.

---

## 3. Mapa rápido de arquitectura (`v0.5.6`)
- **`src/main.rs` + `src/cli.rs`:** entrada CLI/TUI; arranque zero-config en TUI si falta `tether.toml`; `setup [--standard-paths] [--service-name <n>] [--force]`, `setup-controller [--web-only]`, `repair`, `rotate-log`, `up --system`, `install-service --service-name/--dry-run/--print-xml/--force`, `uninstall-service --service-name`, y `StatusJsonEntry` con campos clave primero.
- **`src/setup.rs`:** flujo idempotente `tetherctl setup` (clásico y `--standard-paths` en `/var/lib/<service-name>/` o `C:\ProgramData\<service-name>\` con protección contra contenido ajeno salvo `--force`, `agent.token` `0600`/ACL, `TETHER_DATA_DIR`, `TETHER_AGENT_TOKEN_FILE` y defaults operativos `15s`/`60s`/`[443, 8080, 22]`), `tetherctl setup-controller [--web-only] [--install-service] [--system]`, y `format_vps_authorized_keys_line` (`permitopen` aislado por rol Admin vs Solo Web).
- **`src/config.rs`:** parser estricto TOML (`deny_unknown_fields`), expansión `~`, validación de `remote_admin_allowlist`, `[agent].tunnel_ports` con herencia de `[agent].profiles`, soporte hostname en `local_bind`.
- **`src/ssh.rs`:** sesiones `russh` `-N` + soporte `ssh-agent`, jitter en keepalive, timeouts en handshake (20 s) y `tcpip_forward` (15 s), diagnóstico explícito de sesiones `sshd` zombis en `ExitOnForwardFailure`, `ProxyCommand` opcional y selección por fallback de `tunnel_ports`.
- **`src/supervisor.rs`:** soporte `TETHER_DATA_DIR` / `TETHER_LOG_DIR`, lockfile `state/<p>.lock` + `check_existing_live_supervisor`, `repair_profile` / `repair_profile_in_dir` (limpieza de `.lock` muertos, `.json.bak` ante corrupción, reconciliación de drift contra `state/agent.json`, `strip_host_from_known_hosts`), `rotate_log_file_now`, captura `stderr_tail`, `effective_control_channel_connected`, backoff `3,5,10,20,30s` (±20% jitter), watchdog TCP 20s, `run_attach`, `run_doctor`, logs `5 MiB × 3`, estado atómico `0600`.
- **`src/agent.rs` + `src/remote.rs` + `src/rpc.rs`:** servidor JSON-RPC 2.0 (`MAX_RPC_LINE_BYTES = 4 MiB`, `err_with_data` con `hint`), precedencia de token (`TETHER_AGENT_TOKEN` > `TETHER_AGENT_TOKEN_FILE` > keyring) + `check_token_file_security`, canal `-R` con fallback multi-puerto y `active_ssh_port`, autenticación en tiempo constante (`hello`), guardia `-32002` + `hint` en `install_service`, rate limit 10/min y `state/audit.log` (`0600`).
- **`src/diag.rs`:** snapshots offline multiplataforma (Linux & Windows) en `state/diag/`, rotación (`max_snapshots = 5`), presupuesto (`256 KiB`), soporte `systemd --system` y fallback automático `systemctl --user`/`journalctl --user`, `ethtool` priorizando interfaz `UP`, exportación/importación `.tar.gz` y `.zip` con `README.txt` y `SHA256SUMS.txt`.
- **`src/cloud.rs`:** trait `Provider` + `VultrProvider`, `cloud-init` con `ssh.socket` deshabilitado y `permitlisten` para `tunnel_ports` + `remote_bind` + `control_port`, tags `owner`/`profile`/`purpose`, `max_cost_usd`, `cloud adopt`, `cloud reap`, DuckDNS.
- **`src/service.rs`:** validación `validate_service_name` (`[a-zA-Z0-9:_.-]+`), soporte `custom_service_name` en unidades `systemd` (`ExecStartPre=-` multi-puerto) y Windows Task Scheduler XML (`BootTrigger` + `S4U`), `render_service_summary`, `check_install_service_profile_conflict` (`-32002` + `hint`), `service_exists_with_name`, `uninstall_service_with_name`, `cleanup_conflicting_agent_profile_services`.
- **`scripts/setup_maint_ssh.sh` + `scripts/tetherctl-edit-config.sh` + `scripts/setup_maint_jea.ps1`:** acceso de mantenimiento acotado a la conexión (`maint` en Linux con `sudoers.d/tether-maint` validado por `visudo -c` y wrapper de edición con `runuser` + `doctor --skip-network`; endpoint PowerShell JEA `ConstrainedLanguage` en Windows).
- **`scripts/validate_deployment.sh`:** validación pre-despliegue de 12 puntos en Linux con soporte `--service-name`, `--data-dir`, `--profile` y `--json` (códigos de salida `0`/`1`).
- **`src/tui.rs`:** TUI completa (`v0.5.4`): barra superior inteligente (`VPS: ...` vs `Costo`/`TTL` y `Controlador · X/Y OK`), tarjeta contextual dual (`Estado del Enlace y VPS` vs `Instancia Cloud`), columnas en español, `Sparkline` coherente ante fallos, panel `Registros` estilo consola (nuevos abajo `▶` con auto-scroll que se pausa al subir y se reactiva al volver al final/`G`/`End`), limpieza ANSI (`strip_ansi_sequences` en `src/health.rs`) y traducción `humanize_log_message`, visor `DiagViewer` en español con veredicto y resumen de red, paleta `:`, `a` attach, `E` remediación remota, `I` gestor de servicios, `D` doctor, `R` reporte, `n`/`e` formularios, `P` pánico.

---

## 4. Pitfalls técnicos y lecciones aprendidas (CI y Laboratorio)
- **Entorno local vs CI GitHub Actions:** en este entorno local pueden no estar instalados `clippy` ni `rustfmt`, mientras que GitHub Actions ejecuta `cargo clippy --all-targets -- -D warnings` y `cargo test --locked` en `ubuntu-latest` y `windows-latest`:
  - Sincronizar siempre `Cargo.lock` antes de hacer push si cambia `Cargo.toml`.
  - Evitar devolver structs grandes (`RpcResponse` >= 152 bytes) como variante `Err` (`clippy::result_large_err` → usar `Option<RpcResponse>`).
  - En tests/structs evitar mutar campos tras `Default::default()` (`clippy::field_reassign_with_default` → usar `Struct { field: v, ..Default::default() }`).
  - Usar `#[allow(unused_mut)]` cuando una variable solo se muta dentro de `#[cfg(target_os = "linux")]` y no en Windows/macOS.
  - Revisar `else if` en vez de `else { if ... }` (`collapsible_else_if`) y mantener funciones con `<= 7` parámetros.
- **Ubuntu 24.04/26.04 en VPS:** `ssh.socket` ignora puertos extra añadidos en `/etc/ssh/sshd_config.d/`; hay que ejecutar `systemctl disable --now ssh.socket && systemctl enable --now ssh.service`.
- **`authorized_keys` restringido:** si falta `permitlisten="127.0.0.1:<control_port>"`, el túnel de datos `-R 9000` sube pero el agente `-R 9010` es rechazado silenciosamente.
- **Servicios `SYSTEM` / `S4U` en Windows y Linux:** no usar `~` en `identity_file` o `known_hosts_file`; usar rutas absolutas (`/etc/tetherctl/keys/id_ed25519` o `C:\\tetherctl\\keys\\id_ed25519`) y variables de entorno de máquina (`setx /M` o drop-in `systemd`).
- **Expansión de `$var` en `powershell -Command "..."` en Windows:** jamás generar `powershell -Command "$s = ...; & $s ..."` con comillas dobles cuando el usuario está ya en PowerShell (`PS C:\...>`), pues el PowerShell padre expande `$s` a vacío antes de invocar al hijo. Usar rutas directas (`"$env:TEMP\install-tetherctl.ps1"`) sin variables intermedias o comillas simples `'...'`.
- **Slicing UTF-8 seguro en Rust:** jamás hacer `&s[..len]` ni `&s[a..b]` sobre texto en español o logs arbitrarios usando longitudes en bytes de palabras ASCII (ej. `"Sesión"` tiene `'ó'` en bytes `4..6` y `"ERROR".len() == 5`, lo que provoca panic inmediato). Usar siempre `s.get(..len)` / `s.get(a..b)`.
- **Códigos ANSI en `logs/tetherctl.log` y `systemd --user` en `diag`:** `tracing_subscriber::fmt()` en modo no-TUI escribe secuencias ANSI si no se llama `.with_ansi(false)`, corrompiendo logs en disco y TUI; además `collect_service_snapshot` debe intentar `--user` cuando `--system` devuelve `could not be found` para mostrar controladores persistentes como `tetherctl-guajira-local.service`.
- **Suma flotante vacía (`-0.0`) en Rust:** `[].into_iter().sum::<f64>()` o sumas de cero negativo pueden producir `-0.0`, que se formatea como `$-0.0000`; usar siempre `sanitize_display_cost` (`if !cost.is_finite() || cost <= 0.0 { 0.0 } else { cost }`) antes de mostrar dinero en UI/reportes.
- **Doble supervisor (`--agent` + `--profile <p>`):** `tetherctl agent` auto-inicia todos los perfiles de `[agent].profiles`; instalar además `install-service --profile <p>` creaba dos supervisores compitiendo por el mismo `remote_bind` (`ExitOnForwardFailure: tcpip-forward rechazado`) y sobrescribiendo `state/<p>.json`. Resuelto íntegramente en `v0.5.0` junto a las 8 fricciones de despliegue (`setup`, `setup-controller`, lockfile `state/<p>.lock`, `-32002` + `hint`, `stderr_tail`, hidratación de `control_channel_connected`, `--dry-run` resumido, y one-liners de `PATH` en instaladores).
- **Cambio de interfaz Ethernet ↔ Wi-Fi con `ClientAliveInterval 0` en VPS:** cuando un endpoint cambia de red sin enviar `FIN`/`RST`, si el `sshd` del VPS tiene `ClientAliveInterval 0` mantiene viva indefinidamente la sesión vieja como zombi reteniendo `:9000` y `:9010`, haciendo que el endpoint reintentando reconectar sea rechazado. Solución obligatoria en VPS: `ClientAliveInterval 15` y `ClientAliveCountMax 3` (`sshd -t && systemctl reload ssh`).
- **`sudo-rs` en Ubuntu 25.10+/26.04+ (`ubuntu-latest` CI):** la implementación moderna `sudo-rs` (`visudo`) rechaza con error de sintaxis tanto `Defaults !requiretty` (`unknown setting: 'requiretty'`) como cualquier comodín `*` en argumentos de comandos (`wildcards are not allowed in command arguments`). En `/etc/sudoers.d/tether-maint` usar únicamente rutas exactas sin `*` ni `requiretty`, y resolver archivos dinámicos (`*.lock`/`*.json` por perfil) vía `tetherctl repair --yes`.

---

## 5. Backlog priorizado para futuras versiones (`v0.5.0+`)
1. **Binarios ARM64 en Releases (`aarch64-unknown-linux-musl`):** para Raspberry Pi / mini-PC Linux de bajo consumo por Ethernet.
2. **Failover multi-VPS (`ssh_hosts = [...]`):** conmutación automática a un segundo VPS si cae el principal.
3. **Más proveedores cloud / DNS:** Hetzner Cloud, DigitalOcean y Cloudflare DNS dinámico.
4. **Pruebas E2E reales en CI:** levantar un contenedor Docker con `sshd` real en GitHub Actions para probar `agent` ↔ `remote` ↔ `attach --wait` y cortes de red en vivo.
5. **Alertas proactivas (Webhook / Telegram / Discord):** aviso si un endpoint cae > N minutos o llega al 75%/90% del presupuesto.
6. **Mantenimiento RPC acotado (`v0.6.0` propuesta):** verbos JSON-RPC `files_ls`, `file_show`, `file_backup`, `file_restore`, `file_delete` (acotados a `resolve_base_data_dir()`), `remote repair`, `remote rotate-log` e indicador de *drift* en la TUI.
