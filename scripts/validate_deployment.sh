#!/usr/bin/env bash
set -uo pipefail

SERVICE_NAME="tetherctl-agent"
PROFILE=""
DATA_DIR=""
JSON_OUTPUT=0

SYSTEMD_DIR="${TETHER_VALIDATE_SYSTEMD_DIR:-/etc/systemd/system}"
LEGACY_ETC="${TETHER_VALIDATE_LEGACY_ETC:-/etc/tetherctl}"
USER_HOME="${TETHER_VALIDATE_HOME:-${HOME:-/root}}"
TETHER_BIN="${TETHER_VALIDATE_BIN:-tetherctl}"

usage() {
  cat <<'EOF'
Uso: validate_deployment.sh [opciones]

Valida el checklist pre-despliegue de un endpoint Linux preparado con `tetherctl setup --standard-paths`.

Opciones:
  --service-name <nombre>  Nombre del servicio systemd (default: tetherctl-agent)
  --profile <nombre>       Nombre del perfil en tether.toml (auto-detectado si se omite)
  --data-dir <ruta>        Directorio de datos estándar (default: /var/lib/<service-name>)
  --json                   Emite salida JSON estructurada
  -h, --help               Muestra esta ayuda
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --service-name)
      [ "$#" -ge 2 ] || { echo "Falta valor para --service-name" >&2; exit 1; }
      SERVICE_NAME="$2"
      shift 2
      ;;
    --profile)
      [ "$#" -ge 2 ] || { echo "Falta valor para --profile" >&2; exit 1; }
      PROFILE="$2"
      shift 2
      ;;
    --data-dir)
      [ "$#" -ge 2 ] || { echo "Falta valor para --data-dir" >&2; exit 1; }
      DATA_DIR="$2"
      shift 2
      ;;
    --json)
      JSON_OUTPUT=1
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
if [ -z "$DATA_DIR" ]; then
  DATA_DIR="/var/lib/${SERVICE_BASE}"
fi

CONFIG_FILE="${DATA_DIR}/tether.toml"
KEY_FILE="${DATA_DIR}/keys/id_ed25519"
TOKEN_FILE="${DATA_DIR}/agent.token"
KNOWN_HOSTS_FILE="${DATA_DIR}/known_hosts"

if [ -z "$PROFILE" ] && [ -r "$CONFIG_FILE" ]; then
  PROFILE=$(awk '
    match($0, /^\[profiles\.([^]]+)\]/, m) { print m[1]; exit }
  ' "$CONFIG_FILE" 2>/dev/null || true)
fi

PASS_COUNT=0
FAIL_COUNT=0
CHECK_NAMES=()
CHECK_STATUSES=()
CHECK_DETAILS=()

record_check() {
  local name="$1"
  local status="$2"
  local detail="$3"
  CHECK_NAMES+=("$name")
  CHECK_STATUSES+=("$status")
  CHECK_DETAILS+=("$detail")
  if [ "$status" = "PASS" ]; then
    PASS_COUNT=$((PASS_COUNT + 1))
  else
    FAIL_COUNT=$((FAIL_COUNT + 1))
  fi
}

json_escape() {
  printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e ':a;N;$!ba;s/\n/\\n/g' -e 's/\r//g' -e 's/\t/\\t/g'
}

file_mode() {
  stat -c "%a" "$1" 2>/dev/null || echo ""
}

# 1. systemctl is-enabled <service-name> -> enabled
enabled_out=$(systemctl is-enabled "${SERVICE_BASE}.service" 2>&1 || true)
enabled_trimmed=$(printf '%s' "$enabled_out" | tr -d '[:space:]')
if [ "$enabled_trimmed" = "enabled" ]; then
  record_check "service_enabled" "PASS" "${SERVICE_BASE}.service está enabled"
else
  record_check "service_enabled" "FAIL" "${SERVICE_BASE}.service estado enabled='${enabled_trimmed}' (esperado: enabled)"
fi

# 2. systemctl is-active <service-name> -> inactive o activating
active_out=$(systemctl is-active "${SERVICE_BASE}.service" 2>&1 || true)
active_trimmed=$(printf '%s' "$active_out" | tr -d '[:space:]')
if [ "$active_trimmed" = "inactive" ] || [ "$active_trimmed" = "activating" ]; then
  record_check "service_state" "PASS" "${SERVICE_BASE}.service en estado esperado '${active_trimmed}' (pre-despliegue)"
