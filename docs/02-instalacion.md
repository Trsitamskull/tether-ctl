# Capítulo 2 — Instalación en Linux y Windows

`tetherctl` es **un solo archivo ejecutable estático**: no necesitas instalar Python, Node, Git Bash ni `ssh.exe`.

---

## 1. Instalación recomendada en 1 comando (con verificación SHA-256)

Los scripts instaladores descargan el paquete oficial desde GitHub Releases, **verifican obligatoriamente su firma `SHA256SUMS.txt`**, configuran la ruta y nunca sobrescriben un `tether.toml` existente.

### Linux (`x86_64`)

**Instalación para tu usuario (`~/.local/bin/tetherctl`, sin `sudo`):**
```bash
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh
```

**Instalación global en el sistema (`/usr/local/bin/tetherctl`, recomendado para servicios `--system`):**
```bash
curl -fsSL https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.sh | sh -s -- --system
```

**Comprobar que quedó listo:**
```bash
tetherctl --version
tetherctl --help
```
*(Si acabas de instalarlo para tu usuario y dice `command not found`, ejecuta `export PATH="$HOME/.local/bin:$PATH"` o abre una terminal nueva).*

---

### Windows 10 / 11 (`x86_64`, PowerShell / Windows Terminal)

> **Consejo visual:** usa **Windows Terminal** (viene preinstalada en Windows 11 o gratis en Microsoft Store) para ver los bordes redondeados y las gráficas de la TUI con total nitidez.

**Instalación para tu usuario (`%LOCALAPPDATA%\Programs\tetherctl\tetherctl.exe`):**
```powershell
irm https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1 | iex
```

**Instalación global en `C:\tetherctl\` (recomendado para servicios en segundo plano sin sesión):**
Abre PowerShell **como Administrador** y ejecuta:
```powershell
$script = Join-Path $env:TEMP "install-tetherctl.ps1"
Invoke-WebRequest -UseBasicParsing "https://github.com/Trsitamskull/tether-ctl/releases/latest/download/install.ps1" -OutFile $script
& $script -System
```
Después abre una **ventana nueva** de PowerShell y verifica:
```powershell
tetherctl --version
```

---

## 2. Paquetes nativos para Linux (`.deb` y `.rpm`)

Si prefieres gestionar `tetherctl` con el gestor de paquetes de tu distribución:

### Ubuntu / Debian (`.deb`)
```bash
VER="0.4.0"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl_${VER}_amd64.deb"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo dpkg -i "tetherctl_${VER}_amd64.deb"
tetherctl --version
```

### Fedora / RHEL / Rocky (`.rpm`)
```bash
VER="0.4.0"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/tetherctl-${VER}-1.x86_64.rpm"
curl -fsSLO "https://github.com/Trsitamskull/tether-ctl/releases/download/v${VER}/SHA256SUMS.txt"
sha256sum -c --ignore-missing SHA256SUMS.txt
sudo dnf install -y "./tetherctl-${VER}-1.x86_64.rpm"
tetherctl --version
```

---

## 3. Instalación offline (sin Internet, usando una USB)

Si vas a instalar en un equipo sin acceso directo a GitHub:
1. Descarga en otra máquina `tetherctl-linux-x86_64.tar.gz` (o `.zip`), `SHA256SUMS.txt`, `install.sh` (o `install.ps1`) y cópialos a una carpeta `/media/usb/tetherctl/`.
2. Ejecuta apuntando a esa carpeta:
   - **Linux:**
     ```bash
     sudo sh /media/usb/tetherctl/install.sh --from-dir /media/usb/tetherctl --system
     ```
   - **Windows (PowerShell Administrador):**
     ```powershell
     & "E:\tetherctl\install.ps1" -FromDir "E:\tetherctl" -System
     ```

---

## 4. Permisos de llaves SSH y exclusión en Windows

### En Linux
```bash
chmod 700 ~/.ssh
chmod 600 ~/.ssh/id_ed25519
```
*(Si usas ruta de sistema para servicios `--system`: `/etc/tetherctl/keys/id_ed25519` con `chmod 600`).*

### En Windows
Windows ignora `chmod`, así que debes restringir lectura de tu llave con `icacls` (y añadir exclusión si Defender bloquea el ejecutable descargado):
```powershell
Unblock-File C:\tetherctl\tetherctl.exe
# Si usarás servicios en segundo plano:
Add-MpPreference -ExclusionPath C:\tetherctl
icacls C:\tetherctl\keys\id_ed25519 /inheritance:r /grant:r "SYSTEM:(R)" "$($env:USERNAME):(R)"
```

---

## 5. Compilar desde el código fuente (opcional)

Útil si quieres compilar tú mismo o estás en una arquitectura distinta (como Raspberry Pi ARM64):

- **Linux (`git` + `gcc` + Rust `stable`):**
  ```bash
  git clone https://github.com/Trsitamskull/tether-ctl.git
  cd tether-ctl
  cargo build --release
  sudo install -m 0755 target/release/tetherctl /usr/local/bin/tetherctl
  ```
- **Windows (PowerShell + Visual Studio Build Tools C++ + Rust `stable`):**
  ```powershell
  git clone https://github.com/Trsitamskull/tether-ctl.git
  cd tether-ctl
  $env:RUSTFLAGS = "-C target-feature=+crt-static"
  cargo build --release --target x86_64-pc-windows-msvc
  New-Item -ItemType Directory -Force -Path "C:\tetherctl" | Out-Null
  Copy-Item target\x86_64-pc-windows-msvc\release\tetherctl.exe C:\tetherctl\tetherctl.exe
  ```

---

## 6. Actualizar y desinstalar

- **Actualizar:** vuelve a correr el mismo comando de instalación; reemplaza solo el ejecutable y respeta tu `tether.toml`.
- **Desinstalar limpiamente:**
  1. Detén y elimina servicios si los instalaste:
     ```bash
     tetherctl uninstall-service --profile <nombre> [--system]
     tetherctl uninstall-service --agent [--system]
     ```
  2. (Opcional) Borra estados y logs locales (no toca VPS cloud): `tetherctl clean --all --yes`.
  3. Borra el binario:
     - **Linux (`.tar.gz`/`install.sh`):** `sh install.sh --uninstall` (o `--system`)
     - **Linux (`.deb`/`.rpm`):** `sudo apt remove tetherctl` o `sudo dnf remove tetherctl`
     - **Windows:** `& "$env:LOCALAPPDATA\Programs\tetherctl\install.ps1" -Uninstall` (o `-System`)

---

**Anterior:** [← Capítulo 1](01-conceptos-basicos.md) | **Siguiente:** [Capítulo 3 — Guía visual completa de la TUI →](03-guia-tui.md)
