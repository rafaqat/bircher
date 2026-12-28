#!/bin/sh
# Puts the pinned llama.cpp server and the libraries it loads into src-tauri/binaries/llama.
#
# The files come from one release archive of ggml-org/llama.cpp (v1.2.0, build b13368), checked against its
# SHA-256. To update: change tag and sha256 below, run the script, then run
# `cargo test --test real_llm -- --ignored`.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
tag=b13368
sha256=615d610946ca893197d29d6fe4fced29db4a65aafc06c6883617902cdf8b066c
url="https://github.com/ggml-org/llama.cpp/releases/download/$tag/llama-$tag-bin-macos-arm64.tar.gz"
dest="$root/src-tauri/binaries/llama"
stamp="$tag $sha256"

if [ "$(cat "$dest/.pinned" 2>/dev/null)" = "$stamp" ] && [ -x "$dest/llama-server" ]; then
    echo "llama.cpp $tag is in $dest"
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --output "$work/llama.tar.gz" "$url"
echo "$sha256  $work/llama.tar.gz" | shasum -a 256 --check --quiet
mkdir "$work/x"
tar -xzf "$work/llama.tar.gz" -C "$work/x"
from="$work/x/llama-$tag"

# llama-server and each library that it or one of its libraries names with @rpath.
rm -rf "$dest"
mkdir -p "$dest"
todo=llama-server
while [ -n "$todo" ]; do
    next=
    for name in $todo; do
        [ -e "$dest/$name" ] && continue
        cp -L "$from/$name" "$dest/$name"
        for dep in $(otool -L "$from/$name" | sed -n 's|^[[:space:]]*@rpath/\([^ ]*\) .*|\1|p'); do
            [ -e "$dest/$dep" ] || next="$next $dep"
        done
    done
    todo=$next
done
cp "$from/LICENSE" "$dest/LICENSE"
echo "$stamp" > "$dest/.pinned"
"$dest/llama-server" --version 2>&1 | head -1
echo "llama.cpp $tag is in $dest: $(ls "$dest" | wc -l | tr -d ' ') files"