else
  record_check "service_state" "FAIL" "${SERVICE_BASE}.service estado='${active_trimmed}' (esperado en pre-despliegue: inactive o activating)"
fi

# 3. tether.toml existe y permisos 600
if [ -f "$CONFIG_FILE" ]; then
  mode=$(file_mode "$CONFIG_FILE")
  if [ "$mode" = "600" ]; then
    record_check "config_permissions" "PASS" "$CONFIG_FILE existe con permisos 600"
  else
    record_check "config_permissions" "FAIL" "$CONFIG_FILE tiene permisos '$mode' (esperado: 600)"
  fi
else
  record_check "config_permissions" "FAIL" "No existe $CONFIG_FILE"
fi

# 4. keys/id_ed25519 existe y permisos 600
if [ -f "$KEY_FILE" ]; then
  mode=$(file_mode "$KEY_FILE")
  if [ "$mode" = "600" ]; then
    record_check "key_permissions" "PASS" "$KEY_FILE existe con permisos 600"
  else
    record_check "key_permissions" "FAIL" "$KEY_FILE tiene permisos '$mode' (esperado: 600)"
  fi
else
  record_check "key_permissions" "FAIL" "No existe $KEY_FILE"
fi

# 5. agent.token existe y permisos 600 (sin exponer contenido)
if [ -f "$TOKEN_FILE" ]; then
  mode=$(file_mode "$TOKEN_FILE")
  if [ "$mode" = "600" ] && [ -s "$TOKEN_FILE" ]; then
    record_check "token_permissions" "PASS" "$TOKEN_FILE existe, no vacío y con permisos 600"
  else
    record_check "token_permissions" "FAIL" "$TOKEN_FILE inválido (permisos='$mode', esperado 600 no vacío)"
  fi
else
  record_check "token_permissions" "FAIL" "No existe $TOKEN_FILE"
fi

# 6. known_hosts existe, permisos 644, no vacío
if [ -f "$KNOWN_HOSTS_FILE" ]; then
  mode=$(file_mode "$KNOWN_HOSTS_FILE")
  if [ "$mode" = "644" ] && [ -s "$KNOWN_HOSTS_FILE" ]; then
    record_check "known_hosts" "PASS" "$KNOWN_HOSTS_FILE existe, no vacío y con permisos 644"
  else
    record_check "known_hosts" "FAIL" "$KNOWN_HOSTS_FILE inválido (permisos='$mode', esperado 644 y no vacío)"
  fi
else
  record_check "known_hosts" "FAIL" "No existe $KNOWN_HOSTS_FILE"
fi

# 7. Sin /etc/tetherctl ni unidades *tetherctl* ajenas en /etc/systemd/system/
legacy_items=""
if [ -e "$LEGACY_ETC" ]; then
  legacy_items="${LEGACY_ETC}"
fi
if [ -d "$SYSTEMD_DIR" ]; then
  while IFS= read -r -d '' f; do
    base=$(basename "$f")
    if [ "$base" != "${SERVICE_BASE}.service" ] && [ "$base" != "${SERVICE_BASE}.service.d" ]; then
      legacy_items="${legacy_items:+$legacy_items, }${f}"
    fi
  done < <(find "$SYSTEMD_DIR" -maxdepth 1 -name '*tetherctl*' -print0 2>/dev/null || true)
fi
if [ -z "$legacy_items" ]; then
  record_check "no_legacy_units_or_etc" "PASS" "Sin $LEGACY_ETC ni unidades *tetherctl* ajenas en $SYSTEMD_DIR"
else
  record_check "no_legacy_units_or_etc" "FAIL" "Se encontraron rutas legacy: $legacy_items"
fi

# 8. doctor --skip-network --json
if [ -z "$PROFILE" ]; then
  record_check "doctor_offline" "FAIL" "No se pudo determinar el perfil en $CONFIG_FILE"
elif ! command -v "$TETHER_BIN" >/dev/null 2>&1; then
  record_check "doctor_offline" "FAIL" "Binario '$TETHER_BIN' no encontrado en PATH"
