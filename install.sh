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
# Homebrew keeps track of the programs it installed, so it alone replaces them.
IFS=:
for folder in $PATH; do
  case "$(readlink "$folder/landfall-server" 2>/dev/null)" in
    */Cellar/landfall/*)
      echo "Homebrew installed the Landfall in $folder, so nothing was changed; to update it, run: brew upgrade landfall" >&2
      exit 1
      ;;
  esac
done
unset IFS
if [ -z "$into" ]; then
  # An older Landfall already on PATH is replaced where it is, so typing its name runs the new one.
  IFS=:
  for folder in $PATH; do
    if { [ -e "$folder/landfall" ] || [ -e "$folder/landfall-server" ]; } && [ -w "$folder" ]; then
      into="$folder"
      break
    fi
  done
  unset IFS
fi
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
replaced=""
for program in landfall landfall-server; do
  if [ -e "$into/$program" ]; then replaced=", in place of the copies that were there"; fi
done
# Both are moved in only once both passed, each in whole, so a running program keeps working.
for program in landfall landfall-server; do
  mv -f "$work/$program-$machine" "$into/$program"
done

"$into/landfall" --version
echo "Installed landfall and landfall-server in $into$replaced."
# Any other Landfall on PATH would hide this one or be hidden by it, so only one is left.
removed=""
kept=""
IFS=:
for folder in $PATH; do
  [ "$folder" -ef "$into" ] && continue
  for program in landfall landfall-server; do
    old="$folder/$program"
    # Only a program that says it is Landfall is taken away.
    if [ -f "$old" ] && "$old" --version 2>/dev/null | grep -q "^$program "; then
      if rm -f "$old" 2>/dev/null && [ ! -e "$old" ]; then removed="$removed $old"; else kept="$kept $old"; fi
    fi
  done
done
unset IFS
again="run landfall-server stop and then landfall-server start --stay-up in its clone, with the same flags you first started it with"
if [ -n "$removed$kept" ]; then
  # A server looks for its new version where it was started from, and this one is elsewhere.
  echo "A server or helper that was started from another copy keeps the old version until it starts again: for a server started with --stay-up, $again."
elif [ -n "$replaced" ]; then
  echo "A server newer than 1.2.0 that is already running goes on as this version by itself once the work it has in hand is done. An older one, and a helper, keep the version they have until they start again: for a server started with --stay-up, $again."
fi
if [ -n "$removed" ]; then
  echo "Removed the other Landfall copies on your PATH:$removed."
fi
if [ -n "$kept" ]; then
  echo "Could not remove the other Landfall copies at$kept; delete them, or typing their names may run them instead of the ones in $into." >&2
fi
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
echo "To start the server, run landfall-server start in a clone of your repository, with --stay-up to keep it running."
