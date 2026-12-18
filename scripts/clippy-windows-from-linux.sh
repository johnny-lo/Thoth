#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
stub_dir="$here/target/windows-check-stub"
mkdir -p "$stub_dir"
cat > "$stub_dir/cc" <<'EOF'
#!/bin/sh
for a in "$@"; do
  [ "$a" = "-E" ] && { echo '#pragma message "gcc"'; exit 0; }
  [ "$a" = "-?" ] && exit 1
done
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2;;
    -o*) out="${1#-o}"; shift;;
    *) shift;;
  esac
done
[ -n "$out" ] && : > "$out"
exit 0
EOF
chmod +x "$stub_dir/cc"

cd "$here"
CC_x86_64_pc_windows_gnu="$stub_dir/cc" AR_x86_64_pc_windows_gnu=ar \
  cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings "$@"
