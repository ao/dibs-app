#!/usr/bin/env bash
# Mint Dibs's long-lived self-signed code-signing identity, "Dibs Signing".
#
# Why this exists: macOS grants Accessibility per code signature, and an installed
# copy's updater refuses any update not signed by the same certificate leaf
# (updates::macos::check_signer). So the signing certificate is not a build detail —
# it is the identity every installed copy is locked to. It is valid for ten years, so
# the certificate's expiry cannot lock every installed copy out of updates.
#
# Why a new identity: 0.5.1 changes the bundle id, which costs the Accessibility grant
# anyway, so the certificate takes the product's name at the same moment rather than
# carrying an old name forward for the life of the app. The earlier identity is left
# in the keychain untouched.
#
# It never deletes or replaces anything: it refuses if the identity already exists.
#
# Interactive on purpose — run it yourself in a terminal:
#   * macOS asks for your login password once, to trust the certificate for code
#     signing (Keychain "Certificate Trust Settings");
#   * you choose the passphrase for the backup file it writes.
set -euo pipefail

NAME="Dibs Signing"
DAYS=3650
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"
BACKUP="$HOME/dibs-signing-identity-backup.p12"
OPENSSL=/usr/bin/openssl   # LibreSSL: its PKCS#12 is the encoding `security import` accepts.

if security find-certificate -c "$NAME" "$KEYCHAIN" >/dev/null 2>&1; then
  echo "A certificate named \"$NAME\" is already in your login keychain; nothing was changed." >&2
  echo "Its SHA-1: $(security find-certificate -c "$NAME" -Z "$KEYCHAIN" | awk '/SHA-1/{print $3}')" >&2
  exit 1
fi
if [ -e "$BACKUP" ]; then
  echo "$BACKUP already exists; move it aside first. Nothing was changed." >&2
  exit 1
fi

work="$(mktemp -d)"
chmod 700 "$work"
trap 'rm -rf "$work"' EXIT

cat > "$work/req.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
CNF

"$OPENSSL" req -x509 -newkey rsa:3072 -sha256 -days "$DAYS" -nodes \
  -config "$work/req.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null

# The import passphrase is throwaway: it only carries the key into the keychain.
transit="$("$OPENSSL" rand -hex 24)"
"$OPENSSL" pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$NAME" \
  -passout "pass:$transit" -out "$work/transit.p12"
security import "$work/transit.p12" -k "$KEYCHAIN" -P "$transit" -T /usr/bin/codesign >/dev/null

echo "macOS will now ask for your login password to trust \"$NAME\" for code signing."
security add-trusted-cert -r trustRoot -p codeSign -k "$KEYCHAIN" "$work/cert.pem"

if ! security find-identity -v -p codesigning "$KEYCHAIN" | grep -q "\"$NAME\""; then
  echo "The identity was imported but is not listed as valid for code signing." >&2
  echo "Open Keychain Access, find \"$NAME\", and set Trust → Code Signing → Always Trust." >&2
  exit 1
fi

echo
echo "Choose a passphrase for the backup file (it protects the private key):"
read -r -s -p "Passphrase: " p1; echo
read -r -s -p "Again:      " p2; echo
if [ -z "$p1" ] || [ "$p1" != "$p2" ]; then
  echo "The passphrases were empty or did not match. The identity IS installed; no backup was written." >&2
  echo "Back it up from Keychain Access (File → Export Items…, .p12) instead." >&2
  exit 1
fi
umask 077
"$OPENSSL" pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$NAME" \
  -passout "fd:3" -out "$BACKUP" 3<<<"$p1"
unset p1 p2

sha1="$("$OPENSSL" x509 -in "$work/cert.pem" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g')"
sha256="$("$OPENSSL" x509 -in "$work/cert.pem" -noout -fingerprint -sha256 | sed 's/.*=//; s/://g')"
start="$("$OPENSSL" x509 -in "$work/cert.pem" -noout -startdate | sed 's/notBefore=//')"
expiry="$("$OPENSSL" x509 -in "$work/cert.pem" -noout -enddate | sed 's/notAfter=//')"
echo
echo "Minted \"$NAME\"."
echo "SHA-1 (the leaf every installed copy will be pinned to): $sha1"
echo "SHA-256: $sha256"
echo "Valid from $start until $expiry."
echo "Backup written to $BACKUP (mode 600). Copy it somewhere offline and keep the passphrase"
echo "in a password manager — losing this identity costs every user their Accessibility grant"
echo "and stops every installed copy from accepting updates."
