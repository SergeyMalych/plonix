#!/usr/bin/env bash
# Sign and notarize the Mac app of a draft release on your own Mac, then
# publish the release.
#
# Pushing a tag builds the release in CI as a draft (see docs/releasing.md).
# This script finishes it: it downloads that build's Plonix.app, signs it with
# the Developer ID certificate in your keychain, notarizes and staples it,
# rebuilds the disk image, the zip and the update package from the signed app,
# signs the update package with the update key, puts its signature in
# latest.json, uploads all of them over the CI files, drops the "not
# notarized" part of the notes and publishes the release.
#
# Usage:
#   scripts/macos/release.sh [options] vX.Y.Z
#
# Options:
#   --no-publish   Upload the signed files but leave the release a draft.
#   -h, --help     Show this help.
#
# A run that stops part way (for example because the screen locked) keeps its
# work in ~/Plonix/release-work/<tag>; run the same command again to continue.
#
# Settings (environment variables, all optional). Put the ones you always
# use in ~/Plonix/signing.env (lines like APPLE_TEAM_ID=AB12CD34EF); the
# script reads it first, and variables set on the command line win.
#   APPLE_TEAM_ID            Sign with the Developer ID Application identity of
#                            this team (the 10 characters in parentheses in
#                            `security find-identity -v -p codesigning`).
#                            Needed when the keychain has more than one.
#   APPLE_SIGNING_IDENTITY   Full identity name to sign with. Default: the
#                            one Developer ID Application identity in your
#                            keychain, or the one of APPLE_TEAM_ID.
#   APPLE_KEYCHAIN_PROFILE   notarytool profile saved with
#                            `xcrun notarytool store-credentials`.
#                            Default: plonix-notary.
#   PLONIX_UPDATER_KEY       Update signing key file.
#                            Default: ~/Plonix/signing-keys/plonix-updater.key
#   TAURI_SIGNING_PRIVATE_KEY_PASSWORD  Its password, if it has one.
#   PLONIX_REPO              Default: SergeyMalych/plonix
#   PLONIX_RELEASE_WORK      Work folder. Default: ~/Plonix/release-work/<tag>
#   PLONIX_SIGNING_ENV       Settings file. Default: ~/Plonix/signing.env
#
# Needs: Xcode command line tools, gh (signed in), jq, and npx or cargo tauri.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="${PLONIX_REPO:-SergeyMalych/plonix}"
publish=true
tag=""

usage() {
  sed -n '2,/^$/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
  echo "error: $*" >&2
  exit 1
}

step() {
  echo
  echo "==> $*"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --no-publish) publish=false ;;
    -h | --help)
      usage
      exit 0
      ;;
    -*) die "unknown option $1 (see --help)" ;;
    *)
      [ -z "$tag" ] || die "only one tag, please"
      tag="$1"
      ;;
  esac
  shift
done

[ -n "$tag" ] || die "give the release tag, for example v0.6.0 (see --help)"
case "$tag" in v*) ;; *) die "the tag starts with v, for example v0.6.0" ;; esac
[ "$(uname -s)" = Darwin ] || die "this script runs on macOS only"
for tool in gh jq xcrun codesign hdiutil ditto; do
  command -v "$tool" >/dev/null || die "$tool is not installed"
done
if command -v npx >/dev/null; then
  tauri=(npx --yes @tauri-apps/cli@2)
elif cargo tauri --version >/dev/null 2>&1; then
  tauri=(cargo tauri)
else
  die "install Node.js (for npx) or the Tauri CLI (cargo install tauri-cli)"
fi

# Settings saved on this Mac. Variables already set in the environment win.
signing_env="${PLONIX_SIGNING_ENV:-$HOME/Plonix/signing.env}"
if [ -f "$signing_env" ]; then
  while IFS='=' read -r name value; do
    case "$name" in
      APPLE_TEAM_ID | APPLE_SIGNING_IDENTITY | APPLE_KEYCHAIN_PROFILE | PLONIX_UPDATER_KEY | PLONIX_REPO) ;;
      *) continue ;;
    esac
    value="${value%\"}"
    value="${value#\"}"
    [ -n "${!name:-}" ] || printf -v "$name" '%s' "$value"
  done < <(sed -e 's/^[[:space:]]*export[[:space:]]*//' -e 's/[[:space:]]*$//' "$signing_env" | grep -E '^[A-Z_]+=')
  repo="${PLONIX_REPO:-$repo}"
