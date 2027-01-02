#!/bin/sh
# Makes the folders the services use and lets the service account read its
# settings. It never starts, enables or restarts a service: you choose when
# the server runs, and an upgrade leaves a running server on the old binary
# until you restart it.
set -e

user=mimir-server

install -d -m 0750 -o root -g "$user" /etc/mimir-server
install -d -m 0700 -o "$user" -g "$user" /var/lib/mimir-server
install -d -m 0700 -o "$user" -g "$user" /var/lib/mimir-server-worker
install -d -m 0700 -o "$user" -g "$user" /var/backups/mimir-server

# The console's settings: the service account may read them (for
# `mimir-server setup`, `backup` and `migrate` run as it). The worker's hold
# its token and stay root's.
if [ -f /etc/mimir-server/mimir-server.env ]; then
	chown root:"$user" /etc/mimir-server/mimir-server.env
	chmod 0640 /etc/mimir-server/mimir-server.env
fi
if [ -f /etc/mimir-server/worker.env ]; then
	chown root:root /etc/mimir-server/worker.env
	chmod 0600 /etc/mimir-server/worker.env
fi

# deb passes the version it replaces after "configure", rpm how many
# versions there are (2 on an upgrade), Arch and Alpine the new version and,
# on an upgrade, the one before.
upgrade=
if [ -n "$2" ] || [ "$1" = 2 ]; then
	upgrade=yes
fi

if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
	systemctl daemon-reload >/dev/null 2>&1 || true
	running() { systemctl is-active --quiet "$1" 2>/dev/null; }
	restart() { echo "systemctl restart $1"; }
	start="systemctl enable --now mimir-server"
elif command -v rc-update >/dev/null 2>&1; then
	running() { rc-service "$1" status >/dev/null 2>&1; }
	restart() { echo "rc-service $1 restart"; }
	start="rc-update add mimir-server && rc-service mimir-server start"
else
	exit 0
fi

if [ -n "$upgrade" ]; then
	# Nothing to say about a service that isn't running: its next start is
	# on the new version.
	for unit in mimir-server mimir-server-worker; do
		running "$unit" || continue
		cat <<MSG
$unit is updated, and still runs the version before. When it suits you:

  $(restart "$unit")

MSG
	done
	exit 0
fi

cat <<MSG
mimir-server is installed but not running. Put your settings in
/etc/mimir-server/mimir-server.env, then:

  $start

Open the console through your reverse proxy to finish first-run setup.
See https://github.com/gsoultan/mimir-server/blob/main/docs/deploy.md
MSG
