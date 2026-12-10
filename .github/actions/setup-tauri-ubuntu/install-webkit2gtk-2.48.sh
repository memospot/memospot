#!/usr/bin/env bash
set -euo pipefail

if [ "$EUID" -ne 0 ]; then
    echo "Please run as root (or with sudo)" >&2
    exit 1
fi

UBUNTU_CODENAME="$(grep -E '^VERSION_CODENAME=' /etc/os-release 2>/dev/null | cut -d= -f2- | tr -d '"' || true)"
case "$UBUNTU_CODENAME" in
jammy) ;;
*)
    echo "Unsupported Ubuntu codename: ${UBUNTU_CODENAME:-unknown}" >&2
    echo "The mirrored WebKit2GTK packages only support jammy (ubuntu-22.04)" >&2
    exit 1
    ;;
esac

HOST_ARCHITECTURE="$(dpkg --print-architecture)"
if [ "${HOST_ARCHITECTURE}" != "amd64" ]; then
    echo "Unsupported architecture: ${HOST_ARCHITECTURE}" >&2
    echo "The mirrored WebKit2GTK packages are only available for amd64" >&2
    exit 1
fi

rm -f /etc/apt/sources.list.d/webkit2gtk-snapshot.list /etc/apt/preferences.d/webkit2gtk-pin

# The pinned hashes below must match the SHA256SUMS asset of this release.
MIRROR_REPOSITORY="memospot/memos-builds"
MIRROR_TAG="webkit2gtk-2.48.7-20251101"
EXPECTED_PACKAGE_VERSION="2.48.7-0ubuntu0.22.04.2"

PACKAGE_NAMES=(
    libwebkit2gtk-4.1-0
    libwebkit2gtk-4.1-dev
    libjavascriptcoregtk-4.1-0
    libjavascriptcoregtk-4.1-dev
    gir1.2-webkit2-4.1
    gir1.2-javascriptcoregtk-4.1
)

DEB_FILES=(
    "libwebkit2gtk-4.1-0_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
    "libwebkit2gtk-4.1-dev_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
    "libjavascriptcoregtk-4.1-0_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
    "libjavascriptcoregtk-4.1-dev_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
    "gir1.2-webkit2-4.1_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
    "gir1.2-javascriptcoregtk-4.1_${EXPECTED_PACKAGE_VERSION}_amd64.deb"
)

DOWNLOAD_DIR="$(mktemp -d)"
trap 'rm -rf "$DOWNLOAD_DIR"' EXIT

echo "Downloading pinned WebKit2GTK 2.48.7 packages from ${MIRROR_REPOSITORY} release ${MIRROR_TAG}…"
for deb_file in "${DEB_FILES[@]}"; do
    curl --fail --location --silent --show-error \
        --retry 5 --retry-all-errors --connect-timeout 30 --max-time 300 \
        --output "${DOWNLOAD_DIR}/${deb_file}" \
        "https://github.com/${MIRROR_REPOSITORY}/releases/download/${MIRROR_TAG}/${deb_file}"
done

cat >"${DOWNLOAD_DIR}/SHA256SUMS" <<EOF
4c5230a6359be5d06200235106d9e077248768e41868d090ee6f6106b80f0e8b  libwebkit2gtk-4.1-0_${EXPECTED_PACKAGE_VERSION}_amd64.deb
9a7f8ee0305738eba6c24a6962874e72b3a8098a38952c195f02c37fb5380055  libwebkit2gtk-4.1-dev_${EXPECTED_PACKAGE_VERSION}_amd64.deb
dfc031d019088880e9d7edc7b5ce8f06014c9335c26a16520d942f6d81b1e475  libjavascriptcoregtk-4.1-0_${EXPECTED_PACKAGE_VERSION}_amd64.deb
32bddf58eea856ffcab41158e2ee3a92baae2c83cc1d2cbe3628c9d7be0803d9  libjavascriptcoregtk-4.1-dev_${EXPECTED_PACKAGE_VERSION}_amd64.deb
326fa9a5d750f037ea40df54cbf5e667679d69c7214271aabc289bf814384369  gir1.2-webkit2-4.1_${EXPECTED_PACKAGE_VERSION}_amd64.deb
593a3405e36de2b16b3191986f2fd6bad755f618000ccc52cdaf1d4b4d1b49db  gir1.2-javascriptcoregtk-4.1_${EXPECTED_PACKAGE_VERSION}_amd64.deb
EOF

if ! (cd "${DOWNLOAD_DIR}" && sha256sum --check SHA256SUMS); then
    echo "SHA256 verification failed for downloaded WebKit2GTK packages" >&2
    exit 1
fi

echo "Updating APT cache…"
apt-get update -q

echo "Installing WebKit2GTK 2.48.7 packages…"
deb_paths=()
for deb_file in "${DEB_FILES[@]}"; do
    deb_paths+=("${DOWNLOAD_DIR}/${deb_file}")
done
DEBIAN_FRONTEND=noninteractive apt-get install -y --allow-downgrades "${deb_paths[@]}"
apt-mark hold "${PACKAGE_NAMES[@]}"

echo "Installation complete. Checking installed versions:"
for package_name in "${PACKAGE_NAMES[@]}"; do
    installed_version="$(dpkg-query -W -f='${Version}' "${package_name}" 2>/dev/null || true)"
    if [ "${installed_version}" != "${EXPECTED_PACKAGE_VERSION}" ]; then
        echo "Expected ${package_name} ${EXPECTED_PACKAGE_VERSION}, found ${installed_version:-none}" >&2
        exit 1
    fi
    echo "${package_name} ${installed_version}"
done
