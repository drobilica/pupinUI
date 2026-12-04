#!/usr/bin/env bash
# Build the pupinui package, install it on the device, restart the home screen and check
# that the new build is the one running.
#
#   ./deploy.sh                    over SSH to $PUPINUI_HOST, else ADB if a device is
#                                  attached, else SSH to the host in .pupinui-host
#   PUPINUI_HOST=user@host ./deploy.sh
#   ANDROID_SERIAL=<serial> ./deploy.sh   pick one of several ADB devices
#
# Dev builds are versioned <version>-1+dev<UTC time>, so apt never replaces them with the
# same release and the next release still upgrades them.
set -euo pipefail
cd "$(dirname "$0")"

if [ -n "${PUPINUI_HOST:-}" ]; then
  via=ssh host=$PUPINUI_HOST
elif command -v adb >/dev/null && [ "$(adb get-state 2>/dev/null)" = device ]; then
  via=adb
elif [ -s .pupinui-host ]; then
  via=ssh host=$(head -1 .pupinui-host)
else
  echo "no device: attach one over USB debugging, or set PUPINUI_HOST=user@host or .pupinui-host" >&2
  exit 1
fi

deb=$(PUPINUI_REV="1+dev$(date -u +%Y%m%d%H%M%S)" packaging/build-deb.sh)
ver=$(dpkg-deb -f "$deb" Version)
sum=$(sha256sum target/aarch64-unknown-linux-musl/release/pupinui | cut -d' ' -f1)

remote=$(mktemp)
trap 'rm -f "$remote"' EXIT
cat > "$remote" <<'SH'
set -eu
deb=$1 ver=$2 sum=$3
[ "$(id -u)" = 0 ] || exec sudo -n sh "$0" "$@"
rm -f "$0"
fail() {
    echo "deploy: $*" >&2
    journalctl -u pupinui -n 25 --no-pager >&2 || true
    exit 1
}
DEBIAN_FRONTEND=noninteractive apt-get install -y -q -o DPkg::Lock::Timeout=120 --allow-downgrades "$deb" >/dev/null
rm -f "$deb" /usr/local/bin/pupinui
[ "$(dpkg-query -W -f '${Version}' pupinui)" = "$ver" ] || fail "dpkg has $(dpkg-query -W -f '${Version}' pupinui), not $ver"
[ "$(sha256sum /usr/bin/pupinui | cut -d' ' -f1)" = "$sum" ] || fail "/usr/bin/pupinui is not the new build"
systemctl restart pupinui
i=0
while :; do
    main=$(systemctl show -p MainPID --value pupinui)
    pid=
    [ "$main" = 0 ] || for c in $(pgrep -P "$main" || true); do
        case "$(readlink "/proc/$c/exe" || true)" in */pupinui | */pupinui.previous) pid=$c ;; esac
    done
    if [ -n "$pid" ] && [ -e /run/pupinui/ready ] && systemctl is-active -q pupinui; then
        [ "$(readlink "/proc/$pid/exe")" = /usr/bin/pupinui ] || fail "running $(readlink "/proc/$pid/exe"), not /usr/bin/pupinui"
        break
    fi
    i=$((i + 1))
    [ "$i" -lt 100 ] || fail "not ready 20 s after the restart"
    sleep 0.2
done
sleep 3
systemctl is-active -q pupinui && kill -0 "$pid" 2>/dev/null || fail "stopped within 3 s of starting"
echo "pupinui $ver running"
SH

name=$(basename "$deb")
rs=/tmp/pupinui-deploy-$ver.sh
if [ "$via" = adb ]; then
  adb push "$deb" "/tmp/$name" >/dev/null
  adb push "$remote" "$rs" >/dev/null
  adb shell sh "$rs" "/tmp/$name" "$ver" "$sum"
else
  scp -q "$deb" "$host:/tmp/$name"
  scp -q "$remote" "$host:$rs"
  ssh "$host" sh "$rs" "/tmp/$name" "$ver" "$sum"
fi
