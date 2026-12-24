#!/bin/bash
# Makes the signed APT and Pacman repositories out of a folder of packages, as a web site:
#   LINUX_REPO_KEY="$(cat private.asc)" ./build.sh <packages> <site> <public key>
# Fails when the signatures do not match the public key, which is what people's machines trust.
set -euo pipefail
packages=$1 site=$2 public=$3
url=https://linhsayshii.github.io/olazpc-rust
GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --import <<< "$LINUX_REPO_KEY"
mkdir -p "$site/apt" "$site/arch"
cp "$public" "$site/olaz.asc"

# APT, a flat repository: one list for x86-64 and ARM.
cp "$packages"/*.deb "$site/apt/"
(cd "$site/apt" && dpkg-scanpackages --multiversion . > Packages)
release=$(cd "$site/apt" && apt-ftparchive -o APT::FTPArchive::Release::Origin=Olaz -o APT::FTPArchive::Release::Label=Olaz release .)
gpg --batch --digest-algo SHA512 --clearsign -o "$site/apt/InRelease" <<< "$release"
{
  printf '%s\n' 'Types: deb' "URIs: ${OLAZ_REPO_URL:-$url}/apt/" 'Suites: ./' 'Signed-By:'
  sed 's/^$/./; s/^/ /' "$public"
} > "$site/olaz.sources"

# Pacman. repo-add comes from Arch; it never sees the key. It leaves links, which a web site has no use for.
cp "$packages"/*.pkg.tar.zst "$site/arch/"
docker run --rm -v "$(realpath "$site/arch"):/repo" archlinux:base bash -euc "
  cd /repo
  repo-add -q olaz.db.tar.gz *.pkg.tar.zst
  for list in db files; do rm olaz.\$list; mv olaz.\$list.tar.gz olaz.\$list; done
  chown $(id -u):$(id -g) *"
for file in "$site"/arch/*; do gpg --batch --digest-algo SHA512 --detach-sign "$file"; done

gpg --dearmor < "$public" > "$GNUPGHOME/public.gpg"
gpgv --keyring "$GNUPGHOME/public.gpg" "$site/apt/InRelease"
for signature in "$site"/arch/*.sig; do gpgv --keyring "$GNUPGHOME/public.gpg" "$signature" "${signature%.sig}"; done
