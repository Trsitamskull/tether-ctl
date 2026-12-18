# Capítulo 7 — Cloud automático (Vultr), costos y seguridad

---

## 1. Advertencia crítica sobre facturación cloud

> **AVISO IMPORTANTE: apagar un servidor cloud (`poweroff` / `Stop`) NO detiene el cobro por hora; ÚNICAMENTE destruir la instancia (`cloud destroy` / `cloud reap`) detiene el cobro.**

Por diseño, `tetherctl` te ayuda a evitar olvidos caros de tres maneras:
1. **Dos modos de vida explícitos por perfil:**
   - **Modo Efímero (`cloud_ttl_hours > 0` o `auto_destroy_on_stop = true`):** pensado para pruebas de algunas horas o 1–2 días. Puedes fijar un tope duro en dinero con `max_cost_usd = 2.00`. Cuando vence el TTL o se alcanza `max_cost_usd`, `cloud watchdog` detiene los túneles, destruye el VPS y deja rastro en `state/<perfil>.json`.
   - **Modo Persistente (`cloud_ttl_hours = 0`, `auto_destroy_on_stop = false`):** pensado para despliegues continuos de semanas o meses (por ejemplo el endpoint Linux conectado por Ethernet en una sede). Nunca se autodestruye; solo se elimina cuando tú ejecutas explícitamente `cloud destroy` (o `d` en la TUI).
2. **Barra visual de costo/TTL en la TUI:** cambia a **amarillo al 75%** y a **rojo al 90%** del presupuesto o tiempo restante.
3. **Limpieza de huérfanas (`cloud reap`):** si alguna vez perdiste los archivos de tu carpeta local o falló una creación anterior, `tetherctl cloud reap --prefix tether` busca en tu cuenta de Vultr instancias con ese prefijo que no están registradas localmente y te permite destruirlas de forma segura sin tocar tus VPS activos registrados.

### Etiquetado automático (`tags`)
Si defines en tu entorno `TETHER_OWNER="tu-equipo"` y `TETHER_PURPOSE="auditoria"`, `cloud create` envía automáticamente a Vultr los tags `["owner:...", "profile:...", "purpose:..."]`, visibles tanto en `cloud status` como en el panel Cloud de la TUI.

### Adoptar un VPS creado manualmente
Si creaste el VPS desde el navegador web de Vultr, `tetherctl` no lo muestra en `cloud status` ni en el panel **Cloud** de la TUI hasta que lo adoptes (sin apagarlo ni cortar el túnel):

1. Habilita y copia tu API Key en Vultr (**Account -> API**). Nunca la guardes en `tether.toml`.
2. Expórtala en tu terminal: `export TETHER_VULTR_API_KEY="<TU_API_KEY>"`.
3. Añade el bloque `[cloud]` en `tether.toml`:
   ```toml
   [cloud]
   provider = "vultr"
   api_key_env = "TETHER_VULTR_API_KEY"
   ssh_key_path = "~/.ssh/id_ed25519.pub"
   ```
   *(Con `cloud_ttl_hours = 0` y `auto_destroy_on_stop = false` en tu perfil, la instancia permanece persistente.)*
4. Busca el `instance_id` (UUID en la URL del panel de Vultr o vía `curl -s -H "Authorization: Bearer $TETHER_VULTR_API_KEY" https://api.vultr.com/v2/instances`) y ejecuta:
   ```bash
   tetherctl cloud adopt --profile <perfil> --instance-id <UUID_DE_VULTR>
   tetherctl cloud status
   # Al terminar la prueba:
   tetherctl cloud destroy --profile <perfil> --yes --force
   ```

---

## 2. Principios e invariantes de seguridad de `tetherctl`

`tetherctl` está diseñado para pruebas autorizadas en infraestructura propia o con permiso escrito, bajo un principio estricto de **superficie mínima**:

1. **Cero shell remota por SSH:** todas las sesiones usan el equivalente a `ssh -N` (únicamente reenvío de puertos `-L` o `-R`). No existe ningún mecanismo para ejecutar comandos libres de shell por SSH ni por JSON-RPC.
2. **Llaves endurecidas en VPS (`authorized_keys`):** al usar `cloud create`, el script `cloud-init` antepone automáticamente a tu llave pública:
   ```text
   restrict,port-forwarding,permitlisten="127.0.0.1:<puerto>"
   ```
   cubriendo los puertos configurados en `tunnel_ports`, el puerto de `remote_bind` y el `control_port` (`9010`). Es decir: esa llave **solo** puede hacer forwarding a esos puertos loopback y tiene prohibido abrir shell interactiva (`pty`), agente o X11.
