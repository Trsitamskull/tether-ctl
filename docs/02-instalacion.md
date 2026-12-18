# Capítulo 2 — Instalación paso a paso en Windows y Linux

`tetherctl` es **un único archivo ejecutable estático**: no necesitas instalar Python, Node, Git Bash ni `ssh.exe`.
A continuación tienes instrucciones **probadas y paso a paso** para cada consola de Windows (**PowerShell**, **CMD**, **Git Bash**) y cada distribución de Linux.

---

## 1. Instalación en Windows 10 / 11 / Server (`x86_64`)

> **¿Qué consola usar para la TUI?** Para ver colores, bordes redondeados y gráficas con nitidez se recomienda **Windows Terminal** (preinstalada en Windows 11 o gratis en Microsoft Store). El binario funciona igual en PowerShell, CMD o Git Bash.

### Opción 1A — PowerShell 5.1 / PowerShell 7 / Windows Terminal (recomendada)

El instalador oficial `install.ps1` descarga el ZIP, **verifica `SHA256SUMS.txt` con `Get-FileHash`**, ejecuta `Unblock-File`, actualiza tu `PATH` sin duplicados y funciona aunque tu equipo esté usando PowerShell clásico (`5.1`) o moderno (`7+`).

#### Instalación para tu usuario (`%LOCALAPPDATA%\Programs\tetherctl\tetherctl.exe`, no requiere Administrador)
1. Abre **PowerShell** (o Windows Terminal).
2. Pega y ejecuta este comando completo (incluye `Tls12` para evitar errores TLS en PowerShell 5.1):
   ```powershell
   [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
   irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex
   ```
3. Verifica que responde:
   ```powershell
   tetherctl --version
   ```
   *(Nota: `install.ps1` añade la ruta al registro del usuario/sistema y al final imprime un one-liner listo para copiar si tu ventana de consola todavía no actualizó `$env:Path`: `$env:Path = [Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [Environment]::GetEnvironmentVariable("Path","User")`.)*

#### Instalación global en `C:\tetherctl\` (OBLIGATORIA si usarás servicios en segundo plano sin sesión / `S4U`)
1. Abre **PowerShell como Administrador** (clic derecho en el menú Inicio → *Terminal (Administrador)* o *Windows PowerShell (Administrador)*).
2. Descarga y ejecuta con `-ExecutionPolicy Bypass` (sin variables intermedias ni comillas anidadas; `-System` además aplica por defecto `Add-MpPreference` para excluir `C:\tetherctl` en Windows Defender salvo que pases `-NoDefenderExclusion`):
   ```powershell
   [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile "$env:TEMP\install-tetherctl.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\install-tetherctl.ps1" -System
   ```
   > **Nota sobre PowerShell:** si ya estás dentro de `PS C:\...>`, **nunca** metas `$variable` dentro de `powershell -Command "..."` con comillas dobles, porque el PowerShell padre vacía `$variable` antes de pasarla (error `= : El término '=' no se reconoce`). Usa rutas directas como `"$env:TEMP\install-tetherctl.ps1"` o comillas simples `'...'`.
3. Cierra o abre una ventana nueva de Windows Terminal y verifica:
   ```powershell
   C:\tetherctl\tetherctl.exe --version
   ```

---

### Opción 1B — Símbolo del sistema (`CMD` / `cmd.exe`)

#### Método automático desde CMD (invoca el instalador verificado)
- **Para tu usuario (CMD normal):**
  ```bat
  powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
  ```
