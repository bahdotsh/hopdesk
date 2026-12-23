#!/bin/sh
# Type-checks the Windows code on a Mac, which has no Windows C compiler. The
# C parts are replaced with empty files, so this finds mistakes in the Rust
# code and can never make a program that runs.
set -eu
cd "$(dirname "$0")/.."
fake=target/win/fake-cc
mkdir -p "$fake"
cat > "$fake/clang-cl" <<'PY'
#!/usr/bin/env python3
import sys

args = sys.argv[1:]
if "-E" in args or "/E" in args:
    print("clang")
for i, arg in enumerate(args):
    out = args[i + 1] if arg == "-o" else None
    for start in ("-Fo", "/Fo", "/OUT:", "/out:", "-OUT:", "-out:"):
        if arg.startswith(start):
            out = arg[len(start):]
    if out:
        open(out, "wb").close()
PY
cp "$fake/clang-cl" "$fake/llvm-lib"
chmod +x "$fake/clang-cl" "$fake/llvm-lib"
at="$PWD/$fake"
export CARGO_TARGET_DIR=target/win AWS_LC_SYS_PREBUILT_NASM=1
export CC_x86_64_pc_windows_msvc="$at/clang-cl" CXX_x86_64_pc_windows_msvc="$at/clang-cl"
export AR_x86_64_pc_windows_msvc="$at/llvm-lib"
cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
