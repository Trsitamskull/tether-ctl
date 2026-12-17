# Capítulo 8 — Solución de problemas (Troubleshooting) y FAQ

Usa este capítulo como guía rápida cuando veas un error rojo en la TUI, en `doctor`, en `diag` o en consola.

---

## 1. Tabla rápida: Síntoma → Qué significa → Cómo se arregla

| Mensaje o síntoma | Causa más común | Solución paso a paso |
| --- | --- | --- |
| **`link` DOWN o sin concesión DHCP** | Cable Ethernet desconectado, roto o puerto de pared apagado | Revisa luz LED de red y ejecuta `tetherctl diag show --latest` (`ip -br link`, `ethtool`). Sin enlace físico no hay remediación remota posible. |
| **Enlace Ethernet UP pero todo hace timeout (`vps_ssh_port` y `target_tcp` FAIL)** | El switch de la sede exige **802.1X / Port Security** o dejó el puerto en una VLAN de invitados | Revisa `nmcli device status` en el snapshot `diag`; coordina autorización de puerto/VLAN en la sede y prueba primero `curl` local desde el Linux. |
| **`dns_internal` FAIL (`NXDOMAIN`), pero la IP directa funciona** | DNS split-horizon interno no resolvió en ese segmento | **En remoto (o TUI `E`):** `tetherctl remote set-local-bind --profile <p> --bind <IP>:<PORT> --yes` + `reload-config`. |
| **`vps_ssh_port` FAIL / Timeout hacia `<VPS_IP>:<SSH_PORT>`** | Firewall del sitio bloquea puerto `22`/`443` o falta regla en el VPS | Prueba `tunnel_ports = [8080, 8443, 2222, 443, 22]` (con `sshd` y `ufw allow` abiertos en el VPS + Firewall Group de Vultr). |
| **El VPS en Ubuntu 24.04/26.04 solo escucha en `22` aunque añadiste `Port 8080`** | `systemd` `ssh.socket` activa socket activation e ignora puertos extra en `sshd_config.d` | En el VPS: `sudo systemctl disable --now ssh.socket && sudo systemctl enable --now ssh.service && sudo systemctl restart ssh`. Verifica con `ss -tlnp \| grep sshd`. (`v0.3.1+` ya lo hace en `cloud create`). |
| **`remote: Canal de control rechazado en 127.0.0.1:9010`** | La línea en `/root/.ssh/authorized_keys` del VPS tiene `restrict,port-forwarding` pero olvidó `permitlisten` para el `control_port` (`9010`) | Añade `permitlisten="127.0.0.1:9010"` junto al puerto del túnel de datos (`permitlisten="127.0.0.1:9000"`). |
| **`ALERTA MITM / known_hosts` (`KeyChanged`)** | Se reinstaló o recreó el VPS reutilizando la misma IP pública | Confirma que el cambio de VPS fue tuyo y limpia la huella vieja: `tetherctl remote forget-host-key --host <VPS_IP> --yes` (o localmente `ssh-keygen -R "[<VPS_IP>]:<SSH_PORT>"`). |
| **`Token de autenticación inválido` (`-32001`) al usar servicio `systemd` o S4U** | El servicio arrancó sin leer `TETHER_AGENT_TOKEN` ni `TETHER_AGENT_TOKEN_FILE` | Linux clásico: `sudo systemctl edit tetherctl-agent` y añade `Environment="TETHER_AGENT_TOKEN=..."` (`chmod 600`). Modo `--standard-paths`: verifica `TETHER_AGENT_TOKEN_FILE=/var/lib/<service-name>/agent.token` (`chmod 600`). Windows: `[Environment]::SetEnvironmentVariable("TETHER_AGENT_TOKEN_FILE", "C:\\ProgramData\\<svc>\\agent.token", "Machine")`. |
| **`doctor`: `agent_token_file` FAIL (`Permisos inseguros` o `vacío`)** | El archivo `agent.token` o `TETHER_AGENT_TOKEN_FILE` tiene permisos distintos de `0600`/`0400` en Linux, ACL laxa en Windows o está vacío | Linux: `sudo chmod 600 /var/lib/<service-name>/agent.token`. Windows: `icacls C:\ProgramData\<svc>\agent.token /inheritance:r /grant:r "SYSTEM:(F)" "Administrators:(F)"`. Asegúrate de que contenga el token sin dejarlo vacío. |
| **`setup --standard-paths`: `ya contiene archivos ajenos... Usa --force`** | La carpeta destino `/var/lib/<service-name>/` ya existía sin marcador `.tetherctl-managed` | Elige otro nombre de entorno con `--service-name <otro>` (ej. `tetherctl-lab2`) o añade `--force` si deseas sobrescribir intencionalmente. |
| **`No existe la llave` al arrancar como servicio `SYSTEM` en Windows o Linux** | El `tether.toml` usa `~` (`~/.ssh/id_ed25519`); para `SYSTEM`/`root`, `~` apunta a otra carpeta | Usa **rutas absolutas**: `/etc/tetherctl/keys/id_ed25519` (Linux) o `C:\\tetherctl\\keys\\id_ed25519` (Windows). |
| **`Permission denied` al leer llave privada en Windows** | Permisos demasiado abiertos en el archivo `.ssh/id_ed25519` | En PowerShell: `icacls C:\tetherctl\keys\id_ed25519 /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"`. |
| **El servicio en Linux falla enseguida en `ExecStartPre`** | En versiones `< 0.5.1` faltaba `nc` (netcat) o el puerto único fallaba bloqueando `agent` y `[diag]` | En **`v0.5.1+`**, `ExecStartPre=-` prueba todos los `tunnel_ports` y **nunca bloquea** el arranque si falta `nc` o no hay red (permitiendo fallback y `[diag]` offline). Si usas `< 0.5.1`, instala `netcat-openbsd`/`nmap-ncat` o añade `ExecStartPre=` vacío en `override.conf`. |
| **El túnel por usuario se cierra cuando sales de SSH en Linux** | `systemd --user` se detiene al cerrar sesión si no hay linger | Ejecuta `sudo loginctl enable-linger "$USER"` o instala con `--system`. |
| **Windows Defender / SmartScreen bloquea `tetherctl.exe`** | Binario recién descargado con marca *Mark-of-the-Web* | `Unblock-File C:\tetherctl\tetherctl.exe` y `Add-MpPreference -ExclusionPath C:\tetherctl`. |
| **`= : El término '=' no se reconoce` / `Falta un argumento para 'OutFile'` en PowerShell** | Se ejecutó `powershell -Command "$var = ..."` con **comillas dobles** dentro de PowerShell: el shell padre vació `$var` | Evita variables y `-Command` anidado: `[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile "$env:TEMP\install-tetherctl.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\install-tetherctl.ps1" -System`. |
| **El túnel en `status --json` sale en `reconnecting` / `ExitOnForwardFailure: tcpip-forward rechazado para 127.0.0.1:<REMOTE_BIND_PORT>`, pero en el VPS `ss -tlnp` ya muestra el puerto escuchando** | Hay **dos supervisores** (p. ej. instalaste `--agent` con el perfil en `[agent].profiles` **y** además `--profile <p>`) o quedó una sesión `sshd` vieja ocupando el puerto en el VPS | 1) Desde `v0.5.0`, `status --json` ya muestra el detalle en `recent_errors[*].stderr_tail`, `install-service` rechaza perfiles duplicados (`-32002`) y `run_supervisor` usa `state/<p>.lock`. En versiones previas: `tetherctl uninstall-service --profile <p> --system` y deja solo `--agent`. 2) Si fue una sesión vieja en el VPS, revisa `ss -tlnp \| grep <REMOTE_BIND_PORT>` y termina el PID huérfano. |
| **El endpoint cambió de Ethernet ↔ Wi-Fi (o perdió red), volvió a conectarse, pero `remote` da `Timeout esperando handshake` y `curl` da timeout** | El **`sshd` del VPS** tiene `ClientAliveInterval 0` (por defecto en muchas imágenes): la sesión TCP vieja quedó medio-abierta (*zombi*) reteniendo `127.0.0.1:<REMOTE_BIND_PORT>` y `<CONTROL_PORT>` en el VPS, bloqueando las reconexiones | En el VPS añade `ClientAliveInterval 15` y `ClientAliveCountMax 3` en `/etc/ssh/sshd_config.d/99-tunnel.conf`, valida `sshd -t && systemctl reload ssh`, y mata **solo** los `sshd-session` zombis que retenían los puertos (`ss -tlnp \| grep -E ':(9000\|9010)'`). Con keepalive de servidor activo, futuros cambios Ethernet ↔ Wi-Fi se recuperan solos en <=45s. |
| **`attach --wait` agota el tiempo** | El remoto no está corriendo o empujando `remote_bind` | Revisa con `tetherctl remote status` y pulsa `s` (o `D` para ver por qué falla en el remoto); en el VPS comprueba `ss -tlnp \| grep <REMOTE_BIND_PORT>`. |
| **Error `-32002` o `deshabilitada` al usar `remote set-*` / `reload-config`** | Faltó `--yes` o `allow_remote_admin` está en `false` | Añade `--yes` al comando y asegúrate de tener `allow_remote_admin = true` en `[agent]` del remoto. |

