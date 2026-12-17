#!/usr/bin/env sh
# Instalador verificado (SHA-256) para tetherctl en Linux x86_64.
set -eu

REPO="Trsitamskull/tether-ctl"
VERSION="latest"
INSTALL_DIR=""
SYSTEM_SCOPE=0
FROM_DIR=""
UNINSTALL=0
AV_NOTE_MODE="auto"

usage() {
    cat <<'EOF'
Uso: install.sh [opciones]

Opciones:
  --version <tag>          Versión a instalar (ej. v0.5.0 o latest). Default: latest
  --dir <ruta>             Directorio destino del binario (default: ~/.local/bin o /usr/local/bin con --system)
  --system                 Instala en /usr/local/bin (usa sudo si no eres root)
  --from-dir <ruta>        Instala desde un directorio local con tetherctl-linux-x86_64.tar.gz y SHA256SUMS.txt
  --include-av-exclusion   Muestra recomendaciones SELinux/AppArmor al instalar (activo por defecto con --system)
  --no-av-exclusion        Omite recomendaciones SELinux/AppArmor
  --uninstall              Desinstala el binario tetherctl del directorio destino
  --yes                    Modo no interactivo
  -h, --help               Muestra esta ayuda
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            VERSION="${2:?Falta argumento para --version}"
            shift 2
            ;;
        --dir)
            INSTALL_DIR="${2:?Falta argumento para --dir}"
            shift 2
            ;;
        --system)
            SYSTEM_SCOPE=1
            shift
            ;;
        --from-dir)
            FROM_DIR="${2:?Falta argumento para --from-dir}"
            shift 2
            ;;
        --include-av-exclusion)
            AV_NOTE_MODE="on"
            shift
            ;;
        --no-av-exclusion)
            AV_NOTE_MODE="off"
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        --yes)
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: opción desconocida '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

OS=$(uname -s)
ARCH=$(uname -m)
if [ "$OS" != "Linux" ]; then
    echo "Error: este instalador soporta Linux (detectado: $OS)." >&2
    exit 1
fi
if [ "$ARCH" != "x86_64" ] && [ "$ARCH" != "amd64" ]; then
    echo "Error: no hay binario precompilado para arquitectura '$ARCH' (solo x86_64)." >&2
    echo "Puedes compilar desde fuente con: cargo install --git https://github.com/${REPO}.git" >&2
    exit 1
fi

if [ -z "$INSTALL_DIR" ]; then
    if [ "$SYSTEM_SCOPE" -eq 1 ]; then
        INSTALL_DIR="/usr/local/bin"
    else
        INSTALL_DIR="${HOME}/.local/bin"
    fi
fi

need_sudo=0
if [ "$SYSTEM_SCOPE" -eq 1 ] && [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
        need_sudo=1
    else
        echo "Error: --system requiere root o 'sudo' disponible." >&2
        exit 1
    fi
fi

run_priv() {
    if [ "$need_sudo" -eq 1 ]; then
        sudo "$@"
    else
        "$@"
    fi
}

if [ "$UNINSTALL" -eq 1 ]; then
    target_bin="${INSTALL_DIR}/tetherctl"
    if [ -e "$target_bin" ]; then
        run_priv rm -f "$target_bin"
        echo "Eliminado: $target_bin"
    else
        echo "No se encontró binario en $target_bin (nada que borrar)."
    fi
    echo "Nota: si instalaste servicios systemd, recuerda ejecutar 'tetherctl uninstall-service --profile <perfil>'."
    exit 0
fi

ARCHIVE="tetherctl-linux-x86_64.tar.gz"
TMPDIR_WORK=$(mktemp -d 2>/dev/null || mktemp -d -t tetherctl-install)
cleanup() {
    rm -rf "$TMPDIR_WORK"
}
trap cleanup EXIT INT TERM

if [ -n "$FROM_DIR" ]; then
    if [ ! -f "${FROM_DIR}/${ARCHIVE}" ] || [ ! -f "${FROM_DIR}/SHA256SUMS.txt" ]; then
        echo "Error: '${FROM_DIR}' debe contener ${ARCHIVE} y SHA256SUMS.txt" >&2
        exit 1
    fi
    cp "${FROM_DIR}/${ARCHIVE}" "${TMPDIR_WORK}/${ARCHIVE}"
    cp "${FROM_DIR}/SHA256SUMS.txt" "${TMPDIR_WORK}/SHA256SUMS.txt"
else
    if [ "$VERSION" = "latest" ]; then
        BASE_URL="https://github.com/${REPO}/releases/latest/download"
    else
        case "$VERSION" in
            v*) TAG="$VERSION" ;;
            *) TAG="v${VERSION}" ;;
        esac
        BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
    fi

    download_file() {
        url="$1"
        dest="$2"
        if command -v curl >/dev/null 2>&1; then
            curl -fsSL --retry 3 "$url" -o "$dest"
        elif command -v wget >/dev/null 2>&1; then
            wget -qO "$dest" "$url"
        else
            echo "Error: se requiere 'curl' o 'wget' para descargar $url" >&2
            exit 1
        fi
    }

    echo "Descargando ${ARCHIVE} desde ${BASE_URL}..."
    download_file "${BASE_URL}/${ARCHIVE}" "${TMPDIR_WORK}/${ARCHIVE}"
    download_file "${BASE_URL}/SHA256SUMS.txt" "${TMPDIR_WORK}/SHA256SUMS.txt"
