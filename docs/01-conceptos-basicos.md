# Capítulo 1 — Conceptos básicos (empieza aquí sin experiencia previa)

Este capítulo explica **de cero y sin tecnicismos innecesarios** qué es `tetherctl`, para qué sirve cada pieza y qué significan las palabras que verás en la pantalla.

---

## 1. ¿Qué problema resuelve `tetherctl`?

Imagina dos computadoras separadas por Internet:
1. Un **equipo interno** dentro de una oficina o sede (por ejemplo, una oficina en otra ciudad), que sí puede ver un sistema web interno de la institución (como un portal que solo funciona dentro de esa red), pero nadie desde fuera puede conectarse directamente a ese equipo porque hay firewalls y routers en medio.
2. Tu **equipo externo** (tu laptop personal con Linux o Windows), desde donde necesitas hacer una prueba de conectividad o verificar que ese portal interno responde bien.

En el medio ponemos un **VPS** (un servidor pequeño en la nube con IP pública que sí es accesible desde Internet). Como nadie puede entrar desde Internet hacia el equipo interno, **el equipo interno es quien sale hacia el VPS** y abre un "tubo cifrado" (**túnel SSH**) hasta él. Luego tú, desde tu laptop externa, te conectas al VPS y recoges ese túnel para ver el portal interno en tu propio navegador como si estuviera en tu propia computadora.

`tetherctl` automatiza todo ese proceso en un solo programa, con:
- **Reconexión automática** si se cae Internet o desconectan el cable Ethernet.
- **Vigilancia continua ("watchdog")**: si el túnel se queda "congelado", lo reinicia solo.
- **Consola visual (TUI)** para manejar todo sin memorizar comandos largos.
- **Control remoto (`agent` / `remote`)**: permite que manejes y diagnostiques el equipo interno desde tu laptop, sin pedirle al compañero de la otra sede que abra terminales.
- **Diagnóstico automático offline (`diag`)**: si la red del sitio falla y el equipo no logra conectarse, guarda automáticamente pistas técnicas sanitizadas en el disco para revisarlas luego con una USB.

---

## 2. El mapa mental de 3 piezas

```text
  [Equipo Interno]                  [VPS Relay (Puente)]                [Tu Equipo Externo]
  En la sede remota                 En Internet (IP pública)            Tu laptop (Linux/Win)
        │                                     │                                  │
        ├──► Túnel de CONTROL (-R :9010) ────►│◄─── Canal remote (-L) ──────────┤
        │    ("oye, ¿cómo estás?", "arranca") │                                  │
        │                                     │                                  │
        └──► Túnel de DATOS (-R :9000) ──────►│◄─── Salto local / attach (-L) ───┤
             hacia el portal interno          │                                  │
                                                                         http://127.0.0.1:8080
                                                                         (lo abres en tu navegador)
```

Piensa en el VPS como un **casillero postal** en el centro de la ciudad:
- El equipo interno **deja** allí dos cosas:
  1. Un teléfono interno de mantenimiento (**`control_port`**, normalmente puerto `9010`) para que puedas hablarle y darle órdenes seguras.
  2. El acceso reenviado al portal interno (**`remote_bind`**, normalmente `127.0.0.1:9000` dentro del VPS).
- Tú, desde tu laptop, conectas tu equipo al VPS para:
  1. Hablar por el canal de control (`tetherctl remote ...` o desde la TUI).
  2. Traer el portal del puerto `9000` del VPS a un puerto local de tu propia laptop (`127.0.0.1:8080`), para inspeccionarlo con tu navegador o con `curl`.

---

## 3. Local (`-L`) vs Inverso (`-R`): la regla de oro

Esta es la parte que más confunde al principio, pero con una regla simple nunca te equivocarás:

| Tipo | ¿Dónde lo ejecutas? | ¿Qué hace? | Qué significa `local_bind` | Qué significa `remote_bind` |
| --- | --- | --- | --- | --- |
| **`mode = "local"` (`-L`)** | En **tu equipo externo** (o cuando tú te conectas directo a un servidor) | **Trae** algo que vive en el VPS (puerto `9000`) hacia un puerto de tu laptop (`8080`) | Puerto que se abre **en tu laptop** (`127.0.0.1:8080`) | Origen **en el VPS** que quieres traer (`127.0.0.1:9000`) |
| **`mode = "reverse"` (`-R`)** | En el **equipo interno** de la sede | **Empuja** acceso hacia un servicio interno hacia el VPS (`9000`) | **Destino interno** al que llega el equipo de la sede (ej. `<INTERNAL_TARGET_IP>:80` o `<INTERNAL_HOSTNAME>:80`) | Puerto que se abre **en el VPS** (`127.0.0.1:9000`) |