fi

export APPLE_KEYCHAIN_PROFILE="${APPLE_KEYCHAIN_PROFILE:-plonix-notary}"
updater_key="${PLONIX_UPDATER_KEY:-$HOME/Plonix/signing-keys/plonix-updater.key}"
[ -f "$updater_key" ] || die "update key not found at $updater_key (set PLONIX_UPDATER_KEY)"

if [ -z "${APPLE_SIGNING_IDENTITY:-}" ]; then
  identities="$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | sort -u)"
  [ -n "$identities" ] || die "no Developer ID Application identity in your keychain (docs/releasing.md, step 2)"
  if [ -n "${APPLE_TEAM_ID:-}" ]; then
    identities="$(grep -F "($APPLE_TEAM_ID)" <<<"$identities" || true)"
    [ -n "$identities" ] || die "no Developer ID Application identity of team $APPLE_TEAM_ID in your keychain (docs/releasing.md, step 2)"
  fi
  count="$(grep -c . <<<"$identities" || true)"
  if [ "$count" -ne 1 ]; then
    echo "Developer ID Application identities in your keychain:" >&2
    sed 's/^/  /' <<<"$identities" >&2
    die "several Developer ID identities; pick a team with APPLE_TEAM_ID (or put APPLE_TEAM_ID=... in $signing_env)"
  fi
  APPLE_SIGNING_IDENTITY="$identities"
fi
# The team is the part in parentheses at the end of the identity name.
team="$(sed -n 's/.*(\([A-Z0-9]\{10\}\))$/\1/p' <<<"$APPLE_SIGNING_IDENTITY")"
if [ -n "${APPLE_TEAM_ID:-}" ] && [ "$team" != "$APPLE_TEAM_ID" ]; then
  die "APPLE_SIGNING_IDENTITY is of team ${team:-unknown}, not APPLE_TEAM_ID $APPLE_TEAM_ID"
fi
export APPLE_SIGNING_IDENTITY
export PLONIX_EXPECT_TEAM_ID="$team"
unset APPLE_CERTIFICATE APPLE_ID APPLE_API_KEY

step "Checking the release"
info="$(gh release view "$tag" --repo "$repo" --json isDraft,assets)" ||
  die "no release $tag in $repo yet; wait for the Release workflow to finish"
echo "Signing as: $APPLE_SIGNING_IDENTITY"
echo "Apple team: ${team:-unknown}"
echo "Notarizing with the keychain profile: $APPLE_KEYCHAIN_PROFILE"
xcrun notarytool history --keychain-profile "$APPLE_KEYCHAIN_PROFILE" >/dev/null ||
  die "the notarytool profile $APPLE_KEYCHAIN_PROFILE does not work (docs/releasing.md, step 3)"
[ "$(jq -r .isDraft <<<"$info")" = true ] ||
  echo "Note: $tag is already published. Its Mac files will be replaced."

# The work folder is kept until the release is published, so a run that
# stops (a locked screen hides the notarytool profile, the network drops, the
# Mac sleeps) picks up where it stopped: a stapled app or disk image is not
# signed or sent to Apple again.
work="${PLONIX_RELEASE_WORK:-$HOME/Plonix/release-work/$tag}"
mkdir -p "$work"
cd "$work"
echo "Work folder: $work"

# Keep the Mac and its display awake while this runs: a locked screen hides
# the notarytool profile from the keychain.
caffeinate -dimsu -w $$ &

notary_ready() {
  xcrun notarytool history --keychain-profile "$APPLE_KEYCHAIN_PROFILE" >/dev/null 2>&1 ||
    die "the notarytool profile $APPLE_KEYCHAIN_PROFILE can't be read. Is the screen locked? Unlock the Mac and run this again: it continues from $work"
}