---

## 2. Preguntas frecuentes de quien empieza (FAQ)

### ¿Si cierro la TUI (`q`) o cierro la terminal se caen mis túneles?
- Los túneles configurados como servicio del sistema (`install-service`, tecla `I` o `setup-controller --install-service`) **NO se detienen** al salir de la TUI ni al cerrar cualquier terminal, y se recuperan solos tras suspender o reiniciar el equipo (`systemd --user` habilita `loginctl enable-linger $USER` automáticamente en `v0.5.2`).
- Si en tu controlador externo ejecutaste `tetherctl attach --profile ...` o `tetherctl up --profile ...` directamente en una terminal sin servicio y cierras esa ventana, se cerrará tu puerto local `-L` (aunque el túnel `-R` del equipo interno en el VPS seguirá vivo). Para que tu controlador sea permanente sin usar `tmux`, ejecuta `tetherctl --config <ruta> install-service --profile <perfil-local> --yes`.

### ¿Puedo usar `tetherctl` sin tener cuenta de Vultr ni usar `[cloud]`?
**Sí.** La sección `[cloud]` es totalmente opcional. Si ya tienes cualquier VPS Linux con acceso SSH, simplemente omites `[cloud]` y pones la IP/puerto del VPS en `[agent]`, `[endpoints.<nombre>]` y `[profiles.<nombre>]`.