- **Global en `C:\tetherctl\` (CMD abierto como Administrador):**
  ```bat
  curl.exe -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 -o "%TEMP%\install-tetherctl.ps1" && powershell -NoProfile -ExecutionPolicy Bypass -File "%TEMP%\install-tetherctl.ps1" -System
  ```

#### Método manual 100% CMD (usando herramientas integradas de Windows 10/11: `curl.exe`, `certutil`, `tar.exe`)
1. Crea carpeta temporal y descarga ZIP + checksums:
   ```bat
   mkdir "%TEMP%\tetherctl-dist" 2>nul
   curl.exe -fsSL "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-windows-x86_64.zip" -o "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip"
   curl.exe -fsSL "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt" -o "%TEMP%\tetherctl-dist\SHA256SUMS.txt"
   ```
2. Verifica el hash SHA-256 (compara ambos resultados visualmente; deben ser idénticos):
   ```bat
   certutil -hashfile "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip" SHA256
   findstr /i "tetherctl-windows-x86_64.zip" "%TEMP%\tetherctl-dist\SHA256SUMS.txt"
   ```
3. Descomprime en `C:\tetherctl\` con `tar.exe` nativo de Windows:
   ```bat
   mkdir C:\tetherctl 2>nul
   tar.exe -xf "%TEMP%\tetherctl-dist\tetherctl-windows-x86_64.zip" -C C:\tetherctl
   C:\tetherctl\tetherctl.exe --version
   ```
4. **Solo desde `cmd.exe`** (no ejecutar desde PowerShell), añade `C:\tetherctl` al `PATH` **sin usar `setx PATH "%PATH%;..."`** *(en CMD `setx` trunca a 1024 caracteres y mezcla variables de sistema y usuario; en PowerShell usa `[Environment]::SetEnvironmentVariable` directamente)*:
   ```bat
   powershell -NoProfile -Command "$p=[Environment]::GetEnvironmentVariable('Path','User'); if($p -notlike '*C:\tetherctl*'){[Environment]::SetEnvironmentVariable('Path',($p.TrimEnd(';')+';C:\tetherctl'),'User')}"
   ```

---

### Opción 1C — Git Bash en Windows (`MINGW64`)

> **Importante:** en Git Bash, `install.sh` **no aplica** porque está hecho para Linux (`uname -s == Linux`). Usa alguno de estos dos métodos nativos para Windows:

#### Método rápido desde Git Bash (llama a `install.ps1` protegiendo flags de MSYS)
```bash
MSYS_NO_PATHCONV=1 powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex"
```
*(Si instalas globalmente en `C:\tetherctl\`, abre Git Bash **como Administrador** y añade `-System` dentro del comando).*

#### Método manual en Git Bash (con `curl`, `sha256sum` y `unzip`)
```bash
mkdir -p /tmp/tetherctl-dist && cd /tmp/tetherctl-dist
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-windows-x86_64.zip
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt
grep "tetherctl-windows-x86_64.zip" SHA256SUMS.txt | sha256sum -c -

DEST="${LOCALAPPDATA}/Programs/tetherctl"   # o /c/tetherctl si prefieres global
mkdir -p "$DEST"
unzip -o tetherctl-windows-x86_64.zip -d "$DEST"
"$DEST/tetherctl.exe" --version
```
> **Nota visual en Git Bash clásico (mintty):** la ventana clásica de Git Bash usa un emulador diferente al de Windows; para usar la TUI ejecuta `winpty "$DEST/tetherctl.exe"` o ábrela en **Windows Terminal**.

---

### Permisos de llaves SSH, SmartScreen y Windows Defender
*(Si descargas manualmente el `.exe` o instalarás servicios en segundo plano (`S4U` / `--system`), puedes dejar que **`tetherctl setup --system`** haga estos pasos automáticamente, o ejecutarlos a mano:)*
```powershell
# 1. Quitar marca de descarga de Internet (evita advertencias SmartScreen):
Unblock-File -Path "C:\tetherctl\tetherctl.exe"

# 2. (Incluido en install.ps1 -System salvo -NoDefenderExclusion) Excluir C:\tetherctl en Defender:
Add-MpPreference -ExclusionPath "C:\tetherctl"

# 3. Restringir lectura de llave privada SSH (equivalente Windows a chmod 600):
New-Item -ItemType Directory -Force -Path "C:\tetherctl\keys" | Out-Null
icacls "C:\tetherctl\keys\id_ed25519" /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"
```
*(En Linux, `install.sh --system` incluye `--include-av-exclusion` por defecto para recordar `restorecon` en SELinux `Enforcing` o perfiles AppArmor; puedes omitirlo con `--no-av-exclusion`).*
*(Si Windows muestra el cuadro de **Windows Defender SmartScreen** al abrirlo por primera vez en modo gráfico, pulsa **Más información → Ejecutar de todas formas**, o usa `Unblock-File` / `install.ps1` que ya lo ejecuta).*

---

## 2. Instalación en Linux (`x86_64`)

### Opción 2A — Instalador automático `install.sh` (todas las distros Linux `x86_64`)

Verifica `SHA256SUMS.txt`, reemplaza el binario atómicamente (`.new` + `mv -f` para permitir actualizar aunque esté corriendo) y respeta cualquier `tether.toml` existente.

#### 1. Para tu usuario (`~/.local/bin/tetherctl`, sin `sudo`)
```bash
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh
```
Si al probar `tetherctl --version` dice `command not found`, añade `~/.local/bin` a tu shell:
- **Bash (`~/.bashrc`):** `echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc && source ~/.bashrc`
- **Zsh (`~/.zshrc`):** `echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc && source ~/.zshrc`
- **Fish:** `fish_add_path ~/.local/bin`

#### 2. Global en el sistema (`/usr/local/bin/tetherctl`, recomendado para servicios `systemd --system`)
```bash
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system
tetherctl --version
```

#### 3. Instalar una versión específica (`--version`)
```bash
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --version v0.4.0 --system
```

---

### Opción 2B — Paquete nativo `.deb` (Ubuntu / Debian / Linux Mint)
```bash
VER="0.4.0"
cd /tmp
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl_${VER}_amd64.deb"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"

