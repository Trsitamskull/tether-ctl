# Capítulo 3 — Guía visual completa de la TUI (`tetherctl`)

Al ejecutar **`tetherctl`** sin argumentos (o **`tetherctl tui`**), entras en la interfaz visual interactiva a pantalla completa. Puedes hacer **prácticamente todo desde aquí** sin memorizar comandos largos.

> **Primer arranque sin archivos:** si todavía no tienes un `tether.toml`, la TUI **no da error**: abre automáticamente un asistente guiado (`Asistente: Nuevo perfil`) donde rellenas los datos campo por campo, se validan y se guardan listos para usar.

---

## 1. Anatomía de la pantalla (`v0.5.5`)

```text
╭──────────────────────────────────────────────────────────────────╮╭────────────────────────────────────╮
│ tetherctl v0.5.5  Perfil: lab-http · 2026-12-18 14:20:08 UTC     ││ Controlador · 1/1 OK · 2s          │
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
│ (si cae muestra [CAIDO] :9010) │╭─ Latencia HTTP (60 checks · actual: 24ms · mín 18 · prom 26 · máx 83) ╮
│                                ││ ▂▃▂▄▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃▂▂▃▂▄▂▃▂▃▂▁▂▃▂▄▃▂▃▂▅▃▂▃ │
╰────────────────────────────────╯╰──────────────────────────────────────────────────────────────────────╯
╭─ Registros [Consola ↓ · Auto-scroll · UTC · Nivel: TODOS] ─────────────────────────────────────────────╮
│   [14:19:58] INF Sesión SSH autenticada con VPS <VPS_IP>:8080 (modo local)                             │
│ ▶ [14:20:02] INF Túnel local listo: tu PC 127.0.0.1:8080 -> VPS 127.0.0.1:9000                         │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 LOCAL  [Tab] Panel · [:] Comandos · [j/k] Nav · [a] Attach · [h] Probar web · [D] Doctor · [?] Ayuda · [q] Salir
```

### Qué significa cada panel y cada indicador

1. **Barra superior izquierda:** muestra versión, perfil elegido, hora UTC y:
   - Si usas **VPS manual**, muestra `VPS: <host>:<puerto> (pers./efím.)`.
   - Si tienes instancias **Vultr Cloud gestionadas**, muestra `Costo: $... | TTL: ...`.
   - A la derecha, el badge de salud (`OK 200` en verde, `WARN` en amarillo, `SIN RESPUESTA` en rojo, `SIN SONDA` en gris).
2. **Barra superior derecha:** muestra **spinners animados** mientras ocurre una tarea larga (`attach`, crear VPS, `doctor`, RPC remoto), notificaciones rápidas ("toast"), o en reposo el estado de control:
   - En un endpoint con agente: `Canal ctrl: OK` / `CAIDO`.
   - En un controlador externo con `[endpoints.*]`: **`Controlador · X/Y OK`** (verde si todos responden, amarillo si parcial/sondeando, rojo si `0/Y`).
3. **Panel izquierdo arriba (`Perfiles`):** lista tus perfiles con etiqueta clara de modo y vida:
   - `(Local·Pers)` / `(Local·Efím)` = modo `local` (`-L`).
   - `(Inv·Pers)` / `(Inv·Efím)` = modo `reverse` (`-R`).
   - `[RUN]` / `[REC]` / `[OFF]` = activo / reconectando / detenido.
4. **Panel izquierdo abajo (`Endpoints`):**
   - **`Este equipo`**: todas tus teclas (`s`, `x`, `h`, `D`, `g`, `I`) actúan en tu máquina local.
   - **Cualquier endpoint remoto** (ej. `sede-remota`): muestra `[OK] nombre · HTTP · uptime` o `[CAIDO] nombre · :puerto`. Al seleccionarlo, el badge inferior cambia a **` REMOTO `** (magenta) y las teclas operan al equipo remoto a través del VPS.
5. **Panel derecho arriba (tarjeta dual contextual):**
   - **Con VPS manual:** título **`Estado del Enlace y VPS`** con mapa visual de ruta (`[Tu PC] ──► [VPS] ──► [Remoto]`), diagnóstico en español claro del problema o estado actual, URL objetivo y acciones sugeridas.
   - **Con Vultr Cloud gestionado:** título **`Instancia Cloud / Costo y TTL`** con `instance_id`, IP, región, plan, tags, tarifa/hora, aviso de cobro y barra `Gauge` (amarilla al 75%, roja al 90%).