app="$work/unpacked/Plonix.app"
if [ -d "$app" ] && xcrun stapler validate "$app" >/dev/null 2>&1; then
  step "Plonix.app is already signed and notarized (from an earlier run)"
else
  step "Downloading the build from CI"
  rm -rf unpacked out dmg Plonix-macOS.zip latest.json
  gh release download "$tag" --repo "$repo" --pattern Plonix-macOS.zip --pattern latest.json
  ditto -x -k Plonix-macOS.zip unpacked
  [ -d "$app" ] || die "Plonix-macOS.zip has no Plonix.app"

  step "Signing and notarizing Plonix.app"
  notary_ready
  "$here/sign-and-notarize.sh" "$app"
fi

out="$work/out"
mkdir -p "$out"

if [ -f "$out/Plonix-macOS.dmg" ] && xcrun stapler validate "$out/Plonix-macOS.dmg" >/dev/null 2>&1; then
  step "The disk image is already notarized (from an earlier run)"
else
  step "Building the disk image"
  rm -rf "$work/dmg" "$out/Plonix-macOS.dmg"
  stage="$work/dmg"
  mkdir -p "$stage"
  ditto "$app" "$stage/Plonix.app"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname Plonix -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$out/Plonix-macOS.dmg"
  codesign --force --sign "$APPLE_SIGNING_IDENTITY" --timestamp "$out/Plonix-macOS.dmg"

  step "Notarizing the disk image"
  notary_ready
  xcrun notarytool submit "$out/Plonix-macOS.dmg" --keychain-profile "$APPLE_KEYCHAIN_PROFILE" --wait --output-format json >dmg.json || true
  cat dmg.json
  echo
  [ "$(plutil -extract status raw -o - dmg.json 2>/dev/null)" = Accepted ] || die "the disk image was not accepted"
  xcrun stapler staple "$out/Plonix-macOS.dmg"
fi
hdiutil verify "$out/Plonix-macOS.dmg"
spctl --assess --type open --context context:primary-signature -vvv "$out/Plonix-macOS.dmg"

step "Writing the zip and the update package"
ditto -c -k --keepParent "$app" "$out/Plonix-macOS.zip"
COPYFILE_DISABLE=1 tar -czf "$out/Plonix-macOS.app.tar.gz" -C "$work/unpacked" Plonix.app
"${tauri[@]}" signer sign --private-key-path "$updater_key" \
  --password "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" "$out/Plonix-macOS.app.tar.gz"
[ -s "$out/Plonix-macOS.app.tar.gz.sig" ] || die "the update package was not signed"
jq --rawfile sig "$out/Plonix-macOS.app.tar.gz.sig" \
  '.platforms["darwin-aarch64"].signature = $sig | .platforms["darwin-x86_64"].signature = $sig' \
  latest.json >"$out/latest.json"

step "Uploading to the release"
gh release upload "$tag" --repo "$repo" --clobber \
  "$out/Plonix-macOS.dmg" "$out/Plonix-macOS.zip" "$out/Plonix-macOS.app.tar.gz" "$out/latest.json"

step "Updating the release notes"
gh release view "$tag" --repo "$repo" --json body --jq .body >notes.md
# The notes CI writes for an app that is not notarized have a section on how
# to open it the first time; the app is notarized now.
awk '
  /^### Opening Plonix the first time/ { skip = 1; next }
  /^### / { skip = 0 }
  !skip { print }
' notes.md >notes-signed.md
gh release edit "$tag" --repo "$repo" --notes-file notes-signed.md

if [ "$publish" = true ]; then
  step "Publishing $tag"
  gh release edit "$tag" --repo "$repo" --draft=false --latest
  cd /
  rm -rf "$work"
  echo
  echo "Done: https://github.com/$repo/releases/tag/$tag"
else
  echo
  echo "Done. $tag is still a draft: publish it on GitHub, or run"
  echo "  gh release edit $tag --repo $repo --draft=false --latest"
fi