3. **Sin contraseñas en `tether.toml`:** `#[serde(deny_unknown_fields)]` prohíbe campos no declarados. Los secretos viven únicamente en variables de entorno (`TETHER_AGENT_TOKEN`, `TETHER_VULTR_API_KEY`), en un archivo protegido con `0600`/ACL (`TETHER_AGENT_TOKEN_FILE` / `agent.token` creado por `setup --standard-paths`) o en el keyring del SO. **Orden de resolución:** `TETHER_AGENT_TOKEN` > `TETHER_AGENT_TOKEN_FILE` > keyring.
   - **Límites honestos de `--standard-paths` (`v0.5.2`):** aunque el modo `--standard-paths` ordena las rutas en `/var/lib/<service-name>/` (`C:\ProgramData\<service-name>\` en Windows), configura `TETHER_AGENT_TOKEN_FILE` y ajusta jitter (`15s`) y sondas HTTP (`60s`), **el protocolo SSH en el cable no cambia** (DPI clasifica el flujo como SSH) ni reemplaza autorizaciones institucionales de inventario, NAC/802.1X, EDR o cuentas legítimas.
4. **Canal de control con token en tiempo constante y `allow_remote_admin`:**
   - Toda conexión al puerto JSON-RPC exige primero `hello` con `protocol_version = "1.0"` y el token comparado en tiempo constante (si falla devuelve `-32001` y cierra).
   - Las acciones administrativas remotas (`reload-config`, `set-local-bind`, `set-profile-option`, `restart-*`, `install/uninstall-service`, `forget-host-key`, `remote update` / `self_update`) vienen **desactivadas por defecto** (`allow_remote_admin = false`). En `self_update`, el destino queda fijado al repositorio oficial `Trsitamskull/tether-ctl`, exige `SHA256SUMS.txt` en tiempo constante, ejecuta `--version` previo al reemplazo y aplica rollback automático antes de salir con código `75` para recargar el servicio.
   - Incluso si las habilitas con `allow_remote_admin = true`, cada llamada exige `--yes` (`confirmed: true`, sino devuelve `-32002`), pasa un **límite de tasa de 10 acciones/minuto**, valida los campos contra `remote_admin_allowlist` (nunca permite alterar llaves, `ssh_user` ni `token_env`) y escribe un registro inmutable en **`state/audit.log`** (permisos `0600`, líneas JSON rotativas).
5. **Validación atómica al recargar:** `reload-config` valida primero todo el nuevo `tether.toml`; si tiene algún error de sintaxis o campo inválido, **lo rechaza manteniendo intacta la configuración anterior**.
6. **Sanitización integral:**
   - `health` y `probe-target` nunca leen el cuerpo HTTP de la aplicación web y filtran todas las cabeceras excepto `Server`, `X-Powered-By` y `Content-Type` (nunca `Cookie`, `Set-Cookie`, `Authorization` ni tokens).
   - Todos los logs (`logs/tetherctl.log`, rotación `5 MiB × 3`), errores de UI, reportes Markdown/JSON y snapshots `diag` pasan por `sanitize_text`/`sanitize_url`.
   - Todos los archivos de estado, diagnóstico y auditoría se escriben de forma atómica (`.tmp` + rename) con permisos **`0600`** en Linux.

---

## 3. Acceso de mantenimiento acotado a la conexión (`maint` en Linux y JEA en Windows)

Cuando un laboratorio autorizado exige diagnosticar y reparar archivos de estado o configuración de un equipo en campo sin otorgar `root` completo ni añadir ejecución de shell a `tetherctl`, se aplica separación de privilegios a nivel del sistema operativo:

### Defensa en profundidad en Linux (`scripts/setup_maint_ssh.sh` + `scripts/tetherctl-edit-config.sh`)
1. **Aislamiento SSH (`98-tether-maint.conf`):** `Match User maint` prohíbe contraseñas, `AllowTcpForwarding no`, `X11Forwarding no`, `PermitTunnel no` y `AllowAgentForwarding no`.
2. **Allowlist estricta en `/etc/sudoers.d/tether-maint` (`0440`):**
   - Usa rutas exactas sin comodines `*` (ej. `/var/lib/tetherctl-lab1/`) para garantizar compatibilidad total tanto con `sudo` clásico como con **`sudo-rs`** (Ubuntu 25.10+/26.04+), evitando comodines amplios sobre `/var/lib/*/` o `/home/*`.
   - Prohíbe `rm -rf` sobre directorios; únicamente permite `rm -f` sobre archivos concretos (`known_hosts(.bak)`, `state/agent.json.bak`, `tetherctl.log.1..3`), delega la limpieza de `*.lock`/`*.json` dinámicos al comando nativo `tetherctl repair --yes` y habilita como respaldo `tetherctl update --check --json` / `tetherctl update --yes`.
   - Cada regla lleva un comentario que documenta exactamente qué falla de conexión resuelve.
3. **Por qué NO se permiten `nano`/`vim`/`vi`/`visudo` directos en `sudoers`:** un editor interactivo corriendo como `root` permite escapar a una shell completa (`:!sh` en `vim`, variables `EDITOR`/`BASH_ENV`).
   - En su lugar, `/usr/local/bin/tetherctl-edit-config` verifica ruta canónica (`realpath -m`) contra exactamente `tether.toml` y `override.conf`, rechaza symlinks, ignora variables de entorno cuando corre como `root`, **baja privilegios con `runuser` a `maint` para abrir `nano --restricted`**, valida `tether.toml` con `doctor --skip-network --json` (rechazando si falla o preservando `.bak`) e impide cambiar `ExecStart`/`User`/`Group` en `override.conf`.

### Equivalente en Windows (`scripts/setup_maint_jea.ps1`)
- Configura un endpoint PowerShell **JEA (`RestrictedRemoteServer` + `ConstrainedLanguage` + `RunAsVirtualAccount`)** llamado `TetherCtlMaint`.
- Expone únicamente 9 cmdlets acotados por ruta literal a `C:\ProgramData\<service-name>\` (incluyendo `Invoke-TetherRepair`, `Invoke-TetherRotateLog` e `Invoke-TetherUpdate` sin `-Recurse`, sin acceso a perfiles de usuario y sin `Invoke-Expression`). En operación normal se priorizan siempre los verbos nativos `tetherctl remote *`.

---

**Anterior:** [← Capítulo 6: Runbooks operativos](06-runbooks-escenarios.md) | **Siguiente:** [Capítulo 8 — Troubleshooting y Preguntas Frecuentes →](08-troubleshooting-y-faq.md)