### ¿Necesito instalar Git Bash u OpenSSH cliente en Windows?
**No.** Por defecto (`backend = "russh"`), `tetherctl.exe` lleva su propio motor SSH escrito en Rust puro, por lo que funciona directo desde PowerShell, Windows Terminal o como tarea programada sin sesión de usuario.

### ¿Qué diferencia hay entre `doctor` y `diag`?
- **`doctor`** es una revisión en vivo de preflight (`PASS/WARN/FAIL`). Con `--skip-network` valida archivos locales sin red.
- **`diag`** guarda **automáticamente** en disco (`state/diag/`) una foto completa cuando ocurre un fallo (red, DNS, rutas, servicio, logs, checks) y te deja exportarla a un `.tar.gz`/`.zip` verificado con `SHA256SUMS.txt` para analizarla después sin Internet.

### ¿Si ejecuto `doctor` antes de entregar el Linux en la oficina y dice FAIL porque aún no veo la red de la otra sede, está mal?
Es completamente normal si lo ejecutas sin `--skip-network`! Antes de entregar un equipo preconfigurado debes correr **`tetherctl doctor --profile <p> --skip-network`**, que valida sintaxis, llaves, `known_hosts` y configuración local sin exigir conectividad al sitio de destino.

### ¿Dónde se guardan mis logs, estados y auditoría?
Por defecto en el directorio de datos local del usuario (o en `/var/lib/<service-name>` cuando usas `setup --standard-paths --system`, o donde indiquen `TETHER_DATA_DIR` / `TETHER_LOG_DIR` / `TETHER_STATE_DIR`):
- `state/<perfil>.json` (`0600`)
- `state/agent.json` (`0600`)
- `state/diag/<perfil>-*.json` (`0600`)
- `state/audit.log` (`0600`)
- `logs/tetherctl.log` (rotación automática `5 MiB × 3`)

---

**Anterior:** [← Capítulo 7: Cloud y seguridad](07-cloud-costos-y-seguridad.md) | **Siguiente:** [Capítulo 9 — Guía técnica para Agentes de IA →](09-guia-para-agentes-ia.md)
