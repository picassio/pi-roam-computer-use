#!/bin/sh
# Runs a command in a desktop of its own, as the Linux driver finds one on a sandbox: Xvfb, a session bus that starts the
# accessibility bus on demand, and a window manager (openbox; DESKTOP_WM=none for none). It all ends with the command,
# whose exit code it keeps.
#
#   driver-linux/test/desktop.sh <command> [arguments]
#
# Needs Xvfb, dbus-run-session, at-spi2-core and, unless DESKTOP_WM=none, openbox on PATH.
set -eu
wm=${DESKTOP_WM:-openbox}
dir=$(mktemp -d)
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp 3>"$dir/display" 2>"$dir/xvfb.log" &
xvfb=$!
end() {
	kill "$xvfb" 2>/dev/null || true
	rm -rf "$dir"
}
trap end EXIT INT TERM
tries=0
until [ -s "$dir/display" ]; do
	tries=$((tries + 1))
	if [ "$tries" -gt 200 ]; then
		echo "desktop.sh: Xvfb did not start:" >&2
		cat "$dir/xvfb.log" >&2
		exit 1
	fi
	sleep 0.05
done
DISPLAY=":$(cat "$dir/display")"
export DISPLAY
unset WAYLAND_DISPLAY NO_AT_BRIDGE
export GTK_A11Y=atspi
set +e
dbus-run-session -- sh -c '
	if [ "$0" != none ]; then
		"$0" --sm-disable >/dev/null 2>&1 &
		sleep 0.5
	fi
	"$@"
' "$wm" "$@"
code=$?
exit "$code"
