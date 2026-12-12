#!/bin/sh
# Exercise the real relay against a recording adb stub without a device.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ADB="$work/adb" RECORD="$work/calls"
cat > "$ADB" <<'STUB'
#!/bin/sh
echo "$*" >> "$RECORD"
echo "    versionCode=11 minSdk=21 targetSdk=29"
STUB
chmod +x "$ADB"
"$1" start test-device -d 192.168.10.8
"$1" stop test-device
"$1" uninstall test-device
diff -u - "$RECORD" <<'EXPECTED'
-s test-device shell dumpsys package com.github.dlukt.gnirehtet
-s test-device reverse localabstract:gnirehtet tcp:31416
-s test-device shell am start -a com.github.dlukt.gnirehtet.START -n com.github.dlukt.gnirehtet/.GnirehtetActivity --esa dnsServers 192.168.10.8
-s test-device shell am start -a com.github.dlukt.gnirehtet.STOP -n com.github.dlukt.gnirehtet/.GnirehtetActivity
-s test-device uninstall com.github.dlukt.gnirehtet
EXPECTED
