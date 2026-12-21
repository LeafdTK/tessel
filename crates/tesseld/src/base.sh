set -e
export DEBIAN_FRONTEND=noninteractive
apt() { sudo DEBIAN_FRONTEND=noninteractive apt-get "$@" >>/tmp/tessel-base.log 2>&1; }
apt update -qq
apt install -y -qq --no-install-recommends \
  docker.io iptables iproute2 kmod conntrack \
  xvfb xdotool x11-utils x11-xserver-utils imagemagick openbox xclip \
  mesa-vulkan-drivers libvulkan1 vulkan-tools \
  fonts-inter fonts-noto-core fonts-noto-color-emoji fonts-jetbrains-mono fontconfig \
  build-essential pkg-config cmake clang mold protobuf-compiler \
  libxkbcommon-x11-dev libwayland-dev libxcb1-dev libx11-xcb-dev libfontconfig-dev libasound2-dev libssl-dev libzstd-dev libsqlite3-dev libgtk-3-dev \
  libnss3 libatk-bridge2.0-0t64 libcups2t64 libgbm1 libasound2t64 libxcomposite1 libxdamage1 libxrandr2 libpango-1.0-0 libcairo2 libatspi2.0-0t64 \
  git curl jq unzip zip ripgrep tmux lsof procps netcat-openbsd python3-venv sqlite3
sudo usermod -aG docker "$(id -un)"
sudo mkdir -p /home/vercel-sandbox
sudo chown "$(id -un)" /home/vercel-sandbox
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy -c rustfmt >>/tmp/tessel-base.log 2>&1
for b in "$HOME"/.cargo/bin/*; do sudo ln -sfn "$b" "/usr/local/bin/$(basename "$b")"; done
arch=$(dpkg --print-architecture)
suffix=
[ "$arch" = arm64 ] && suffix=-arm64
curl -fsSL -o /tmp/k3s "https://github.com/k3s-io/k3s/releases/latest/download/k3s$suffix"
sudo install -m755 /tmp/k3s /usr/local/bin/k3s
rm -f /tmp/k3s
for t in kubectl crictl; do sudo ln -sfn k3s "/usr/local/bin/$t"; done
curl -fsSL https://raw.githubusercontent.com/helm/helm/main/scripts/get-helm-3 | bash >>/tmp/tessel-base.log 2>&1
if [ "$arch" = amd64 ]; then
  url=$(curl -fsSL https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json | jq -r '.channels.Stable.downloads.chrome[]|select(.platform=="linux64").url')
  mkdir -p "$HOME/.tessel/browser"
  curl -fsSL -o /tmp/chrome.zip "$url"
  unzip -q -o /tmp/chrome.zip -d "$HOME/.tessel/browser"
  rm -f /tmp/chrome.zip
  sudo ln -sfn "$HOME/.tessel/browser/chrome-linux64/chrome" /usr/local/bin/chromium
fi
sudo apt-get clean
command -v docker k3s kubectl helm cargo Xvfb xdotool import node python3 claude gh >/dev/null
echo ready
