#!/usr/bin/env bash
# Packs built binaries into what a release holds:
#
#   ./scripts/package.sh v1.2.3 out dist
#
# out has a folder for each system, such as linux_amd64, windows_arm64 or
# linux_amd64_static, with mimir-server and mimir-one in it (see
# .github/workflows/release.yml). dist gets an archive of each, the Linux
# packages (.deb, .rpm and Arch from the glibc builds, .apk from the static
# ones; this needs nfpm) and SHA256SUMS. Running servers find updates by
# these names, so they must stay as they are.
set -euo pipefail

if [ $# -ne 3 ]; then
	echo "usage: package.sh <version> <folder of binaries> <folder for the release>" >&2
	exit 2
fi
version=$1
mkdir -p "$3"
from=$(cd "$2" && pwd) to=$(cd "$3" && pwd)
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for bin in "$from"/*/; do
	system=$(basename "$bin")
	name=mimir-server_${version}_$system
	mkdir -p "$work/$name/docs"
	# What the deploy guide installs from: the systemd units, proxy configs
	# and the guides themselves.
	cp README.md CHANGELOG.md "$work/$name/"
	cp docs/*.md "$work/$name/docs/"
	cp -r deploy "$work/$name/"
	# Uploading and downloading a file between machines drops its mode.
	install -m 0755 "$bin"/* "$work/$name/"
	case $system in
	windows_*) (cd "$work" && zip -qr -X "$to/$name.zip" "$name") ;;
	*) tar -C "$work" --sort=name --owner=0 --group=0 -czf "$to/$name.tar.gz" "$name" ;;
	esac
done

# nfpm wants 1.2.3, and reads the rest from packaging/nfpm*.yaml.
export VERSION=${version#v}
for arch in amd64 arm64; do
	export ARCH=$arch
	export BINARY=$from/linux_$arch/mimir-server
	if [ -f "$BINARY" ]; then
		for format in deb rpm archlinux; do
			nfpm package -f packaging/nfpm.yaml -p "$format" -t "$to"
		done
	fi
	export BINARY=$from/linux_${arch}_static/mimir-server
	if [ -f "$BINARY" ]; then
		nfpm package -f packaging/nfpm-alpine.yaml -p apk -t "$to"
	fi
done

cd "$to"
rm -f SHA256SUMS
sha256sum -- * > "$work/SHA256SUMS"
mv "$work/SHA256SUMS" .
ls -l