# Verificación SHA-256 portable (filtra solo la línea del .deb):
grep "tetherctl_${VER}_amd64.deb" SHA256SUMS.txt | sha256sum -c -

sudo apt install -y "./tetherctl_${VER}_amd64.deb"   # o: sudo dpkg -i "tetherctl_${VER}_amd64.deb"
tetherctl --version
```

---

### Opción 2C — Paquete nativo `.rpm` (Fedora / RHEL / Rocky / AlmaLinux)
```bash
VER="0.4.0"
cd /tmp
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl-${VER}-1.x86_64.rpm"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"

grep "tetherctl-${VER}-1.x86_64.rpm" SHA256SUMS.txt | sha256sum -c -
sudo dnf install -y "./tetherctl-${VER}-1.x86_64.rpm"
tetherctl --version
```

---

### Opción 2D — Instalación manual desde `.tar.gz` (Arch, Alpine, openSUSE o sin `install.sh`)
```bash
mkdir -p /tmp/tetherctl-dist && cd /tmp/tetherctl-dist
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/tetherctl-linux-x86_64.tar.gz
curl -fsSLO https://github.com/Trsitamskull/tether-ctl/releases/latest/download/SHA256SUMS.txt
grep "tetherctl-linux-x86_64.tar.gz" SHA256SUMS.txt | sha256sum -c -
tar -xzf tetherctl-linux-x86_64.tar.gz
sudo install -m 0755 tetherctl /usr/local/bin/tetherctl
tetherctl --version
```

#### Permisos de llaves SSH en Linux
```bash
chmod 700 ~/.ssh && chmod 600 ~/.ssh/id_ed25519
# Si instalas servicios --system (modo clásico):
sudo mkdir -p /etc/tetherctl/keys && sudo chmod 700 /etc/tetherctl/keys
sudo chmod 600 /etc/tetherctl/keys/id_ed25519

# O modo estándar FHS + hardening (`v0.5.2`):
sudo tetherctl --config ./tether.toml setup \
  --standard-paths --service-name tetherctl-lab1 \
  --token-file /tmp/agent.token.src --key-from ~/.ssh/id_ed25519 --system --yes
sudo scripts/validate_deployment.sh --service-name tetherctl-lab1
```

---

## 3. Instalación offline (sin Internet, desde memoria USB)

Descarga en un equipo con Internet el paquete de tu plataforma (`tetherctl-linux-x86_64.tar.gz` o `tetherctl-windows-x86_64.zip`), `SHA256SUMS.txt` y el script (`install.sh` o `install.ps1`) dentro de una carpeta `tetherctl/` en tu USB:

- **Linux (`--from-dir`):**
  ```bash
  sudo sh /media/usb/tetherctl/install.sh --from-dir /media/usb/tetherctl --system --yes
  tetherctl --version
  ```
- **Windows PowerShell Administrador (`-FromDir`):**
  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System
  C:\tetherctl\tetherctl.exe --version
  ```
- **Windows CMD Administrador (`-FromDir`):**
  ```bat
  powershell -NoProfile -ExecutionPolicy Bypass -File "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System
  ```

---

## 4. Compilar desde el código fuente (opcional — sirve también para ARM64 / Raspberry Pi)

- **Linux (`git` + `gcc` + Rust `>= 1.89`):**
  ```bash
  git clone https://github.com/Trsitamskull/tether-ctl.git
  cd tether-ctl
  cargo build --release --locked
  sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl
  ```
- **Windows (PowerShell + Visual Studio Build Tools C++ + Rust `>= 1.89`):**
  ```powershell
  git clone https://github.com/Trsitamskull/tether-ctl.git
  cd tether-ctl
  $env:RUSTFLAGS = "-C target-feature=+crt-static"
  cargo build --release --locked --target x86_64-pc-windows-msvc
  New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
  Copy-Item target\x86_64-pc-windows-msvc\release\tetherctl.exe C:\tetherctl\tetherctl.exe
  ```

---