> **Cuidado típico:** en `mode = "reverse"`, `local_bind` **NO** siempre es `127.0.0.1:8080`. Es el servidor interno al que ese equipo puede llegar por su red local o Ethernet (por ejemplo, un servidor web en otra IP de esa oficina: `172.31.x.x:80`).

---

## 4. Qué hace cada componente de seguridad

- **SSH (`russh` embebido):** toda la comunicación viaja cifrada. `tetherctl` usa **únicamente** la opción equivalente a `ssh -N` (solo reenvío de puertos). **Nunca abre una terminal remota** ni ejecuta comandos arbitrarios por SSH.
- **Llave SSH Ed25519 (sin contraseñas):** en lugar de escribir contraseñas (que tendrían que guardarse en archivos o escribirse a mano cada vez que se reinicia el equipo), usas un par de llaves:
  - **Llave privada (`id_ed25519`)**: vive **solo** en el equipo que conecta, con permisos bloqueados (`chmod 600` en Linux, `icacls` en Windows). Nunca se comparte.
  - **Llave pública (`id_ed25519.pub`)**: se copia en el archivo `~/.ssh/authorized_keys` del VPS para decirle *"deja entrar a quien tenga la llave privada correspondiente"*.
- **`known_hosts`:** es la "libreta de huellas digitales" de tus servidores. La primera vez anota la identidad del VPS; si algún día alguien intenta suplantar el VPS (ataque MITM), `tetherctl doctor` lo detecta al instante con `KeyChanged`.
- **`TETHER_AGENT_TOKEN`:** una contraseña larga aleatoria compartida solo entre el agente interno y tu equipo controlador. Se guarda en **variables de entorno** o en el llavero del sistema operativo, **nunca** dentro de `tether.toml`.
- **`systemd` (Linux) / Task Scheduler S4U (Windows):** hace que `tetherctl` arranque automáticamente cuando enciendes el computador, **incluso si nadie inicia sesión** y aunque nadie abra una ventana.

---

## 5. Glosario rápido (A–Z)

- **`agent`:** programa en segundo plano que corre en el equipo interno, abre su propio canal de control al VPS y escucha órdenes JSON-RPC autenticadas.
- **`attach`:** modo inteligente para perfiles `local` que **espera** hasta confirmar que el otro lado ya está empujando el túnel en el VPS antes de levantar tu túnel local.
- **`audit.log`:** historial cerrado (`0600`) de todas las acciones administrativas remotas ejecutadas contra el agente.
- **`Backoff` (con jitter):** cuando algo falla, espera `3s → 5s → 10s → 20s → 30s` (con ±20% de variación aleatoria) antes de volver a intentar para no saturar la red.
- **`diag`:** sistema de fotografía técnica ("snapshot") automática en disco cuando ocurre un fallo, pensada para revisar o llevar en USB si el equipo pierde totalmente Internet.
- **`doctor`:** chequeo previo ("preflight") que revisa configuración, llaves, DNS, puertos TCP, `known_hosts` y estado cloud en segundos. Con `--skip-network` funciona aunque aún no estés conectado a la red final.
- **Endpoint:** el nombre lógico que le das a una máquina remota controlada vía VPS (en `[endpoints.<nombre>]`).
- **Health check:** petición HTTP rápida (sin descargar la página completa ni guardar cookies) para confirmar si el portal objetivo responde (`200 OK`) y medir latencia en milisegundos.
- **Modo efímero vs persistente:**
  - *Efímero* (`cloud_ttl_hours > 0`): para pruebas cortas en VPS de Vultr que se autodestruyen solas al cumplir las horas o un tope de dólares (`max_cost_usd`).
  - *Persistente* (`cloud_ttl_hours = 0`): para equipos que deben quedarse conectados días, semanas o meses sin borrarse solos.
- **TUI (Text User Interface):** la interfaz gráfica dentro de la terminal (`tetherctl` sin argumentos) con paneles, colores, gráficas, ratón y modales.
- **Watchdog anti-zombi:** vigilante que cada `20` segundos comprueba si el túnel realmente responde; tras `3` fallos seguidos reinicia la conexión SSH sola.

---

**Siguiente capítulo:** [Capítulo 2 — Instalación en Linux y Windows →](02-instalacion.md)
