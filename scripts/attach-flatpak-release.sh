#!/usr/bin/env bash
# Attaches the Flatpak bundle and its checksum to the GitHub release for a tag.
#
# The AppImage workflow creates the release from the signed AppImage, so this
# waits for it to appear and then uploads with --clobber, which makes a re-run
# replace the assets instead of failing.
#
# Usage: attach-flatpak-release.sh <tag> <bundle>
#   <tag> is the release tag, vX.Y.Z[-suffix]; the bundle must be named
#   Kestrel-X.Y.Z-x86_64.flatpak, the name of the release asset. The checksum
#   is written next to the bundle as <bundle>.sha256, in the same
#   "name  file" form as the AppImage checksum.
#
# GITHUB_REPOSITORY names the repository. KESTREL_RELEASE_WAIT_SECONDS bounds
# the wait for the release (1800 by default) and KESTREL_RELEASE_POLL_SECONDS
# sets the poll interval (15 by default).
set -euo pipefail

tag="${1:?usage: attach-flatpak-release.sh <tag> <bundle>}"
bundle="${2:?usage: attach-flatpak-release.sh <tag> <bundle>}"
version="${tag#v}"
name="$(basename "$bundle")"
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"

if [ "$name" != "Kestrel-$version-x86_64.flatpak" ]; then
  printf 'the bundle must be Kestrel-%s-x86_64.flatpak, not %s\n' \
    "$version" "$name" >&2
  exit 1
fi

(
  cd "$(dirname "$bundle")"
  sha256sum "$name" >"$name.sha256"
)

wait_seconds="${KESTREL_RELEASE_WAIT_SECONDS:-1800}"
poll_seconds="${KESTREL_RELEASE_POLL_SECONDS:-15}"
deadline=$((SECONDS + wait_seconds))
while :; do
  if error="$(gh release view "$tag" --repo "$repo" 2>&1 >/dev/null)"; then
    break
  fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    printf 'the GitHub release for %s did not appear within %s seconds\n' \
      "$tag" "$wait_seconds" >&2
    [ -z "$error" ] || printf '%s\n' "$error" >&2
    exit 1
  fi
  sleep "$poll_seconds"
done

gh release upload "$tag" "$bundle" "$bundle.sha256" --repo "$repo" --clobber
