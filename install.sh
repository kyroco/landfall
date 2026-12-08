#!/bin/sh
# Installs Landfall's two programs, landfall and landfall-server, from a released
# download, and with "connect ..." after it also connects this machine's agent,
# or with "setup ..." makes this Mac serve a GitHub repository to cloud agents.
#
#   curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
#   curl -fsSL .../install.sh | LANDFALL_TOKEN=<token> sh -s -- connect --server <address> --name <agent>
#   curl -fsSL .../install.sh | sh -s -- setup <owner/name> --address <host name> [--branch <name>] [--agents <count>]
#
# LANDFALL_DOWNLOAD is where the release's files are, the newest release by default.
# LANDFALL_INSTALL_DIR is where the programs go: /usr/local/bin when this user may
# write there, else ~/.local/bin.
set -eu

download="${LANDFALL_DOWNLOAD:-https://github.com/kyroco/landfall/releases/latest/download}"
if [ -n "${LANDFALL_INSTALL_DIR:-}" ]; then
  into="$LANDFALL_INSTALL_DIR"
elif [ -d /usr/local/bin ] && [ -w /usr/local/bin ]; then
  into=/usr/local/bin
else
  into="$HOME/.local/bin"
fi

case "$(uname -s) $(uname -m)" in
  "Linux x86_64") machine=linux-x86_64 ;;
  "Darwin arm64") machine=mac-arm64 ;;
  *)
    echo "Landfall is released for Linux x86_64 and Mac arm64, and this machine is $(uname -s) $(uname -m); build it from source on this machine instead." >&2
    exit 1
    ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
  sha() { sha256sum "$1" | cut -d ' ' -f 1; }
else
  sha() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
fi

mkdir -p "$into"
# Inside the install folder, where programs must be able to run, so a /tmp that forbids it does not matter.
work="$(mktemp -d "$into/.landfall-install.XXXXXX")"
trap 'rm -rf "$work"' EXIT

fetch() {
  curl -fsSL -o "$work/$1" "$download/$1" || {
    echo "Could not download $download/$1; check this machine reaches GitHub, then run the install again." >&2
    exit 1
  }
}

fetch SHA256SUMS
for program in landfall landfall-server; do
  file="$program-$machine"
  fetch "$file"
  # A download that does not match the release's own sum is never installed.
  if [ "$(sha "$work/$file")" != "$(grep " $file\$" "$work/SHA256SUMS" | cut -d ' ' -f 1)" ]; then
    echo "The download of $file does not match the release's SHA256SUMS; run the install again." >&2
    exit 1
  fi
  chmod 755 "$work/$file"
  # Tried before it is put in place, so a machine that cannot run it keeps what it had.
  if ! "$work/$file" --version >/dev/null 2>&1; then
    echo "This machine cannot run $file, so nothing was installed; Landfall's Linux programs need glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or newer) and an install folder that allows running programs, so set LANDFALL_INSTALL_DIR to one, or build Landfall from source here." >&2
    exit 1
  fi
done
# Both are moved in only once both passed, each in whole, so a running program keeps working.
for program in landfall landfall-server; do
  mv -f "$work/$program-$machine" "$into/$program"
done

"$into/landfall" --version
echo "Installed landfall and landfall-server in $into."
case ":$PATH:" in
  *":$into:"*) ;;
  *) echo "$into is not on your PATH; add it, for example with: export PATH=\"$into:\$PATH\"" ;;
esac

if [ "${1:-}" = connect ]; then
  exec "$into/landfall" "$@"
fi
if [ "${1:-}" = setup ]; then
  exec "$into/landfall-server" "$@"
fi
