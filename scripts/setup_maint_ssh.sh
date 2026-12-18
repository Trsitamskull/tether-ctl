#!/usr/bin/env bash
set -euo pipefail

# Configura o desinstala el patrón de ACCESO DE MANTENIMIENTO ACOTADO A LA CONEXIÓN (`maint`)
# en Linux (ej. Linux Mint / Ubuntu / Debian / Fedora):
# - Usuario `maint` sin contraseña ni shell root completa.
# - Política sshd endurecida (`Match User maint`: solo llave pública, sin forwarding SSH).
# - Helper restringido `/usr/local/bin/tetherctl-edit-config` + `/etc/tetherctl-maint.conf`.
# - Allowlist auditable `/etc/sudoers.d/tether-maint` validada con `visudo -c -f`.

SERVICE_NAME="tetherctl-agent"
MAINT_USER="maint"
DATA_DIR=""
AUTHORIZED_KEY_FILE=""
ROOT_DIR=""
SYSTEMD_DIR="/etc/systemd/system"
TETHER_BIN="/usr/local/bin/tetherctl"
DRY_RUN=0
UNINSTALL=0
REMOVE_USER=0

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() {
  cat <<'EOF'
Uso: setup_maint_ssh.sh [opciones]

Instala (idempotente) o desinstala el acceso SSH/sudo acotado a la conexión para `maint`.

Opciones:
  --service-name <nombre>    Nombre del servicio systemd (default: tetherctl-agent)
  --user <usuario>           Usuario local de mantenimiento (default: maint)
  --data-dir <ruta>          Directorio de datos del servicio (default: /var/lib/<service-name>)
  --authorized-key <archivo> Archivo .pub a añadir a authorized_keys del usuario maint
  --tether-bin <ruta>        Ruta al binario tetherctl (default: /usr/local/bin/tetherctl)
  --root-dir <ruta>          Raíz alternativa para pruebas sandbox (prefija /etc y /usr/local/bin)
  --dry-run                  Muestra el plan sin aplicar cambios
  --uninstall                Elimina sudoers, helper, conf y regla sshd (idempotente)
  --remove-user              Con --uninstall, elimina también la cuenta local de maint
  -h, --help                 Muestra esta ayuda
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --service-name)
      [ "$#" -ge 2 ] || { echo "Falta valor para --service-name" >&2; exit 1; }
      SERVICE_NAME="$2"
      shift 2
      ;;
    --user)
      [ "$#" -ge 2 ] || { echo "Falta valor para --user" >&2; exit 1; }
      MAINT_USER="$2"
      shift 2
      ;;
    --data-dir)
      [ "$#" -ge 2 ] || { echo "Falta valor para --data-dir" >&2; exit 1; }
      DATA_DIR="$2"
      shift 2
      ;;
    --authorized-key)
      [ "$#" -ge 2 ] || { echo "Falta valor para --authorized-key" >&2; exit 1; }
      AUTHORIZED_KEY_FILE="$2"
      shift 2
      ;;
    --tether-bin)
      [ "$#" -ge 2 ] || { echo "Falta valor para --tether-bin" >&2; exit 1; }
      TETHER_BIN="$2"
      shift 2
      ;;
    --root-dir)
      [ "$#" -ge 2 ] || { echo "Falta valor para --root-dir" >&2; exit 1; }
      ROOT_DIR="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --uninstall)
      UNINSTALL=1
      shift
      ;;
    --remove-user)
      REMOVE_USER=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Opción desconocida: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

SERVICE_BASE="${SERVICE_NAME%.service}"
if ! printf '%s' "$SERVICE_BASE" | grep -Eq '^[a-zA-Z0-9:_.-]+$'; then
  echo "Error: --service-name inválido '$SERVICE_NAME' (reglas systemd)." >&2
  exit 1
fi
if ! printf '%s' "$MAINT_USER" | grep -Eq '^[a-z_][a-z0-9_-]*$' || [ "$MAINT_USER" = "root" ]; then
  echo "Error: --user inválido '$MAINT_USER'." >&2
  exit 1
fi

if [ -z "$DATA_DIR" ]; then
  DATA_DIR="/var/lib/${SERVICE_BASE}"
