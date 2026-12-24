#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
  echo "This preview requires Linux x86_64." >&2; exit 1
fi
(cd "$here" && sha256sum -c SHA256SUMS.txt)
if ldd "$here/prime-files" | grep -q 'not found'; then
  echo "Missing shared library dependencies." >&2; ldd "$here/prime-files"; exit 1
fi
bindir="$HOME/.local/bin"
datadir="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$bindir" "$datadir/applications" "$datadir/icons/hicolor/256x256/apps" "$datadir/doc/prime-files"
install -m755 "$here/prime-files" "$bindir/.prime-files.installing"
mv -f "$bindir/.prime-files.installing" "$bindir/prime-files"
install -m644 "$here/prime-files.png" "$datadir/icons/hicolor/256x256/apps/prime-files.png"
sed "s|^Exec=prime-files |Exec=$bindir/prime-files |" "$here/prime-files.desktop" > "$datadir/applications/prime-files.desktop"
install -m644 "$here/LICENSE" "$datadir/doc/prime-files/LICENSE"
command -v update-desktop-database >/dev/null && update-desktop-database "$datadir/applications" || :
printf 'Installed Prime Files to %s\n' "$bindir/prime-files"
