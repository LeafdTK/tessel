export KUBECONFIG=/etc/rancher/k3s/k3s.yaml
ready() { k3s kubectl get nodes 2>/dev/null | grep -q " Ready"; }
if ! ready; then
  sudo sh -c 'ip link show kube0 >/dev/null 2>&1 || { ip link add kube0 type bridge; ip addr add 10.99.0.1/24 dev kube0; ip link set kube0 up; }'
  sudo sh -c 'nohup k3s server --disable traefik --write-kubeconfig-mode 644 --node-name worker --node-ip 10.99.0.1 --advertise-address 10.99.0.1 --flannel-iface kube0 --flannel-backend host-gw >/tmp/k3s.log 2>&1 &'
  for i in $(seq 180); do
    ready && break
    grep -q level=fatal /tmp/k3s.log 2>/dev/null && break
    sleep 0.5
  done
fi
ready || { grep -E "level=fatal|^E" /tmp/k3s.log | tail -5; exit 1; }
mkdir -p "$HOME/.kube"
if [ -f "$HOME/.kube/config" ] && ! cmp -s "$HOME/.kube/config" "$KUBECONFIG"; then cp "$HOME/.kube/config" "$HOME/.kube/config.before"; fi
cp "$KUBECONFIG" "$HOME/.kube/config"
chmod 600 "$HOME/.kube/config"
k3s kubectl get nodes
echo "a cluster is up: kubectl talks to it, and so does anything reading ~/.kube/config"