fi

compute_sha256() {
    file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        echo "Error: se requiere 'sha256sum' o 'shasum' para verificar integridad." >&2
        exit 1
    fi
}

EXPECTED_SHA=$(awk -v f="$ARCHIVE" '{sub(/\r$/, ""); name=$2; sub(/^\*/, "", name); sub(/^\.\//, "", name); if (name == f || substr(name, length(name)-length(f)) == "/" f) {print $1; exit}}' "${TMPDIR_WORK}/SHA256SUMS.txt" | tr '[:upper:]' '[:lower:]')
ACTUAL_SHA=$(compute_sha256 "${TMPDIR_WORK}/${ARCHIVE}" | tr '[:upper:]' '[:lower:]')

if [ -z "$EXPECTED_SHA" ]; then
    echo "Error: no se encontró checksum para '${ARCHIVE}' en SHA256SUMS.txt" >&2
    exit 1
fi
if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
    echo "Error: verificación SHA-256 fallida para ${ARCHIVE}." >&2
    echo "  Esperado: $EXPECTED_SHA" >&2
    echo "  Obtenido: $ACTUAL_SHA" >&2
    exit 1
fi
echo "SHA-256 verificado correctamente: ${ACTUAL_SHA}"

tar -xzf "${TMPDIR_WORK}/${ARCHIVE}" -C "${TMPDIR_WORK}"
if [ ! -f "${TMPDIR_WORK}/tetherctl" ]; then
    echo "Error: el paquete no contiene el binario 'tetherctl'." >&2
    exit 1
fi

run_priv mkdir -p "$INSTALL_DIR"
if [ "$need_sudo" -eq 0 ] && [ ! -w "$INSTALL_DIR" ]; then
    echo "Error: sin permisos de escritura en '${INSTALL_DIR}'. Usa --system o elige otro --dir." >&2
    exit 1
fi
run_priv install -m 0755 "${TMPDIR_WORK}/tetherctl" "${INSTALL_DIR}/tetherctl.new"
run_priv mv -f "${INSTALL_DIR}/tetherctl.new" "${INSTALL_DIR}/tetherctl"

if [ -f "${TMPDIR_WORK}/tether.toml.example" ]; then
    if [ "$SYSTEM_SCOPE" -eq 1 ]; then
        DOC_DIR="/usr/local/share/doc/tetherctl"
    else
        DOC_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/tetherctl"
    fi
    run_priv mkdir -p "$DOC_DIR"
    run_priv install -m 0644 "${TMPDIR_WORK}/tether.toml.example" "${DOC_DIR}/tether.toml.example"
fi

echo "Instalado en: ${INSTALL_DIR}/tetherctl"
"${INSTALL_DIR}/tetherctl" --version

if [ "$AV_NOTE_MODE" = "on" ] || { [ "$AV_NOTE_MODE" = "auto" ] && [ "$SYSTEM_SCOPE" -eq 1 ]; }; then
    if command -v getenforce >/dev/null 2>&1 && [ "$(getenforce 2>/dev/null || true)" = "Enforcing" ]; then
        echo "Nota SELinux (Enforcing): si systemd bloquea el binario, ejecuta: sudo restorecon -v ${INSTALL_DIR}/tetherctl"
    fi
    if [ -d "/sys/kernel/security/apparmor" ]; then
        echo "Nota AppArmor: verifica en /etc/apparmor.d/ si tu perfil restringe servicios systemd personalizados."
    fi
fi

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        echo ""
        echo "Aviso: '${INSTALL_DIR}' no está en tu PATH actual."
        echo "Para usarlo en esta sesión sin abrir otra terminal, copia y pega:"
        echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        echo "Para hacerlo permanente en futuras sesiones, añádelo a ~/.bashrc o ~/.zshrc."
        ;;
esac
