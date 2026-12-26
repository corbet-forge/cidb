#!/bin/sh
# zig-shim: the two argument fixes that make `cargo zigbuild` link Mach-O correctly (found by ds-macspike, 2026-11-10).
# cargo-zigbuild runs `$CARGO_ZIGBUILD_ZIG_PATH cc -- … -target aarch64-macos-none …` for every link. Two things in that call are wrong
# for our purposes, on zig 0.14 to 0.17 alike:
#  1. A cdylib (or any crate type rustc gives an export list) arrives as `-Wl,-exported_symbols_list -Wl,<file>`. zig takes the second
#     `-Wl,<non-flag>` as a positional input and the list is lost ("unable to read exported symbols list -dead_strip"), which kills the
#     build of every throw-away dylib a dependency (irpc, agent-session, …) declares. Joined into the comma form it works.
#  2. cargo-zigbuild hard-codes `…-macos-none`, so every binary says `minos 15.0` and MACOSX_DEPLOYMENT_TARGET is ignored. With
#     ZIG_MACOS_MIN set the version goes into the triple (`aarch64-macos.11.0-none`) and both slices say that minos.
#  3. zig leaves a Mach-O header with no spare room, so `rcodesign sign` cannot add LC_CODE_SIGNATURE to an x86_64 binary ("insufficient
#     room to write code signature load command"; zig signs only the arm64 slice itself). Every macOS link therefore gets
#     `-Wl,-headerpad_max_install_names` unless the caller passed a headerpad flag; compile-only calls (-c) are left alone.
# ZIG_REAL is the real zig (mac-cross sets it). No other argument is touched.
n=$#
i=0
macos=0
compile_only=0
padded=0
while [ "$i" -lt "$n" ]; do
  a=$1
  shift
  i=$((i + 1))
  case "$a" in
    -Wl,-exported_symbols_list)
      if [ "$i" -lt "$n" ]; then
        p=$1
        shift
        i=$((i + 1))
        set -- "$@" "-Wl,-exported_symbols_list,${p#-Wl,}"
      else
        set -- "$@" "$a"
      fi
      ;;
    -c) compile_only=1; set -- "$@" "$a" ;;
    -Wl,-headerpad* | -headerpad*) padded=1; set -- "$@" "$a" ;;
    aarch64-macos-none | x86_64-macos-none)
      macos=1
      if [ -n "${ZIG_MACOS_MIN:-}" ]; then
        set -- "$@" "${a%-none}.${ZIG_MACOS_MIN}-none"
      else
        set -- "$@" "$a"
      fi
      ;;
    *) set -- "$@" "$a" ;;
  esac
done
if [ "$macos" = 1 ] && [ "$compile_only" = 0 ] && [ "$padded" = 0 ]; then
  set -- "$@" -Wl,-headerpad_max_install_names
fi
exec "${ZIG_REAL:?ZIG_REAL must name the real zig}" "$@"
