#!/bin/sh
# One-time, macOS only: create a local self-signed code-signing identity
# "kernway studio dev" in the login keychain. scripts/build.sh signs the .app
# with it, so the signature stays the same across rebuilds and macOS keeps your
# privacy answers (Documents folder access, …) instead of asking after every
# build. Local development only: it is not a Developer ID and does not notarize.
# macOS asks for your login password once, to trust the certificate.
set -e
NAME="kernway studio dev"
KC="$HOME/Library/Keychains/login.keychain-db"
if security find-identity -v -p codesigning | grep -q "\"$NAME\""; then
  echo "\"$NAME\" already exists."; exit 0
fi
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
cat > "$T/cfg" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$T/cfg" \
  -keyout "$T/key.pem" -out "$T/cert.pem" 2>/dev/null
PASS=$(/usr/bin/openssl rand -hex 16)
/usr/bin/openssl pkcs12 -export -inkey "$T/key.pem" -in "$T/cert.pem" \
  -name "$NAME" -out "$T/id.p12" -passout "pass:$PASS"
security import "$T/id.p12" -k "$KC" -P "$PASS" -T /usr/bin/codesign >/dev/null
security add-trusted-cert -r trustRoot -p codeSign -k "$KC" "$T/cert.pem"
security find-identity -v -p codesigning | grep "\"$NAME\"" && echo "Done. Rebuild with ./scripts/build.sh."