fi
DATA_DIR="${DATA_DIR%/}"

if [ -n "$ROOT_DIR" ]; then
  ROOT_DIR="${ROOT_DIR%/}"
fi

SUDOERS_DST="${ROOT_DIR}/etc/sudoers.d/tether-maint"
SSHD_CONF_DST="${ROOT_DIR}/etc/ssh/sshd_config.d/98-tether-maint.conf"
MAINT_CONF_DST="${ROOT_DIR}/etc/tetherctl-maint.conf"
EDIT_HELPER_DST="${ROOT_DIR}/usr/local/bin/tetherctl-edit-config"

if [ -z "$ROOT_DIR" ] && [ "$(id -u)" -ne 0 ] && [ "$DRY_RUN" -eq 0 ]; then
  echo "Error: ejecuta como root (sudo) o usa --dry-run / --root-dir para pruebas." >&2
  exit 1
fi

if [ "$UNINSTALL" -eq 1 ]; then
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] Eliminaría:"
    echo "  - $SUDOERS_DST"
    echo "  - $SSHD_CONF_DST"
    echo "  - $MAINT_CONF_DST"
    echo "  - $EDIT_HELPER_DST"
    exit 0
  fi
  rm -f "$SUDOERS_DST" "$SSHD_CONF_DST" "$MAINT_CONF_DST" "$EDIT_HELPER_DST"
  if [ -z "$ROOT_DIR" ] && [ "$REMOVE_USER" -eq 1 ] && id "$MAINT_USER" >/dev/null 2>&1; then
    userdel -r "$MAINT_USER" 2>/dev/null || userdel "$MAINT_USER" 2>/dev/null || true
  fi
  if [ -z "$ROOT_DIR" ] && command -v systemctl >/dev/null 2>&1; then
    if command -v sshd >/dev/null 2>&1 && sshd -t 2>/dev/null; then
      systemctl reload ssh 2>/dev/null || systemctl reload sshd 2>/dev/null || true
    fi
  fi
  echo "OK: configuración de mantenimiento acotado eliminada."
  exit 0
fi

EDIT_SRC="${SCRIPT_DIR}/tetherctl-edit-config.sh"
if [ ! -r "$EDIT_SRC" ]; then
  echo "Error: no se encontró '${EDIT_SRC}'." >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

