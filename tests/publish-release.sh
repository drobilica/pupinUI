#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root"/{packaging,dist,bin}
cp packaging/publish-release.sh "$root/packaging/"
echo 'version = "0.5.0"' > "$root/Cargo.toml"
touch "$root/dist/pupinui_0.5.0-1_arm64.deb"
cat > "$root/bin/gh" <<'SH'
#!/bin/bash
case "$2" in
    view)
        [ -n "${RELEASE:-}" ] || exit 1
        printf '%s\n' "$RELEASE"
        ;;
    create)
        printf '%s\n' "$@" > "$LOG"
        ;;
    *) exit 1 ;;
esac
SH
cat > "$root/bin/git" <<'SH'
#!/bin/bash
[ "${TAG_LOOKUP_FAIL:-0}" = 0 ] || exit 1
printf '%s' "${EXISTING_TAG:-}"
SH
chmod +x "$root/bin/"*
export PATH="$root/bin:$PATH" LOG="$root/create.log" GITHUB_OUTPUT="$root/output.log"
export GITHUB_SHA=abc GITHUB_REF=refs/heads/main GITHUB_REF_NAME=main
publish() { "$root/packaging/publish-release.sh"; }
reject() {
    if publish; then
        echo "unexpected release success" >&2
        exit 1
    fi
    test ! -e "$LOG"
}
publish
grep -Fxq v0.5.0 "$LOG"
grep -Fxq abc "$LOG"
grep -Fxq published=true "$GITHUB_OUTPUT"
rm "$GITHUB_OUTPUT"
grep -Fxq dist/pupinui_0.5.0-1_arm64.deb "$LOG"
rm "$LOG"
export RELEASE='{"isDraft":false,"isPrerelease":false,"assets":[{"name":"pupinui_0.5.0-1_arm64.deb"}]}'
export EXISTING_TAG=$'abc\trefs/tags/v0.5.0\n'
GITHUB_REF=refs/tags/v0.5.0 GITHUB_REF_NAME=v0.5.0 publish
test ! -e "$LOG"
grep -Fxq published=true "$GITHUB_OUTPUT"
rm "$GITHUB_OUTPUT"
export EXISTING_TAG=$'old\trefs/tags/v0.5.0\n'
publish
test ! -e "$GITHUB_OUTPUT"
GITHUB_REF=refs/tags/v0.5.0 GITHUB_REF_NAME=v0.5.0 reject
TAG_LOOKUP_FAIL=1 reject
unset EXISTING_TAG
reject
export RELEASE='{"isDraft":true,"isPrerelease":false,"assets":[{"name":"pupinui_0.5.0-1_arm64.deb"}]}'
reject
export RELEASE='{"isDraft":false,"isPrerelease":false,"assets":[]}'
reject
unset RELEASE
export EXISTING_TAG=$'wrong\trefs/tags/v0.5.0\n'
reject
export EXISTING_TAG=$'tagobject\trefs/tags/v0.5.0\nabc\trefs/tags/v0.5.0^{}\n'
publish
rm "$LOG"
export GITHUB_REF=refs/tags/v0.4.0 GITHUB_REF_NAME=v0.4.0
reject
echo "Release tests passed"
