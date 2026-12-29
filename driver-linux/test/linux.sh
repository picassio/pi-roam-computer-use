#!/bin/sh
# Runs the Linux driver's own scenarios (linux.mjs) in a desktop without a window manager, where the windows lie on each
# other: the fixture's "Conformance" under its red "Front", and a stand-in screen saver that locks on demand.
#
#   driver-linux/test/linux.sh <the driver's file>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
driver=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
DESKTOP_WM=none "$here/desktop.sh" sh -c '
	here=$1 driver=$2
	log=$(mktemp -d)
	wait_for() {
		tries=0
		until grep -q ready "$1" 2>/dev/null; do
			tries=$((tries + 1))
			if [ "$tries" -gt 200 ]; then echo "linux.sh: $1 did not start:" >&2; cat "$1" >&2; exit 1; fi
			sleep 0.05
		done
	}
	mkfifo "$log/screen"
	python3 "$here/screensaver.py" <"$log/screen" >"$log/saver" 2>&1 &
	exec 3>"$log/screen"
	wait_for "$log/saver"
	python3 "$here/fixture.py" Conformance >"$log/conformance" 2>&1 &
	wait_for "$log/conformance"
	python3 "$here/fixture.py" Front >"$log/front" 2>&1 &
	wait_for "$log/front"
	sleep 0.5
	SCREENSAVER_INPUT="$log/screen" node "$here/linux.mjs" "$driver"
' sh "$here" "$driver"
