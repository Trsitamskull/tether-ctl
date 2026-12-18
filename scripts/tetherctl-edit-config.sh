#!/usr/bin/env bash
set -euo pipefail

# Helper restringido de edición para `maint` (Linux).
# Reemplaza editores directos en sudoers (`nano`/`vim`/`visudo` directos permiten escape de shell).
# Permite editar EXCLUSIVAMENTE `tether.toml` y el drop-in `override.conf` del servicio configurado,
# baja privilegios durante la edición y valida el resultado antes de aplicarlo atómicamente.

if [ "$(id -u)" -eq 0 ]; then
  # Ignorar variables de entorno manipulables cuando se invoca vía sudo como root.
  CONF_FILE="/etc/tetherctl-maint.conf"
  TEST_EDIT_CMD=""
else
  CONF_FILE="${TETHER_MAINT_CONF:-/etc/tetherctl-maint.conf}"
  TEST_EDIT_CMD="${TETHER_EDIT_CMD:-}"
fi

# Sanitizar variables de entorno peligrosas que editores pudieran heredar.
unset EDITOR VISUAL PAGER LESSOPEN LESSCLOSE BASH_ENV ENV 2>/dev/null || true

if [ "$#" -ne 1 ]; then
  echo "Uso: tetherctl-edit-config <ruta-permitida>" >&2
  exit 2
fi

RAW_TARGET="$1"
case "$RAW_TARGET" in
  -*|"")
    echo "Error: ruta inválida '$RAW_TARGET'." >&2
    exit 2
    ;;
esac

if [ ! -r "$CONF_FILE" ]; then
  echo "Error: falta configuración raíz '$CONF_FILE'. Ejecuta setup_maint_ssh.sh primero." >&2
  exit 2
fi

# Cargar configuración de solo-lectura de forma segura sin `source` arbitrario.
read_conf_val() {
  local key="$1"
  awk -F'=' -v k="$key" '$1 == k { sub(/^[^=]*=/, ""); gsub(/^[[:space:]"'\'']+|[[:space:]"'\'']+$/, ""); print; exit }' "$CONF_FILE"
}

SERVICE_NAME="$(read_conf_val SERVICE_NAME)"
DATA_DIR="$(read_conf_val DATA_DIR)"
SYSTEMD_DIR="$(read_conf_val SYSTEMD_DIR)"
MAINT_USER="$(read_conf_val MAINT_USER)"
TETHER_BIN="$(read_conf_val TETHER_BIN)"

SERVICE_NAME="${SERVICE_NAME:-tetherctl-agent}"
DATA_DIR="${DATA_DIR:-/var/lib/${SERVICE_NAME}}"
SYSTEMD_DIR="${SYSTEMD_DIR:-/etc/systemd/system}"
MAINT_USER="${MAINT_USER:-maint}"
TETHER_BIN="${TETHER_BIN:-/usr/local/bin/tetherctl}"

CANON_DATA_DIR="$(realpath -m -- "$DATA_DIR")"
CANON_SYSTEMD_DIR="$(realpath -m -- "$SYSTEMD_DIR")"

ALLOWED_TOML="${CANON_DATA_DIR}/tether.toml"
ALLOWED_DROPIN="${CANON_SYSTEMD_DIR}/${SERVICE_NAME%.service}.service.d/override.conf"

if [ -L "$RAW_TARGET" ]; then
  echo "Error de seguridad: '$RAW_TARGET' es un enlace simbólico; edición rechazada." >&2
  exit 2
fi

CANON_TARGET="$(realpath -m -- "$RAW_TARGET")"
TARGET_KIND=""
if [ "$CANON_TARGET" = "$ALLOWED_TOML" ]; then
  TARGET_KIND="toml"
elif [ "$CANON_TARGET" = "$ALLOWED_DROPIN" ]; then
  TARGET_KIND="dropin"
else
  echo "Error: ruta fuera de la allowlist permitida: '$CANON_TARGET'." >&2
  echo "Rutas válidas únicamente:" >&2
  echo "  - $ALLOWED_TOML" >&2
  echo "  - $ALLOWED_DROPIN" >&2
  exit 2