## 5. Actualizar y desinstalar limpiamente

### Actualizar con un solo comando (`tetherctl update`)
Desde `v0.5.7`, `tetherctl` incluye un actualizador propio (alias `self-update`) que protege tu binario actual ante descargas corruptas o fallos:

1. **Comprobar sin modificar nada:**
   ```bash
   tetherctl update --check
   ```
2. **Actualizar a la última versión en GitHub Releases:**
   - Usuario local (`~/.local/bin/tetherctl` o `%LOCALAPPDATA%\tetherctl\tetherctl.exe`):
     ```bash
     tetherctl update
     ```
   - Instalación global del sistema (`/usr/local/bin/tetherctl` o `C:\tetherctl\tetherctl.exe`):
     ```bash
     sudo tetherctl update          # Linux
     # o en Windows PowerShell como Administrador:
     tetherctl update
     ```
3. **Qué garantías de seguridad aplica:**
   - Descarga `SHA256SUMS.txt` y valida el hash **SHA-256 en tiempo constante** antes de descomprimir.
   - Verifica rutas seguras dentro del `.tar.gz`/`.zip` (sin *path traversal*).
   - Escribe el binario nuevo en un archivo temporal, ejecuta una prueba automática `--version` **antes** del reemplazo y guarda respaldo (`.bak` en Linux, `.exe.old` en Windows) para hacer **rollback automático** si algo fallara tras el intercambio.
   - **Nunca toca** tu `tether.toml`, llaves SSH, `agent.token`, ni `state/`.
4. **Opciones útiles:**
   - `--version v0.5.7`: instala una versión exacta.
   - `--from-dir <carpeta>` + `--yes`: actualiza **sin Internet** (por ejemplo desde una memoria USB que contenga `SHA256SUMS.txt` y el `.tar.gz`/`.zip`).
   - `--force`: reinstala aunque ya tengas la misma versión.
   - `--json`: salida estructurada (en actualizaciones reales exige `--yes`).
5. **Reiniciar servicios tras actualizar:** actualizar reemplaza el archivo en disco; si tienes un servicio `systemd` o tarea de Windows corriendo en memoria, reinícialo para que cargue la nueva versión (`systemctl --user restart ...`, `sudo systemctl restart ...` o `Restart-ScheduledTask -TaskName TetherCtl-Agent`).
6. **Actualizar un endpoint remoto en campo sin viajar (`remote update` y `maint`/JEA):**
   - Si el endpoint remoto ya corre `v0.5.7+` con `allow_remote_admin = true`:
     ```bash
     tetherctl remote --endpoint <nombre> update --check
     tetherctl remote --endpoint <nombre> update --yes
     ```
     El agente descarga la release oficial verificada con `SHA256SUMS.txt` (nunca acepta URLs personalizadas), aplica rollback si falla y sale limpiamente con código `75` para que `systemd` (`Restart=always`, ~5s) o el Programador de Tareas de Windows (`RestartOnFailure`) recargue el nuevo binario con todos sus perfiles.
   - Si usas el usuario acotado `maint` (Linux) o PowerShell JEA (Windows): también permiten `sudo tetherctl update --yes` e `Invoke-TetherUpdate`.

*(Alternativamente, siempre puedes volver a ejecutar `install.sh` / `install.ps1`, lo cual también reemplaza solo el binario conservando `tether.toml`.)*

- **Desinstalar limpiamente:**
  1. Si instalaste servicios persistentes, quítalos primero:
     ```bash
     tetherctl uninstall-service --profile <nombre> [--system]
     tetherctl uninstall-service --agent [--system]
     ```
  2. (Opcional) Borra estados y logs locales (no afecta VPS cloud): `tetherctl clean --all --yes`.
  3. Elimina el binario según cómo lo instalaste:
     - **Linux (`install.sh` usuario / `--system`):**
       ```bash
       curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --uninstall
       # O global:
       curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --uninstall --system
       ```
     - **Linux (`.deb` / `.rpm`):** `sudo apt remove tetherctl` o `sudo dnf remove tetherctl`
     - **Windows PowerShell (usuario / `-System` como Admin):**
       ```powershell
       [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile "$env:TEMP\uninstall-tetherctl.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\uninstall-tetherctl.ps1" -Uninstall
       # Si instalaste en C:\tetherctl, añade -System al final de la línea en PowerShell Administrador.
       ```

---

**Anterior:** [← Capítulo 1](01-conceptos-basicos.md) | **Siguiente:** [Capítulo 3 — Guía visual completa de la TUI →](03-guia-tui.md)
