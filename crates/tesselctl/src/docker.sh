set -e
if [ "$(ps -p 1 -o comm= 2>/dev/null)" = sandbox-init ] && [ ! -d /sys/fs/cgroup/init ]; then
  sudo sh -c '
    pkill -x dockerd; pkill -x containerd; sleep 1
    cd /sys/fs/cgroup
    find docker kubepods k8s.io -depth -type d -exec rmdir {} \; 2>/dev/null
    for c in $(cat cgroup.subtree_control); do echo "-$c" > cgroup.subtree_control; done
    mkdir -p init
    for i in 1 2 3; do while read p; do echo $p > init/cgroup.procs 2>/dev/null; done < cgroup.procs; done
    for c in $(cat cgroup.controllers); do echo "+$c" > cgroup.subtree_control; done
    true
  '
fi
if ! sudo docker info >/dev/null 2>&1; then
  sudo sh -c 'rm -f /var/run/docker.pid; nohup dockerd >/tmp/dockerd.log 2>&1 &'
  for i in $(seq 60); do sudo docker info >/dev/null 2>&1 && break; sleep 0.5; done
fi
sudo docker info >/dev/null 2>&1 || { tail -5 /tmp/dockerd.log; exit 1; }
sudo chmod 666 /var/run/docker.sock
echo "docker is up"
