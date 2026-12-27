#!/usr/bin/env bash
# Installs Switchboard for the current user, or removes it again with --uninstall.
set -euo pipefail
unset CDPATH

fail() {
  printf 'install.sh: %s\n' "$1" >&2
  exit 1
}

action=install
case "$#:${1:-}" in
  0:) ;;
  1:--uninstall) action=uninstall ;;
  *)
    printf 'Usage: install.sh [--uninstall]\n' >&2
    exit 2
    ;;
esac

[[ ${HOME:-} == /* ]] || fail 'HOME is not set to an absolute path.'
data_home=${XDG_DATA_HOME:-}
[[ $data_home == /* ]] || data_home=$HOME/.local/share
config_home=${XDG_CONFIG_HOME:-}
[[ $config_home == /* ]] || config_home=$HOME/.config

packaging=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(dirname -- "$packaging")
bin_dir=$HOME/.local/bin
binary=$bin_dir/switchboard
hicolor=$data_home/icons/hicolor
scalable_icon=$hicolor/scalable/apps/switchboard-native.svg
applications=$data_home/applications
desktop_file=$applications/switchboard-native.desktop
autostart_entry=$config_home/autostart/switchboard-native.desktop

case $binary in
  *[\"\`\$\\%[:cntrl:]]*) fail "A desktop file cannot start a program from $bin_dir." ;;
esac
# An absolute path, because the desktop session may not have ~/.local/bin on its PATH.
quoted_line="Exec=\"$binary\" %u"
exec_line=$quoted_line
# Without a known desktop, xdg-open skips an entry whose program is in quotes.
[[ $binary == *[!A-Za-z0-9/._+-]* ]] || exec_line="Exec=$binary %u"

# The desktop file is the sign that the other files are ours: written before the binary, removed last.
is_installed() {
  [[ -f $desktop_file ]] && grep -qxF -e "$exec_line" -e "$quoted_line" -- "$desktop_file"
}

temp=
trap '[[ -z $temp ]] || rm -f -- "$temp"' EXIT

# Renames a finished copy into place, so a running binary keeps its own file.
put() {
  local mode=$1 source=$2 target=$3
  mkdir -p -- "$(dirname -- "$target")"
  temp=$(mktemp -- "$target.XXXXXX")
  cat -- "$source" >"$temp"
  chmod -- "$mode" "$temp"
  mv -fT -- "$temp" "$target"
  temp=
}

refresh_caches() {
  if [[ -d $hicolor ]]; then
    touch -- "$hicolor"
    # Creating a cache where there is none would hide icons that other programs add later.
    if [[ -f $hicolor/icon-theme.cache ]] && command -v gtk-update-icon-cache >/dev/null; then
      gtk-update-icon-cache -q -t -f -- "$hicolor"
    fi
  fi
  if [[ -d $applications ]] && command -v update-desktop-database >/dev/null; then
    update-desktop-database -q -- "$applications"
  fi
}

if [[ $action == uninstall ]]; then
  is_installed || fail "Switchboard was not installed here by this script ($desktop_file)."
  rm -f -- "$binary" "$scalable_icon"
  # The app writes this entry itself; one that starts another copy of the app is left alone.
  if [[ -f $autostart_entry ]] && grep -qxF -- "Exec=\"$binary\"" "$autostart_entry"; then
    rm -f -- "$autostart_entry"
  fi
  for size in 48 128 256; do
    rm -f -- "$hicolor/${size}x$size/apps/switchboard-native.png"
  done
  rm -f -- "$desktop_file"
  refresh_caches
  printf 'Removed Switchboard. Your services, their site data, your todos and your snippets are still in %s\n' "$data_home/switchboard-native"
  printf 'A key that you saved for translation is still in your password store.\n'
  exit 0
fi

if [[ -e $binary || -L $binary ]] && ! is_installed; then
  fail "$binary already exists and was not installed by this script. Move it away first."
fi

cd -- "$repo"
# An explicit target fixes the output folder, whatever build target the user has configured.
host=$(rustc -vV | sed -n 's/^host: //p')
cargo build --release --offline --target "$host" --target-dir "$repo/target"

desktop_entry=$(exec_line=$exec_line awk '/^Exec=/ { print ENVIRON["exec_line"]; next } { print }' \
  "$packaging/switchboard-native.desktop")

for size in 48 128 256; do
  put 644 "$packaging/switchboard-native-$size.png" "$hicolor/${size}x$size/apps/switchboard-native.png"
done
put 644 "$packaging/switchboard-native.svg" "$scalable_icon"
put 644 <(printf '%s\n' "$desktop_entry") "$desktop_file"
put 755 "$repo/target/$host/release/switchboard-native" "$binary"
refresh_caches

printf 'Installed %s\n' "$binary"
case ":${PATH:-}:" in
  *":$bin_dir:"*) ;;
  *) printf 'Warning: %s is not on your PATH, so typing "switchboard" in a terminal will not work. The app menu entry will.\n' "$bin_dir" >&2 ;;
esac
