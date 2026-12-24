#!/bin/bash
# Installs a small package from repositories made by build.sh with the real apt and pacman, then updates it to a newer one.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
cleanup() {
  docker rm -f olaz-repo-web olaz-repo-apt olaz-repo-pacman > /dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

export GNUPGHOME="$work/gpg"
mkdir -m 700 "$GNUPGHOME"
gpg --batch --quiet --passphrase '' --quick-generate-key 'Olaz test' ed25519 sign never
LINUX_REPO_KEY=$(gpg --batch --armor --export-secret-keys)
fingerprint=$(gpg --list-keys --with-colons | awk -F: '/^fpr/ {print $10; exit}')
gpg --armor --export > "$work/public.asc"
export LINUX_REPO_KEY OLAZ_REPO_URL=http://localhost:8000

# A site with version $1, named like the files of a release.
make_site() {
  rm -rf "$work/packages" "$work/deb" "$work/arch"
  mkdir -p "$work/packages" "$work/deb/DEBIAN" "$work/arch" "$work/site"
  for machine in amd64 arm64; do
    printf '%s\n' 'Package: olaz' "Version: $1" "Architecture: $machine" 'Maintainer: Olaz <noreply@github.com>' 'Description: test' \
      > "$work/deb/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$work/deb" "$work/packages/Olaz-$1-linux-$machine.deb" > /dev/null
  done
  printf '%s\n' 'pkgname = olaz' 'pkgbase = olaz' "pkgver = $1-1" 'pkgdesc = test' 'arch = any' 'size = 0' > "$work/arch/.PKGINFO"
  tar -C "$work/arch" --zstd -cf "$work/packages/Olaz-$1-arch-x86_64.pkg.tar.zst" .PKGINFO
  # Emptied, not replaced: the web server's container has it mounted.
  find "$work/site" -mindepth 1 -delete
  ./build.sh "$work/packages" "$work/site" "$work/public.asc"
}

make_site 0.1.0+202601010000
docker run -d --name olaz-repo-web -v "$work/site:/site:ro" python:3-alpine python3 -m http.server -d /site 8000 > /dev/null
docker run -d --name olaz-repo-apt --network container:olaz-repo-web -v "$work/site:/site:ro" ubuntu:24.04 sleep infinity > /dev/null
docker run -d --name olaz-repo-pacman --network container:olaz-repo-web -v "$work/site:/site:ro" archlinux:base sleep infinity > /dev/null
apt() { docker exec olaz-repo-apt "$@"; }
arch() { docker exec olaz-repo-pacman "$@"; }

# Only our repository: nothing here depends on the mirrors of Ubuntu and Arch.
apt sh -c 'rm -f /etc/apt/sources.list.d/*; cp /site/olaz.sources /etc/apt/sources.list.d/'
apt apt-get -o APT::Update::Error-Mode=any update
apt apt-get install -y olaz
arch pacman-key --init
arch pacman-key --add /site/olaz.asc
arch pacman-key --lsign-key "$fingerprint"
arch sh -c "sed -i '/^\[core\]/,\$d' /etc/pacman.conf; printf '[olaz]\nServer = http://localhost:8000/arch\n' >> /etc/pacman.conf"
arch pacman -Syu --noconfirm olaz

make_site 0.1.0+202601020000
apt apt-get -o APT::Update::Error-Mode=any update
apt apt-get upgrade -y
arch pacman -Syu --noconfirm
test "$(apt dpkg-query -W -f '${Version}' olaz)" = 0.1.0+202601020000
test "$(arch pacman -Q olaz)" = "olaz 0.1.0+202601020000-1"

# A changed list and a package without its signature are refused.
sed -i 's/202601020000/202601030000/' "$work/site/apt/Packages"
apt sh -c 'rm -rf /var/lib/apt/lists/*'
if apt apt-get -o APT::Update::Error-Mode=any update; then echo "apt took a changed list" >&2; exit 1; fi
make_site 0.1.0+202601040000
rm "$work"/site/arch/*.pkg.tar.zst.sig
if arch pacman -Syu --noconfirm; then echo "pacman took an unsigned package" >&2; exit 1; fi
test "$(arch pacman -Q olaz)" = "olaz 0.1.0+202601020000-1"
echo "Repositories work: install, update, unsigned files refused."
