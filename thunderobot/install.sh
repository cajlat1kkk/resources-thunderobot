#!/usr/bin/env bash
set -euo pipefail

if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  echo "Запустите скрипт от root: sudo ./thunderobot/install.sh" >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DKMS_VER="1.3"
DKMS_DEST="/usr/src/thunderobot-profile-${DKMS_VER}"

install -d -m 0755 "$DKMS_DEST"
install -m 0644 "$ROOT_DIR/dkms/thunderobot_profile.c" "$DKMS_DEST/thunderobot_profile.c"
install -m 0644 "$ROOT_DIR/dkms/Makefile" "$DKMS_DEST/Makefile"
install -m 0644 "$ROOT_DIR/dkms/dkms.conf" "$DKMS_DEST/dkms.conf"

if command -v dkms >/dev/null 2>&1; then
  dkms remove "thunderobot-profile/${DKMS_VER}" --all >/dev/null 2>&1 || true
  dkms install "thunderobot-profile/${DKMS_VER}"
fi

install -d -m 0755 /usr/local/libexec /etc/thunderobot-power
install -m 0755 "$ROOT_DIR/libexec/thunderobot-power" /usr/local/libexec/thunderobot-power
install -m 0755 "$ROOT_DIR/libexec/thunderobot-fan" /usr/local/libexec/thunderobot-fan

if [[ ! -f /etc/thunderobot-power/fan-curve.json ]]; then
  install -m 0644 "$ROOT_DIR/etc/fan-curve.json" /etc/thunderobot-power/fan-curve.json
fi
if [[ ! -f /etc/thunderobot-power/startup-profile ]]; then
  printf '2\n' > /etc/thunderobot-power/startup-profile
  chmod 0644 /etc/thunderobot-power/startup-profile
fi

install -m 0644 "$ROOT_DIR/systemd/thunderobot-power.service" /etc/systemd/system/thunderobot-power.service
install -m 0644 "$ROOT_DIR/systemd/thunderobot-fan.service" /etc/systemd/system/thunderobot-fan.service
install -d -m 0755 /usr/lib/systemd/system-sleep
install -m 0755 "$ROOT_DIR/systemd/thunderobot-fan.sleep" /usr/lib/systemd/system-sleep/thunderobot-fan

systemctl daemon-reload
systemctl enable --now thunderobot-power.service thunderobot-fan.service
systemctl restart thunderobot-fan.service
echo "Thunderobot DKMS ${DKMS_VER} и службы охлаждения успешно установлены."
