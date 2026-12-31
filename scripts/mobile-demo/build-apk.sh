#!/usr/bin/env bash
# Builds the pinned test app with the Android SDK's command-line tools.
# Pins every certificate in api.github.com's chain (SPKI SHA-256), so the
# app works on a normal network and refuses any other certificate.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$here/build}"
sdk="${ANDROID_HOME:-$ANDROID_SDK_ROOT}"
bt="$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)"
jar="$(ls -d "$sdk"/platforms/android-* | sort -V | tail -1)/android.jar"
rm -rf "$out" && mkdir -p "$out/res/xml" "$out/classes" "$out/compiled"

pins=""
openssl s_client -connect api.github.com:443 -servername api.github.com -showcerts </dev/null 2>/dev/null \
  | awk '/BEGIN CERT/{n++} n{print > ("'"$out"'/chain" n ".pem")} /END CERT/{}'
for f in "$out"/chain*.pem; do
  pin=$(openssl x509 -in "$f" -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -binary | base64)
  pins="$pins            <pin digest=\"SHA-256\">$pin</pin>\n"
done
[ -n "$pins" ] || { echo "no certificates read from api.github.com" >&2; exit 1; }
printf '<?xml version="1.0" encoding="utf-8"?>\n<network-security-config>\n    <domain-config>\n        <domain includeSubdomains="false">api.github.com</domain>\n        <pin-set>\n%b        </pin-set>\n    </domain-config>\n</network-security-config>\n' "$pins" > "$out/res/xml/network_security_config.xml"
cat "$out/res/xml/network_security_config.xml"

"$bt/aapt2" compile --dir "$out/res" -o "$out/compiled/res.zip"
"$bt/aapt2" link -I "$jar" --manifest "$here/app/AndroidManifest.xml" -o "$out/unsigned.apk" "$out/compiled/res.zip"
javac --release 11 -classpath "$jar" -d "$out/classes" $(find "$here/app/src" -name '*.java')
"$bt/d8" --lib "$jar" --min-api 24 --output "$out" $(find "$out/classes" -name '*.class')
(cd "$out" && zip -q unsigned.apk classes.dex)
"$bt/zipalign" -f 4 "$out/unsigned.apk" "$out/aligned.apk"
keytool -genkeypair -keystore "$out/test.jks" -storepass plonix -keypass plonix -alias test -keyalg RSA -keysize 2048 -validity 365 -dname "CN=Pinned test app" >/dev/null 2>&1
"$bt/apksigner" sign --ks "$out/test.jks" --ks-pass pass:plonix --out "$out/pinned.apk" "$out/aligned.apk"
echo "$out/pinned.apk"