fi

if [ ! -f "$CANON_TARGET" ]; then
  echo "Error: el archivo objetivo no existe: '$CANON_TARGET'." >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

TMP_EDIT="${TMP_DIR}/$(basename "$CANON_TARGET")"
BACKUP_PATH="${CANON_TARGET}.bak"

cp -p "$CANON_TARGET" "$TMP_EDIT"
cp -p "$CANON_TARGET" "$BACKUP_PATH"
chmod 600 "$BACKUP_PATH"
if [ "$(id -u)" -eq 0 ]; then
  chown root:root "$BACKUP_PATH"
fi

if [ "$(id -u)" -ne 0 ] && [ -n "$TEST_EDIT_CMD" ]; then
  # Solo permitido en pruebas automatizadas sin privilegios root.
  sh -c "$TEST_EDIT_CMD" _ "$TMP_EDIT"
elif [ "$(id -u)" -eq 0 ]; then
  EDIT_USER="${SUDO_USER:-$MAINT_USER}"
  chmod 755 "$TMP_DIR"
  chown "$EDIT_USER" "$TMP_EDIT"
  chmod 600 "$TMP_EDIT"
  if command -v nano >/dev/null 2>&1; then
    runuser -u "$EDIT_USER" -- nano --restricted --nobackup "$TMP_EDIT"
  elif command -v rvim >/dev/null 2>&1; then
    runuser -u "$EDIT_USER" -- rvim -Z -n "$TMP_EDIT"
  else
    echo "Error: no hay editor restringido disponible (nano o rvim)." >&2
    exit 1
  fi
else
  if command -v nano >/dev/null 2>&1; then
    nano --restricted --nobackup "$TMP_EDIT"
  else
    echo "Error: no se encontró 'nano' ni TETHER_EDIT_CMD en modo no-root." >&2
    exit 1
  fi
fi

# Validación obligatoria antes de aplicar el cambio.
if [ -L "$TMP_EDIT" ]; then
  echo "ERROR: archivo temporal manipulado." >&2
  exit 2
fi
if [ "$TARGET_KIND" = "toml" ]; then
  echo "Validando configuración con 'doctor --skip-network'..."
  if ! "$TETHER_BIN" --config "$TMP_EDIT" doctor --skip-network --json >"${TMP_DIR}/doctor.json" 2>"${TMP_DIR}/doctor.err"; then
    echo "ERROR: La nueva configuración no superó 'doctor --skip-network'. Cambio descartado." >&2
    cat "${TMP_DIR}/doctor.err" >&2 || true
    cat "${TMP_DIR}/doctor.json" >&2 || true
    echo "El archivo original en '$CANON_TARGET' NO fue modificado (backup en '$BACKUP_PATH')." >&2
    exit 1
  fi
  cat "${TMP_DIR}/doctor.json"
else
  if ! grep -q '^\[Service\]' "$TMP_EDIT"; then
    echo "ERROR: override.conf debe contener la cabecera [Service]. Cambio descartado." >&2
    exit 1
  fi
  if grep -Eq '^[[:space:]]*(ExecStart|ExecStartPre|ExecStartPost|ExecStop|User|Group)[[:space:]]*=' "$TMP_EDIT"; then
    echo "ERROR: no se permite modificar directivas ExecStart/User/Group desde este helper." >&2
    exit 1
  fi
fi

TMP_DST="${CANON_TARGET}.edit.tmp"
cp "$TMP_EDIT" "$TMP_DST"
chmod 600 "$TMP_DST"
if [ "$(id -u)" -eq 0 ]; then
  chown root:root "$TMP_DST"
fi
mv -f "$TMP_DST" "$CANON_TARGET"

echo "OK: '${CANON_TARGET}' validado y actualizado (backup previo en '${BACKUP_PATH}')."
echo "Aplica el cambio reiniciando el servicio:"
echo "  sudo systemctl restart ${SERVICE_NAME%.service}.service"
