#!/bin/sh
# Runs the protocol's scenarios (scripts/conformance.mjs) against a Linux driver, in a desktop of its own: the fixture's
# window "Conformance", and the window "Front" in front of it. Twice, each time on a new desktop: with the desktop in the
# driver's environment, and without it, as over SSH.
#
#   driver-linux/test/conformance.sh <the driver's file>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
driver=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
for mode in "" --strip-env; do
	"$here/desktop.sh" sh -c '
		here=$1 driver=$2 mode=$3
		wait_ready() {
			tries=0
			until grep -q ready "$1" 2>/dev/null; do
				tries=$((tries + 1))
				if [ "$tries" -gt 200 ]; then echo "conformance.sh: the fixture did not start:" >&2; cat "$1" >&2; exit 1; fi
				sleep 0.05
			done
		}
		log=$(mktemp -d)
		python3 "$here/fixture.py" Conformance >"$log/conformance" 2>&1 &
		wait_ready "$log/conformance"
		python3 "$here/fixture.py" Front >"$log/front" 2>&1 &
		wait_ready "$log/front"
		sleep 0.5
		node "$here/../../scripts/conformance.mjs" "$driver" $mode
	' sh "$here" "$driver" "$mode"
done
