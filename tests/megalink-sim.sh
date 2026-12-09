#!/usr/bin/env bash
set -euo pipefail

ui=$1
sdk=$2
run_dir=$(mktemp -d)
pid=
address=
cleanup() {
    local status=$?
    if (( status != 0 )); then
        if [[ -n $address ]]; then
            link text > "$run_dir/screen.txt" 2>&1 || true
            link "shot:$run_dir/failure.png" >> "$run_dir/simulator.log" 2>&1 || true
        fi
        printf 'Simulator failure artifacts: %s\n' "$run_dir" >&2
    fi
    if [[ -n $pid ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    if (( status == 0 )); then rm -rf "$run_dir"; fi
    return "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir "$run_dir/apps"
cat > "$run_dir/apps/demo.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Demo
Exec="$sdk/examples/hello"
X-Pupin-Text=true
DESKTOP

"$sdk/megalink-sim" --ui "$ui" --apps "$run_dir/apps" > "$run_dir/address" 2> "$run_dir/simulator.log" &
pid=$!
for _ in {1..50}; do
    [[ -s $run_dir/address ]] && break
    kill -0 "$pid"
    sleep 0.1
done
read -r address < "$run_dir/address"

link() {
    timeout 15 "$sdk/megalink" --connect "$address" "$@"
}

link apps | grep -F $'demo\tDemo'
link 'call:power:get' | grep -F '83%'
link 'call:wifi:scan' | grep -F 'scan'
link 'call:wifi:get' | grep -F 'Lab Wi-Fi'
link 'call:bluetooth:trackers 1' | grep -F 'Find My tag'
link 'call:subghz:scan 1 manual' | grep -F '1 heard'
link start:demo 'until:Hello' key:down key:enter settle:120 text | grep -E 'Pears +>1'
link "shot:$run_dir/demo.png"
test -s "$run_dir/demo.png"
link stop wait:600 state | grep -F 'foreground home'
