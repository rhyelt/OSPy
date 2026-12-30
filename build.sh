#!/bin/sh
# Checks the tools ospy needs, then builds and installs it.
set -e
cd "$(dirname "$0")"

missing=""
command -v grub-mkrescue >/dev/null 2>&1 || command -v grub2-mkrescue >/dev/null 2>&1 || missing=" grub-mkrescue"
for tool in cargo clang ld.lld llvm-nm objcopy xorriso mformat mcopy mdeltree; do
    command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"
done
# grub-mkrescue needs the BIOS boot files to make a bootable ISO.
[ -d /usr/lib/grub/i386-pc ] || [ -d /usr/share/grub2/i386-pc ] || [ -d /usr/lib/grub2/i386-pc ] || missing="$missing grub-i386-pc-files"

if [ -n "$missing" ]; then
    echo "Missing:$missing"
    echo "Install them with:"
    echo "  Arch:          sudo pacman -S --needed rust clang lld llvm binutils grub libisoburn mtools"
    echo "  Debian/Ubuntu: sudo apt install cargo clang lld llvm binutils grub-pc-bin grub-common xorriso mtools"
    echo "  Fedora:        sudo dnf install cargo clang lld llvm binutils grub2-pc-modules grub2-tools-extra xorriso mtools"
    exit 1
fi

cargo install --path . --locked

bin="${CARGO_HOME:-$HOME/.cargo}/bin"
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Add $bin to your PATH to run ospy." ;;
esac
echo "Done. Try: ospy build ./examples/myos/"
