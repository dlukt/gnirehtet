#!/bin/sh
# Run on the host after starting Gnirehtet with Wi-Fi and mobile data off.
# Android 12 dumpsys format. Pass adb device selection options if needed.
set -eu

# Allow time for ConnectivityManager to publish the VPN and for service retries.
sleep 2
networks=$(adb "$@" shell dumpsys connectivity)
vpn=$(printf '%s\n' "$networks" | grep 'NetworkAgentInfo.*VPN CONNECTED.*10\.0\.0\.2/32' || true)
id=$(printf '%s\n' "$vpn" | sed -n 's/.*network{\([0-9][0-9]*\)}.*/\1/p')
case "$id" in
    ''|*[!0-9]*) echo "Expected one Gnirehtet VPN in Android 12 dumpsys output" >&2; exit 1 ;;
esac
case "$vpn" in
    *"underlying{[$id]}"*) echo "VPN $id is registered as its own underlying network" ;;
    *) echo "VPN $id is missing its underlying network registration" >&2; exit 1 ;;
esac
