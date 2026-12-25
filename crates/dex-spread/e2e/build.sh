#!/bin/bash
# Compile the mock contracts into out/ (runtime bytecode, loaded with anvil_setCode by seed.py).
set -eu
E=$(cd "$(dirname "$0")" && pwd)
"${SOLC:-solc}" --optimize --bin-runtime --overwrite -o "$E/out" "$E"/contracts/*.sol >/dev/null
ls "$E/out" | wc -l | xargs echo "contracts built:"
