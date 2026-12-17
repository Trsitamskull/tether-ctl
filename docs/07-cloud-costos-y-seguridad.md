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
Si ya habías creado el VPS desde el navegador web de Vultr y quieres que `tetherctl` pueda gestionarlo o destruirlo al terminar sin volver a entrar al panel web:
```bash
tetherctl cloud adopt --profile <perfil> --instance-id <UUID_DE_VULTR>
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
   - Las acciones administrativas remotas (`reload-config`, `set-local-bind`, `set-profile-option`, `restart-*`, `install/uninstall-service`, `forget-host-key`) vienen **desactivadas por defecto** (`allow_remote_admin = false`).
   - Incluso si las habilitas con `allow_remote_admin = true`, cada llamada exige `--yes` (`confirmed: true`, sino devuelve `-32002`), pasa un **límite de tasa de 10 acciones/minuto**, valida los campos contra `remote_admin_allowlist` (nunca permite alterar llaves, `ssh_user` ni `token_env`) y escribe un registro inmutable en **`state/audit.log`** (permisos `0600`, líneas JSON rotativas).
5. **Validación atómica al recargar:** `reload-config` valida primero todo el nuevo `tether.toml`; si tiene algún error de sintaxis o campo inválido, **lo rechaza manteniendo intacta la configuración anterior**.
6. **Sanitización integral:**
   - `health` y `probe-target` nunca leen el cuerpo HTTP de la aplicación web y filtran todas las cabeceras excepto `Server`, `X-Powered-By` y `Content-Type` (nunca `Cookie`, `Set-Cookie`, `Authorization` ni tokens).
   - Todos los logs (`logs/tetherctl.log`, rotación `5 MiB × 3`), errores de UI, reportes Markdown/JSON y snapshots `diag` pasan por `sanitize_text`/`sanitize_url`.
   - Todos los archivos de estado, diagnóstico y auditoría se escriben de forma atómica (`.tmp` + rename) con permisos **`0600`** en Linux.

---

**Anterior:** [← Capítulo 6: Runbooks operativos](06-runbooks-escenarios.md) | **Siguiente:** [Capítulo 8 — Troubleshooting y Preguntas Frecuentes →](08-troubleshooting-y-faq.md)