6. **Panel derecho medio (`Túneles SSH` + `Latencia HTTP`):**
   - Tabla con columnas en español (`PERFIL`, `MODO`, `LOCAL`, `REMOTO`, `SSH`, `PID`, `ESTADO`, `CHECK`, `HTTP`, `ACTIVO`).
   - Gráfica **Sparkline** inteligente: si el último check falló, avisa **`actual: SIN RESPUESTA · último OK: Xms`** en amarillo en lugar de contradecir al badge rojo.
7. **Panel inferior (`Registros`):** funciona igual que una consola o terminal (**eventos antiguos arriba, eventos nuevos añadiéndose abajo** con indicador **`▶`**). Si estás al final, tiene **auto-scroll automático** con cada nuevo evento; si subes con `↑`/`k` o la rueda del ratón para leer historial anterior, **pausa el auto-scroll** (`PAUSADO X-Y/Total`) y se reanuda solo al bajar al final o pulsar **`G` / `End`**. Además limpia códigos ANSI y traduce los eventos técnicos a español claro.
8. **Barra inferior contextual:** fondo oscuro de alto contraste con badge ` LOCAL ` (cian) o ` REMOTO ` (magenta) y atajos en cian/gris según el panel enfocado.

---

## 2. Atajos rápidos y Paleta de Comandos (`:` o `Ctrl+P`)

### Navegación básica
- **`Tab` / `Shift+Tab`**: salta entre los 5 paneles (`Perfiles → Endpoints → Cloud → Túneles → Logs`). El borde **cian** marca dónde estás parado.
- **`↑` / `↓` o `j` / `k` o Rueda del ratón**: sube/baja en listas, logs o modales.
- **`Enter`**: abre la ficha detallada del perfil seleccionado.
- **`:` o `Ctrl+P`**: abre la **Paleta de Comandos** (escribe cualquier palabra como `attach`, `diag`, `remediar`, `service` o `reap` y pulsa `Enter`).
- **`?`**: muestra la ventana de ayuda rápida.
- **`q`**: salir (si hay túneles corriendo te pide confirmación; **salir de la TUI NO apaga tus túneles supervisados ni destruye servidores**).

### Tabla completa de acciones disponibles en la TUI

| Qué quieres hacer | Tecla rápida | Comando en Paleta (`:`) | Qué ocurre en Local vs Remoto |
| --- | --- | --- | --- |
| **Iniciar / Detener túnel** | `s` / `x` | `start` / `stop` | En Local inicia/para el perfil; en Remoto ordena `start`/`stop` por RPC |
| **Conectar esperando al remoto (`attach`)** | **`a`** | **`attach`** | Solo perfiles `local`: espera hasta 60s a que el VPS exponga `remote_bind`, abre `-L` y muestra la URL lista |
| **Sesión completa** | `S` | `session-start` | Crea VPS (si falta `[cloud]`), prepara SSH, abre túnel y prueba HTTP |
| **Probar salud HTTP/TCP** | `h` | `health` | Sonda local o `health` remota; actualiza Sparkline |
| **Diagnóstico rápido (`doctor`)** | `D` | `doctor` | Abre ventana `TODO OK` / `CON FALLOS` con nombres claros en español (`Tarjeta de red`, `Puerto SSH VPS`, etc.) |
| **Visor diagnóstico con pestañas (`diag`)** | **`g`** | **`diag`** | Abre **4 pestañas en español**: `[1] Resumen` (veredicto + checks) · `[2] Red y DNS` (resumen + interfaces/rutas + `ethtool` en interfaz UP) · `[3] Servicios y Logs` (`systemd --user`/system + logs limpios estilo consola) · `[4] Qué hacer` (`1-4`/`Tab`, **`e`** exporta `.tar.gz` / `diag pull`) |
| **Remediar endpoint remoto** | **`E`** | **`remote-edit`** | Formulario visual para cambiar `local_bind`, `health_url`, `tunnel_ports` o limpiar `known_hosts` del remoto con confirmación y `audit.log` |
| **Recargar / Reiniciar remoto** | — | `remote-reload` / `remote-restart` / `remote-restart-agent` | Recarga `tether.toml`, reinicia túnel o reconecta canal de control remoto (con confirmación) |
| **Sonda de destino y red remota** | — | `remote-probe` / `remote-network` | Inspecciona red interna, rutas, DNS y alcance al portal desde el endpoint remoto |
| **Ver logs remotos** | `L` | `remote-logs` | Trae últimas 80 líneas sanitizadas del agente remoto |
| **Gestor visual de servicios SO** | **`I`** | **`service-manager`** | Muestra vista previa exacta de `systemd` o XML Windows (`--dry-run`), permite cambiar tipo `[t]` y ámbito `[m]`, e **instalar `[i]` o quitar `[u]`** (Local o Remoto) |
| **Crear / Recrear / Destruir VPS Vultr** | `c` / `d` | `cloud-create` / `cloud-destroy` | Confirmación normal en Local; **doble confirmación** si es Remoto |
| **Limpiar huérfanas / DuckDNS** | — / `u` | `cloud-reap` / `cloud-dns` | Destruye VPS sin estado local o actualiza IP en DuckDNS |
| **Ver, copiar o guardar reporte** | `R` | `report` | Dentro del visor: **`y`/`c`** copia al portapapeles, **`w`** guarda `.md` + `.json` |
| **Crear o editar perfil en `tether.toml`** | `n` / `e` | `new-profile` / `edit-profile` | Formularios validados antes de guardar |
| **Limpiar estado/logs locales** | — | `clean` | Borra JSON/logs locales del perfil sin tocar el VPS |
| **Comprobar actualización** | — | `check-update` | Consulta GitHub Releases sin bloquear la UI y avisa si hay versión nueva (`tetherctl update`) |
| **Botón de Pánico** | `P` | `panic` | Detiene **todos** los túneles activos y destruye instancias efímeras |
| **Filtrar / Buscar / Auto-scroll logs** | `l` / `/` / `G` / `Ctrl+L` | — | Cambia nivel (`TODOS/INFO/WARN/ERROR`), busca texto, vuelve al final (`G`/`End` reactiva auto-scroll) o limpia vista |

