#!/bin/bash
# Builds dist/pupinui_<version>-<rev>_arm64.deb. Needs rustup's aarch64-unknown-linux-musl
# target and dpkg-deb; runs on any Linux host.
set -euo pipefail
cd "$(dirname "$0")/.."
target=aarch64-unknown-linux-musl
cargo build -q --locked --release --target "$target" --no-default-features -p pupinui
ui=$(dirname "$(cargo metadata -q --locked --format-version 1 | jq -r '.packages[] | select(.name == "pupin-gfx") | .manifest_path')")
[ -f "$ui/LICENSE-MIT" ] || { echo "pupin-gfx sources not found (cargo metadata)" >&2; exit 1; }
ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)-${PUPINUI_REV:-1}
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
doc=$root/usr/share/doc/pupinui
install -d "$root/DEBIAN" "$root/usr/bin" "$root/usr/lib/pupinui" "$root/usr/lib/systemd/system" \
  "$root/usr/share/pupinui/apps" "$doc"
install -m 755 "target/$target/release/pupinui" "$root/usr/bin/"
install -m 755 packaging/run packaging/console "$root/usr/lib/pupinui/"
install -m 644 packaging/pupinui.service packaging/pupinui-console.service "$root/usr/lib/systemd/system/"
install -Dm755 packaging/pupinui-generator "$root/usr/lib/systemd/system-generators/pupinui-generator"
for s in preinst postinst prerm postrm; do install -m 755 "packaging/debian/$s" "$root/DEBIAN/"; done
{
  echo "pupinUI, the pupinOS home screen: https://github.com/drobilica/pupinUI"
  echo
  echo "pupinui (crates/pupinui): GPL-3.0-or-later, see /usr/share/common-licenses/GPL-3."
  echo
  echo "pupin-gfx (https://github.com/drobilica/pupin-sdk), included in the binary:"
  echo
  cat "$ui/LICENSE-MIT"
  echo
  echo "Spleen fonts, included in the binary:"
  echo
  cat "$ui/assets/fonts/LICENSE.spleen"
} > "$doc/copyright"
chmod 644 "$doc/copyright"
size=$(du -sk --exclude=DEBIAN "$root" | cut -f1)
cat > "$root/DEBIAN/control" <<CTL
Package: pupinui
Version: $ver
Architecture: arm64
Maintainer: drobilica <drobilica@users.noreply.github.com>
Installed-Size: $size
Depends: perl-base, util-linux, ncurses-base, pupinos-system (>= 0.4.0)
Section: misc
Priority: optional
Homepage: https://github.com/drobilica/pupinUI
Description: pupinOS home screen
 Launcher, Settings and app runner for the M5Stack CardputerZero's 320x170
 screen and keyboard. Starts at boot as the first user; if it keeps failing,
 the previous version runs, then a text console takes the screen.
CTL
mkdir -p dist
out=dist/pupinui_${ver}_arm64.deb
dpkg-deb --root-owner-group -Zxz -b "$root" "$out" >/dev/null
echo "$out"