render_sudoers() {
  cat <<EOF
# /etc/sudoers.d/tether-maint — Acceso de mantenimiento acotado a la conexión (${SERVICE_BASE})
# Principio: "Just enough administration" para diagnosticar y reparar el túnel de tetherctl.
# Excluye explícitamente acceso a datos de usuario, borrado recursivo de directorios y editores interactivos directos.

Defaults:${MAINT_USER} !requiretty
Defaults:${MAINT_USER} env_reset
Defaults:${MAINT_USER} secure_path="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

# --- 1. Control del servicio y logs del daemon systemd (solo ${SERVICE_BASE}.service) ---
# Permite comprobar si el servicio arrancó tras un corte de luz o reiniciarlo tras reparar archivos.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl status ${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl status ${SERVICE_BASE}.service --no-pager
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl is-active ${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl is-enabled ${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl restart ${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl stop ${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/systemctl start ${SERVICE_BASE}.service
# Permite leer las últimas líneas del journal solo de la unidad de tetherctl si el servicio falló al iniciar.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/journalctl -u ${SERVICE_BASE}.service -n 100 --no-pager
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/journalctl -u ${SERVICE_BASE}.service -n 200 --no-pager

# --- 2. Diagnóstico de red de solo lectura (interfaces, rutas, DNS y puertos) ---
# Permite detectar falta de DHCP, cable desconectado o conflictos de puertos en la sede remota.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ip -br link
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ip -br addr
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ip route
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ss -tlnp
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/nmcli device status

# --- 3. Diagnóstico y reparación segura nativa de tetherctl ---
# Permite ejecutar doctor, reparar lockfiles/estado corrupto/known_hosts o forzar rotación de logs.
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml status --json
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml doctor --json
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml doctor --skip-network --json
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml diag collect --reason manual --json
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml repair --dry-run --json
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml repair --yes
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml repair --reset-known-hosts --yes
${MAINT_USER} ALL=(root) NOPASSWD: ${TETHER_BIN} --config ${DATA_DIR}/tether.toml rotate-log

# --- 4. Lectura acotada de metadatos de archivos de estado/logs/llaves de tetherctl ---
# Sirve para confirmar existencia, propietario, permisos 0600 y tamaño de estado o logs en disco.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la ${DATA_DIR}/state/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la ${DATA_DIR}/state/diag/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la ${DATA_DIR}/logs/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la ${DATA_DIR}/keys/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la /etc/systemd/system/${SERVICE_BASE}.service
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la /run/tetherctl/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/ls -la /tmp/tetherctl-*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/stat ${DATA_DIR}/state/*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/stat ${DATA_DIR}/logs/*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/stat ${DATA_DIR}/keys/*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/stat /run/tetherctl/*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/stat /tmp/tetherctl-*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/du -sh ${DATA_DIR}/logs/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/du -sh ${DATA_DIR}/state/
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/du -sh ${DATA_DIR}/state/diag/

# --- 5. Respaldo acotado (mv a .bak) para recuperar estados dañados sin perder evidencia ---
# Si known_hosts cambió tras recrear el VPS o el JSON de estado quedó corrupto, mueve a .bak y reinicia.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv ${DATA_DIR}/known_hosts ${DATA_DIR}/known_hosts.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv ${DATA_DIR}/state/*.json ${DATA_DIR}/state/*.json.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv ${DATA_DIR}/state/diag/*.json ${DATA_DIR}/state/diag/*.json.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv ${DATA_DIR}/state/*.lock ${DATA_DIR}/state/*.lock.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv /run/tetherctl/*.lock /run/tetherctl/*.lock.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/mv /tmp/tetherctl-* /tmp/tetherctl-*.bak

# --- 6. Borrado acotado de lockfiles huérfanos, backups viejos y logs rotados ---
# Nunca permite borrado recursivo de directorios; limpia archivos concretos que bloquean arranque o llenan disco.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f /run/tetherctl/*.lock
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/state/*.lock
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/state/*.json.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/known_hosts
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/known_hosts.bak
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f /tmp/tetherctl-*
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/logs/tetherctl.log.1
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/logs/tetherctl.log.2
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/logs/tetherctl.log.3
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/logs/tetherctl.log.1 ${DATA_DIR}/logs/tetherctl.log.2 ${DATA_DIR}/logs/tetherctl.log.3
${MAINT_USER} ALL=(root) NOPASSWD: /usr/bin/rm -f ${DATA_DIR}/state/diag/*.json

# --- 7. Edición validada de configuración únicamente vía wrapper restringido ---
# Permite ajustar local_bind, health_url o tunnel_ports sin exponer editores con escape de shell.
${MAINT_USER} ALL=(root) NOPASSWD: /usr/local/bin/tetherctl-edit-config ${DATA_DIR}/tether.toml
${MAINT_USER} ALL=(root) NOPASSWD: /usr/local/bin/tetherctl-edit-config ${SYSTEMD_DIR}/${SERVICE_BASE}.service.d/override.conf
EOF
}

render_sshd_conf() {
  cat <<EOF
# Endurecimiento SSH para usuario de mantenimiento acotado (${MAINT_USER})
Match User ${MAINT_USER}
    PubkeyAuthentication yes
    PasswordAuthentication no
    KbdInteractiveAuthentication no
    AllowTcpForwarding no
    X11Forwarding no
    PermitTunnel no
    AllowAgentForwarding no
EOF
}

render_maint_conf() {
  cat <<EOF
SERVICE_NAME="${SERVICE_BASE}"
DATA_DIR="${DATA_DIR}"
SYSTEMD_DIR="${SYSTEMD_DIR}"
MAINT_USER="${MAINT_USER}"
TETHER_BIN="${TETHER_BIN}"
EOF
}

TMP_SUDOERS="${TMP_DIR}/tether-maint"
render_sudoers > "$TMP_SUDOERS"

if command -v visudo >/dev/null 2>&1; then
  visudo -c -f "$TMP_SUDOERS" >/dev/null
fi

if [ "$DRY_RUN" -eq 1 ]; then
  echo "[dry-run] Configuracion de mantenimiento para '${MAINT_USER}' (${SERVICE_BASE}):"
  echo "  - Sudoers:     $SUDOERS_DST (validado con visudo -c)"
  echo "  - Helper:      $EDIT_HELPER_DST"
  echo "  - Conf:        $MAINT_CONF_DST"
  echo "  - SSHD dropin: $SSHD_CONF_DST"
  exit 0
fi

# 1. Crear usuario maint si no es sandbox y no existe aún.
if [ -z "$ROOT_DIR" ]; then
  if ! id "$MAINT_USER" >/dev/null 2>&1; then
    useradd -m -s /bin/bash "$MAINT_USER"
    passwd -l "$MAINT_USER" >/dev/null 2>&1 || true
  fi
  if [ -n "$AUTHORIZED_KEY_FILE" ]; then
    [ -r "$AUTHORIZED_KEY_FILE" ] || { echo "Error: no se puede leer '$AUTHORIZED_KEY_FILE'." >&2; exit 1; }
    MAINT_HOME="$(getent passwd "$MAINT_USER" | cut -d: -f6)"
    mkdir -p "${MAINT_HOME}/.ssh"
    chmod 700 "${MAINT_HOME}/.ssh"
    PUB_KEY="$(cat "$AUTHORIZED_KEY_FILE")"
    touch "${MAINT_HOME}/.ssh/authorized_keys"
    if ! grep -Fqx "$PUB_KEY" "${MAINT_HOME}/.ssh/authorized_keys"; then
      printf '%s\n' "$PUB_KEY" >> "${MAINT_HOME}/.ssh/authorized_keys"
    fi
    chmod 600 "${MAINT_HOME}/.ssh/authorized_keys"
    chown -R "${MAINT_USER}:${MAINT_USER}" "${MAINT_HOME}/.ssh"
  fi
fi

# 2. Instalar /etc/tetherctl-maint.conf y helper /usr/local/bin/tetherctl-edit-config.
mkdir -p "$(dirname "$MAINT_CONF_DST")" "$(dirname "$EDIT_HELPER_DST")" "$(dirname "$SSHD_CONF_DST")" "$(dirname "$SUDOERS_DST")"
render_maint_conf > "${MAINT_CONF_DST}.tmp"
chmod 644 "${MAINT_CONF_DST}.tmp"
mv -f "${MAINT_CONF_DST}.tmp" "$MAINT_CONF_DST"

cp "$EDIT_SRC" "${EDIT_HELPER_DST}.tmp"
chmod 755 "${EDIT_HELPER_DST}.tmp"
mv -f "${EDIT_HELPER_DST}.tmp" "$EDIT_HELPER_DST"

# 3. Instalar drop-in sshd.
render_sshd_conf > "${SSHD_CONF_DST}.tmp"
chmod 644 "${SSHD_CONF_DST}.tmp"
mv -f "${SSHD_CONF_DST}.tmp" "$SSHD_CONF_DST"

# 4. Instalar /etc/sudoers.d/tether-maint (atómico, 0440).
chmod 440 "$TMP_SUDOERS"
mv -f "$TMP_SUDOERS" "$SUDOERS_DST"
if [ -z "$ROOT_DIR" ]; then
  chown root:root "$MAINT_CONF_DST" "$EDIT_HELPER_DST" "$SSHD_CONF_DST" "$SUDOERS_DST"
  if command -v sshd >/dev/null 2>&1; then
    sshd -t
    systemctl reload ssh 2>/dev/null || systemctl reload sshd 2>/dev/null || true
  fi
fi

echo "OK: mantenimiento acotado '${MAINT_USER}' instalado para '${SERVICE_BASE}'."
echo "  - Sudoers:     $SUDOERS_DST"
echo "  - Helper:      $EDIT_HELPER_DST"
echo "  - Conf:        $MAINT_CONF_DST"
echo "  - SSHD dropin: $SSHD_CONF_DST"