else
  doc_json=$(TETHER_DATA_DIR="$DATA_DIR" TETHER_AGENT_TOKEN_FILE="$TOKEN_FILE" "$TETHER_BIN" --config "$CONFIG_FILE" doctor --profile "$PROFILE" --skip-network --json 2>&1 || true)
  compact=$(printf '%s' "$doc_json" | tr -d '\n\r ')
  cfg_ok=0
  id_ok=0
  kh_ok=0
  overall_ok=0
  printf '%s' "$compact" | grep -q '"ok":true' && overall_ok=1
  printf '%s' "$compact" | grep -q '"name":"config","status":"pass"' && cfg_ok=1
  printf '%s' "$compact" | grep -q '"name":"identity_file","status":"pass"' && id_ok=1
  if printf '%s' "$compact" | grep -q '"name":"known_hosts","status":"pass"' || printf '%s' "$compact" | grep -q '"name":"known_hosts","status":"warn"'; then
    kh_ok=1
  fi
  if [ "$overall_ok" -eq 1 ] && [ "$cfg_ok" -eq 1 ] && [ "$id_ok" -eq 1 ] && [ "$kh_ok" -eq 1 ]; then
    record_check "doctor_offline" "PASS" "doctor --skip-network OK (config=pass, identity_file=pass, known_hosts=pass/warn)"
  else
    record_check "doctor_offline" "FAIL" "doctor --skip-network falló (ok=$overall_ok config=$cfg_ok identity_file=$id_ok known_hosts=$kh_ok)"
  fi
fi

# 9. sleep/suspend/hibernate targets masked
unmasked_targets=""
for tgt in sleep.target suspend.target hibernate.target hybrid-sleep.target; do
  tstate=$(systemctl is-enabled "$tgt" 2>&1 | tr -d '[:space:]' || true)
  if [ "$tstate" != "masked" ]; then
    unmasked_targets="${unmasked_targets:+$unmasked_targets, }${tgt}=${tstate}"
  fi
done
if [ -z "$unmasked_targets" ]; then
  record_check "sleep_targets_masked" "PASS" "sleep/suspend/hibernate/hybrid-sleep todos en estado masked"
else
  record_check "sleep_targets_masked" "FAIL" "Targets sin enmascarar: $unmasked_targets"
fi

