#!/bin/sh
# Installs Landfall's two programs, landfall and landfall-server, from a released
# download.
#
#   curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh
#
# LANDFALL_DOWNLOAD is where the release's files are, the newest release by default.
# LANDFALL_INSTALL_DIR is where the programs go: /usr/local/bin when this user may
# write there, else ~/.local/bin.
set -eu

download="${LANDFALL_DOWNLOAD:-https://github.com/kyroco/landfall/releases/latest/download}"
into="${LANDFALL_INSTALL_DIR:-}"
if [ -z "$into" ]; then
  # The first of these that is on this user's PATH and that they may write, so the programs are found by name.
  for folder in /usr/local/bin /opt/homebrew/bin "$HOME/.local/bin" "$HOME/bin"; do
    case ":$PATH:" in
      *":$folder:"*) if [ -d "$folder" ] && [ -w "$folder" ]; then into="$folder"; break; fi ;;
    esac
  done
fi
into="${into:-$HOME/.local/bin}"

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
  *)
    # Put on the PATH of every new terminal, in the files the user's shell reads when it starts.
    case "${SHELL:-}" in
      */zsh) profiles="$HOME/.zprofile" ;;
      */bash)
        # Bash reads only the first of its login files that exists, so a new one would hide the user's own.
        login="$HOME/.profile"
        for file in "$HOME/.bash_profile" "$HOME/.bash_login"; do
          if [ -e "$file" ]; then login="$file"; break; fi
        done
        profiles="$login $HOME/.bashrc"
        ;;
      *) profiles="$HOME/.profile" ;;
    esac
    line="export PATH=\"$into:\$PATH\""
    for profile in $profiles; do
      if ! grep -qxF "$line" "$profile" 2>/dev/null; then
        printf '\n# Added by the Landfall install.\n%s\n' "$line" >> "$profile"
      fi
    done
    echo "Added $into to your PATH in $(echo $profiles | sed 's/ / and /'), so a new terminal finds landfall-server; in this one, run $into/landfall-server."
    ;;
esac

