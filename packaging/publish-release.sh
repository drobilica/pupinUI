#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tag=v$version
deb=dist/pupinui_${version}-1_arm64.deb
test -f "$deb"
if [[ $GITHUB_REF == refs/tags/* && $GITHUB_REF_NAME != "$tag" ]]; then
    echo "Version does not match tag $GITHUB_REF_NAME" >&2
    exit 1
fi
tag_commit() {
    local existing
    existing=$(timeout 30 git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}") || return 1
    awk '$2 ~ /\^\{\}$/ { peeled=$1 } NR==1 { first=$1 } END { print peeled ? peeled : first }' <<< "$existing"
}
mark_published() {
    if [ -n "${GITHUB_OUTPUT:-}" ]; then echo "published=true" >> "$GITHUB_OUTPUT"; fi
}
if release=$(timeout 30 gh release view "$tag" --json isDraft,isPrerelease,assets); then
    if ! jq -e --arg name "$(basename "$deb")" '(.isDraft or .isPrerelease | not) and any(.assets[]; .name == $name)' <<< "$release" >/dev/null; then
        echo "$tag exists but is not a published release with the expected package" >&2
        exit 1
    fi
    commit=$(tag_commit) || exit 1
    if [ -z "$commit" ] || { [[ $GITHUB_REF == refs/tags/* ]] && [ "$commit" != "$GITHUB_SHA" ]; }; then
        echo "$tag does not point to the expected commit" >&2
        exit 1
    fi
    if [ "$commit" = "$GITHUB_SHA" ]; then mark_published; fi
    echo "$tag already published"
    exit 0
fi
commit=$(tag_commit)
if [ -n "$commit" ] && [ "$commit" != "$GITHUB_SHA" ]; then
    echo "$tag points to a different commit" >&2
    exit 1
fi
timeout 120 gh release create "$tag" --target "$GITHUB_SHA" --title "pupinUI $tag" --generate-notes "$deb"
mark_published