# 10. tether.toml defaults: keepalive_jitter_secs >= 15, check_interval_secs >= 60, tunnel_ports incluye 443
if [ -r "$CONFIG_FILE" ] && [ -n "$PROFILE" ]; then
  parsed_vals=$(awk -v target="profiles.${PROFILE}" '
    /^\[/ {
      sec = $0
      gsub(/^\[|\].*$/, "", sec)
      in_sec = (sec == target)
      next
    }
    in_sec {
      if ($0 ~ /^[[:space:]]*keepalive_jitter_secs[[:space:]]*=/) {
        val = $0; sub(/.*=/, "", val); gsub(/[^0-9]/, "", val); jitter = val
      } else if ($0 ~ /^[[:space:]]*check_interval_secs[[:space:]]*=/) {
        val = $0; sub(/.*=/, "", val); gsub(/[^0-9]/, "", val); check_int = val
      } else if ($0 ~ /^[[:space:]]*tunnel_ports[[:space:]]*=/) {
        tports = $0
      }
    }
    END {
      has443 = (tports ~ /(^|[^0-9])443([^0-9]|$)/) ? 1 : 0
      printf "%d %d %d\n", (jitter + 0), (check_int + 0), has443
    }
  ' "$CONFIG_FILE" 2>/dev/null || echo "0 0 0")
  read -r val_jitter val_interval val_has443 <<<"$parsed_vals"
  if [ "${val_jitter:-0}" -ge 15 ] && [ "${val_interval:-0}" -ge 60 ] && [ "${val_has443:-0}" -eq 1 ]; then
    record_check "profile_defaults" "PASS" "Perfil '${PROFILE}' cumple keepalive_jitter_secs=${val_jitter}>=15, check_interval_secs=${val_interval}>=60, tunnel_ports incluye 443"
  else
    record_check "profile_defaults" "FAIL" "Perfil '${PROFILE}' no cumple defaults (jitter=${val_jitter:-0}, check_interval=${val_interval:-0}, has443=${val_has443:-0})"
  fi
else
  record_check "profile_defaults" "FAIL" "No se pudo leer configuración para perfil '${PROFILE}'"
fi

# 11. diag collect --reason manual y snapshot legible
if [ -z "$PROFILE" ] || ! command -v "$TETHER_BIN" >/dev/null 2>&1; then
  record_check "diag_collect" "FAIL" "Falta perfil o binario '$TETHER_BIN' para ejecutar diag collect"
else
  TETHER_DATA_DIR="$DATA_DIR" TETHER_AGENT_TOKEN_FILE="$TOKEN_FILE" "$TETHER_BIN" --config "$CONFIG_FILE" diag collect --profile "$PROFILE" --reason manual --json >/dev/null 2>&1 || true
  safe_prof=$(printf '%s' "$PROFILE" | tr -c 'A-Za-z0-9_-' '_')
  latest_snap="${DATA_DIR}/state/diag/${safe_prof}-latest.json"
  if [ -r "$latest_snap" ] && [ -s "$latest_snap" ]; then
    record_check "diag_collect" "PASS" "Snapshot diagnóstico generado y legible en $latest_snap"
  else
    record_check "diag_collect" "FAIL" "No se encontró snapshot legible en $latest_snap"
  fi
fi

# 12. Sin tetherctl* residual en HOME ni unidades legacy en systemd
residual_items=""
if [ -d "$USER_HOME" ]; then
  for p in \
    "${USER_HOME}"/tetherctl* \
    "${USER_HOME}/.local/share"/tetherctl* \
    "${USER_HOME}/.config"/tetherctl* \
    "${USER_HOME}/.config/systemd/user"/*tetherctl*; do
    if [ -e "$p" ]; then
      residual_items="${residual_items:+$residual_items, }${p}"
    fi
  done
fi
if [ -d "$SYSTEMD_DIR" ]; then
  while IFS= read -r -d '' f; do
    base=$(basename "$f")
    if [ "$base" != "${SERVICE_BASE}.service" ] && [ "$base" != "${SERVICE_BASE}.service.d" ]; then
      residual_items="${residual_items:+$residual_items, }${f}"
    fi
  done < <(find "$SYSTEMD_DIR" -maxdepth 1 -name 'tetherctl*' -print0 2>/dev/null || true)
fi
if [ -z "$residual_items" ]; then
  record_check "no_legacy_home_or_unit_files" "PASS" "Sin archivos tetherctl* en $USER_HOME ni unidades legacy en $SYSTEMD_DIR"
else
  record_check "no_legacy_home_or_unit_files" "FAIL" "Archivos/unidades residuales encontrados: $residual_items"
fi

OVERALL="PASS"
if [ "$FAIL_COUNT" -gt 0 ]; then
  OVERALL="FAIL"
fi

if [ "$JSON_OUTPUT" -eq 1 ]; then
  printf '{"checks":['
  idx=0
  total=${#CHECK_NAMES[@]}
  while [ "$idx" -lt "$total" ]; do
    [ "$idx" -gt 0 ] && printf ','
    n_esc=$(json_escape "${CHECK_NAMES[$idx]}")
    s_esc=$(json_escape "${CHECK_STATUSES[$idx]}")
    d_esc=$(json_escape "${CHECK_DETAILS[$idx]}")
    printf '{"name":"%s","status":"%s","detail":"%s"}' "$n_esc" "$s_esc" "$d_esc"
    idx=$((idx + 1))
  done
  printf '],"overall":"%s"}\n' "$OVERALL"
else
  printf 'Validación pre-despliegue (%s, data_dir=%s):\n' "$SERVICE_BASE" "$DATA_DIR"
  idx=0
  total=${#CHECK_NAMES[@]}
  while [ "$idx" -lt "$total" ]; do
    printf '  [%-4s] %-28s %s\n' "${CHECK_STATUSES[$idx]}" "${CHECK_NAMES[$idx]}" "${CHECK_DETAILS[$idx]}"
    idx=$((idx + 1))
  done
  printf 'Resultado general: %s (PASS=%d, FAIL=%d)\n' "$OVERALL" "$PASS_COUNT" "$FAIL_COUNT"
fi

if [ "$OVERALL" = "PASS" ]; then
  exit 0
fi
exit 1
