#!/usr/bin/env bash
# Package an already-built target/release/megasip as a .deb, an .rpm and/or a .tgz.
#
#   packaging/linux-package.sh <source dir> <output dir> [deb] [rpm] [tgz]
#
# With no formats given, makes all three. Run on the architecture being packaged (CI uses
# native x86_64 and arm64 runners) and on the distribution the package is for: the .deb
# and .tgz on Debian (dpkg-dev), the .rpm on Fedora (rpm-build). The binary calls a few
# Qt-private functions (see below), and Fedora's Qt names those differently from
# Debian's, so one binary can't serve both. The source dir is the checkout the
# binary was built from: the version comes from its Cargo.toml and the desktop files from
# its data/. This script may come from a newer commit than the source, so that an older
# tag can be packaged again.
#
# Library dependencies are worked out from the binary (dpkg-shlibdeps for the .deb,
# rpmbuild's own ELF scan for the .rpm). The QML modules and the SVG plugin are loaded at
# run time, so those are listed by hand below.
set -euo pipefail

src="$(cd "$1" && pwd)"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
shift 2
formats="${*:-deb rpm tgz}"
want() { case " $formats " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$src/Cargo.toml" | head -n1)"
[ -n "$version" ] || { echo "no version in $src/Cargo.toml" >&2; exit 1; }
arch="$(uname -m)" # x86_64 or aarch64, as rpm and tarball names use them
bin="${CARGO_TARGET_DIR:-$src/target}/release/megasip"
[ -x "$bin" ] || { echo "$bin is missing; build it first" >&2; exit 1; }

summary="Voice-only SIP softphone, built in Rust, inspired by MicroSIP"
description="MegaSIP is a voice-only SIP softphone for Linux desktops: multiple accounts,
UDP/TCP/TLS, SRTP, hold, transfer, conference, call history, contacts and
sip:/tel: links. It uses the system's Qt 6, and Plasma's style and
notifications when they are installed."
url="https://github.com/tmcqueen/megasip"
maintainer="Tim McQueen <18832+tmcqueen@users.noreply.github.com>"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The installed file tree, shared by the .deb and the .rpm.
root="$work/root"
install -Dm755 "$bin" "$root/usr/bin/megasip"
install -Dm644 "$src/data/org.megasip.MegaSIP.desktop" \
    "$root/usr/share/applications/org.megasip.MegaSIP.desktop"
install -Dm644 "$src/data/org.megasip.MegaSIP.svg" \
    "$root/usr/share/icons/hicolor/scalable/apps/org.megasip.MegaSIP.svg"
install -Dm644 "$src/data/megasip.notifyrc" "$root/usr/share/knotifications6/megasip.notifyrc"
install -Dm644 "$src/LICENSE" "$root/usr/share/doc/megasip/LICENSE"
install -Dm644 "$src/crates/megasip-qt/icons/README.md" "$root/usr/share/doc/megasip/ICONS-LICENSE.md"
# The license texts of bundled code and the third-party list (from 0.16.1). An older tag
# being packaged again may not have them, so each is skipped when it's missing.
license_extras=()
for f in "$src"/LICENSES/*.txt "$src/THIRD_PARTY_LICENSES.md"; do
    [ -f "$f" ] || continue
    rel="${f#"$src"/}"
    install -Dm644 "$f" "$root/usr/share/doc/megasip/$rel"
    license_extras+=("$rel")
done

# --- .deb -------------------------------------------------------------------------------
if want deb; then
deb_arch="$(dpkg --print-architecture)" # amd64 or arm64
deb_runtime="qml6-module-qtquick, qml6-module-qtquick-controls, qml6-module-qtquick-layouts,
 qml6-module-qtquick-dialogs, qml6-module-qtquick-effects, qml6-module-qtqml-models,
 qml6-module-qtquick-templates, qml6-module-qtquick-window, qml6-module-qt-labs-platform,
 qt6-svg-plugins"
deb_recommends="qml6-module-org-kde-qqc2desktopstyle, qml6-module-org-kde-notifications"

debroot="$work/deb"
cp -a "$root" "$debroot"
mkdir -p "$debroot/DEBIAN" "$work/shlibs/debian"
# dpkg-shlibdeps wants to be run from a source package; give it an empty one.
printf 'Source: megasip\n\nPackage: megasip\nArchitecture: any\n' >"$work/shlibs/debian/control"
shlibs="$(cd "$work/shlibs" && dpkg-shlibdeps -O "$debroot/usr/bin/megasip" | sed -n 's/^shlibs:Depends=//p')"
# The QML that cxx-qt compiles ahead of time (qmlcachegen) calls a few Qt-private
# functions, so dpkg-shlibdeps pins the package to the exact Qt it was built with
# (qt6-*-private-abi (= 6.8.2)), and it couldn't install on a newer Ubuntu. Drop the pin:
# the release workflow installs the package on newer Qt and runs every screen, so a Qt
# that breaks it shows up there.
shlibs="$(echo "$shlibs" | sed -E 's/, *qt6-[a-z]+-private-abi \([^)]*\)//g; s/^qt6-[a-z]+-private-abi \([^)]*\), *//')"
installed_kb="$(du -sk "$root" | cut -f1)"
cat >"$debroot/DEBIAN/control" <<EOF
Package: megasip
Version: $version
Architecture: $deb_arch
Maintainer: $maintainer
Installed-Size: $installed_kb
Depends: $shlibs, $(echo $deb_runtime)
Recommends: $deb_recommends
Section: comm
Priority: optional
Homepage: $url
Description: $summary
$(echo "$description" | sed 's/^/ /')
EOF
deb="$out/megasip_${version}_${deb_arch}.deb"
dpkg-deb --root-owner-group -Zxz --build "$debroot" "$deb"

fi

# --- .rpm -------------------------------------------------------------------------------
if want rpm; then
# Fedora package names. rpmbuild adds the libQt6*.so.6 and libc requirements itself.
rpm_runtime="qt6-qtdeclarative qt6-qtsvg"
rpm_recommends="kf6-qqc2-desktop-style kf6-knotifications"
rpmtop="$work/rpm"
# MegaSIP's own license (an older tag keeps the one it was released under), the Breeze
# icons' LGPL-3.0-or-later, and the licenses of the bundled code in THIRD_PARTY_LICENSES.md:
# the crates from its overview, plus whisper.cpp (MIT), SQLite (blessing) and the Misaki
# and Kokoro code and data (Apache-2.0) from its hand-written section.
rpm_license="$(sed -n 's/^license = "\(.*\)"/\1/p' "$src/Cargo.toml" | head -n1)"
rpm_license="${rpm_license:?no license in $src/Cargo.toml} AND LGPL-3.0-or-later"
if [ -f "$src/THIRD_PARTY_LICENSES.md" ]; then
    for id in $( (sed -n '/^## Overview/,/^## /s/^- .* (\([^)]*\)): [0-9]*$/\1/p' \
        "$src/THIRD_PARTY_LICENSES.md"; printf '%s\n' MIT blessing Apache-2.0) | sort -u); do
        rpm_license="$rpm_license AND $id"
    done
fi
rpm_license_files=""
for rel in "${license_extras[@]}"; do
    rpm_license_files+="%license /usr/share/doc/megasip/$rel"$'\n'
done
mkdir -p "$rpmtop"/{BUILD,RPMS,SPECS,BUILDROOT}
# Built on Fedora against Fedora's Qt, rpmbuild's requirements include the Qt-private
# symbol version, so dnf keeps MegaSIP and Qt in step rather than leaving a binary that
# won't start after a Qt update. A release rebuilt with the Release workflow follows Qt.
cat >"$rpmtop/SPECS/megasip.spec" <<EOF
Name:           megasip
Version:        $version
Release:        1
Summary:        $summary
License:        $rpm_license
URL:            $url
Requires:       $rpm_runtime
Recommends:     $(echo $rpm_recommends | sed 's/ /, /g')

%description
$description

%install
cp -a "$root/." %{buildroot}/

%files
/usr/bin/megasip
/usr/share/applications/org.megasip.MegaSIP.desktop
/usr/share/icons/hicolor/scalable/apps/org.megasip.MegaSIP.svg
/usr/share/knotifications6/megasip.notifyrc
%license /usr/share/doc/megasip/LICENSE
${rpm_license_files}%doc /usr/share/doc/megasip/ICONS-LICENSE.md
EOF
rpmbuild -bb --quiet \
    --define "_topdir $rpmtop" \
    --define "_build_id_links none" \
    --define "debug_package %{nil}" \
    --define "__os_install_post %{nil}" \
    "$rpmtop/SPECS/megasip.spec"
rpm="$out/megasip-${version}-1.${arch}.rpm"
mv "$rpmtop/RPMS/$arch/"*.rpm "$rpm"

fi

# --- .tgz -------------------------------------------------------------------------------
if want tgz; then
name="megasip-${version}-linux-${arch}"
tdir="$work/$name"
mkdir -p "$tdir"
install -m755 "$bin" "$tdir/megasip"
install -m755 "$here/install.sh" "$tdir/install.sh"
cp "$src/data/org.megasip.MegaSIP.desktop" "$src/data/org.megasip.MegaSIP.svg" \
    "$src/data/megasip.notifyrc" "$src/LICENSE" "$tdir/"
cp "$src/crates/megasip-qt/icons/README.md" "$tdir/ICONS-LICENSE.md"
for rel in "${license_extras[@]}"; do
    install -Dm644 "$src/$rel" "$tdir/$rel"
done
# The source's own copy where it has one, so an older tag keeps its own license statement.
if [ -f "$src/packaging/TARBALL-README.md" ]; then
    cp "$src/packaging/TARBALL-README.md" "$tdir/README.md"
else
    cp "$here/TARBALL-README.md" "$tdir/README.md"
fi
tar -C "$work" --owner=0 --group=0 -czf "$out/$name.tgz" "$name"
fi

echo "Packaged MegaSIP $version for $arch ($formats):"
ls -l "$out"
if want deb; then
    echo "--- deb Depends ---"
    dpkg-deb -f "$deb" Depends
fi
if want rpm; then
    echo "--- rpm Requires ---"
    rpm -qp --requires "$rpm"
fi
