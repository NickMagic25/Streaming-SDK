#!/usr/bin/env bash
# One SDL per process: no built binary or module may link SDL 2, and no source
# or workflow may still ask for it.
#
#     scripts/check-one-sdl.sh <build directory>
#
# Exit 0 when clean, 1 otherwise.
set -u

[ $# -eq 1 ] && [ -d "$1" ] || { echo "usage: $0 <build directory>" >&2; exit 1; }
dir=$(cd "$1" && pwd) || exit 1
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1

case $(uname -s) in
  Darwin) list() { otool -L "$1"; } ;;
  *) list() { ldd "$1"; } ;;
esac

bad=0
checked=0
while IFS= read -r -d '' file; do
  # Mach-O, universal, ELF or PE, by magic number.
  case $(od -An -N4 -tx1 "$file" 2>/dev/null | tr -d ' \n') in
    cffaedfe | cefaedfe | cafebabe | 7f454c46 | 4d5a*) ;;
    *) continue ;;
  esac
  checked=$((checked + 1))
  # The first line of otool output is the file's own path.
  found=$(list "$file" 2>/dev/null | grep -v ':$' | grep -i 'SDL2')
  if [ -n "$found" ]; then
    echo "links SDL 2: $file"
    echo "$found"
    bad=1
  fi
done < <(find "$dir" -type f ! -name '*.o' ! -name '*.obj' -print0)

if [ "$checked" -eq 0 ]; then
  echo "no binaries under $dir"
  bad=1
fi

sources=$(git -C "$root" grep -nIE '<SDL\.h>|SDL2/|pkg-config[^|]*sdl2|"sdl2"' -- \
  . ':(exclude)scripts/check-one-sdl.sh' ':(exclude)*.md')
status=$?
if [ "$status" -eq 0 ]; then
  echo "SDL 2 still named in sources:"
  echo "$sources"
  bad=1
elif [ "$status" -ne 1 ]; then
  echo "git grep failed"
  bad=1
fi

[ "$bad" -eq 0 ] && echo "one-sdl: $checked binaries and the sources name no SDL 2"
exit "$bad"