---

## 3. Ejemplos guiados paso a paso solo con la TUI

### A. Conectarte a una sede remota y verificar el portal web (sin salir de la TUI)
1. Abre `tetherctl --config tether.toml`.
2. Pulsa **`Tab`** para pasar a **`Endpoints`** y elige **`sede-remota`** (`[OK]`).
3. Pulsa **`D`** para confirmar que dentro de la sede remota todo está en **`PASS`** (DNS interno, destino HTTP y salida al VPS).
4. Si el túnel de la sede estaba detenido, pulsa **`s`** para arrancarlo remotamente.
5. Vuelve a **`Perfiles`** (`Tab`), elige tu perfil local (ej. `lab-http`) y pulsa **`a`** (`attach`): verás el spinner *"attach esperando 127.0.0.1:9000..."* y al instante el aviso en verde con la URL lista (`http://127.0.0.1:8080/...`).
6. Abre esa URL en tu navegador o pulsa **`h`** para ver `200 OK` y la latencia en el **Sparkline**.

### B. Diagnosticar un fallo en el endpoint remoto y arreglarlo con `E`
1. En **`Endpoints`**, selecciona `sede-remota` y pulsa **`g`**.
2. En la ventana con 4 pestañas, navega con **`1`/`2`/`3`/`4`** o **`Tab`**:
   - Pestaña **1 (`Checks`)**: ves `[FAIL] dns_internal`.
   - Pestaña **2 (`Red & DNS`)**: ves que el DNS local no resolvió el hostname, pero tienes la IP interna.
   - Pestaña **4 (`Acciones`)**: te sugiere cambiar a IP fija o exportar paquete con **`e`**.
3. Cierra (`Esc`), pulsa **`E`** (`Remediar endpoint remoto`), escribe la IP interna en **`local_bind`** (ej. `<INTERNAL_TARGET_IP>:80`), pulsa **`Enter`**, revisa el resumen y confirma **`y`**.
4. `tetherctl` envía los cambios de forma segura, recarga `tether.toml` en el remoto y registra todo en `audit.log`.

### C. Dejar el servicio permanente configurado visualmente (`I`)
1. Selecciona el perfil (o pasa a `Endpoints` para hacerlo en el remoto).
2. Pulsa **`I`** (`service-manager`). Si el perfil ya figura dentro de `[agent].profiles`, el asistente selecciona automáticamente el tipo **`Agente`** y bloquea instalaciones redundantes de perfil suelto para no crear supervisores duplicados.
3. Usa **`t`** para alternar entre `Túnel (up)` / `Agente (agent)` / `Cloud Watchdog` y **`m`** para elegir `Sistema (--system)` o `Usuario`.
4. Lee el resumen superior y la vista previa exacta del archivo `systemd` o tarea de Windows que aparecerá en pantalla y pulsa **`i`** (o **`u`** para desinstalar).

---

**Anterior:** [← Capítulo 2: Instalación](02-instalacion.md) | **Siguiente:** [Capítulo 4 — Configuración de `tether.toml` →](04-configuracion-tether-toml.md)
