#!/usr/bin/env bash
# Ubuntu 24.04 disposable node. Reboot once between bootstrap and measurement.
set -euo pipefail
lab=/srv/x86lab
res=$lab/results
mkdir -p "$res" "$lab/bin"
toolchain=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$lab/ergo-aeron/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN=${toolchain:?} CARGO_TERM_COLOR=never PATH=$HOME/.cargo/bin:$PATH:/usr/sbin:/sbin

# the Spot interruption notice IMDS shows, if any (IMDSv2: a session token first); the 404 it
# answers with while nothing is pending is the normal case
spot_notice() {
    local token
    token=$(curl -s -m 5 -X PUT 'http://169.254.169.254/latest/api/token' -H 'X-aws-ec2-metadata-token-ttl-seconds: 60') || { echo "IMDS token unavailable"; return 0; }
    curl -s -m 5 -w ' (http %{http_code})' -H "X-aws-ec2-metadata-token: $token" \
        'http://169.254.169.254/latest/meta-data/spot/instance-action' || echo "IMDS notice unavailable"
}

bootstrap() {
    sudo apt-get update -qq
    # no cmake here: the source build needs 3.30 or later and Ubuntu 24.04 ships 3.28
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential clang python3-venv \
        pkg-config zlib1g-dev libssl-dev libbsd-dev uuid-dev default-jdk-headless curl util-linux python3-numpy binutils >/dev/null
    sudo python3 -m venv /opt/cmake
    sudo /opt/cmake/bin/pip install -q 'cmake>=3.30'
    sudo ln -sf /opt/cmake/bin/cmake /usr/local/bin/cmake
    curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain "$RUSTUP_TOOLCHAIN" --component rustfmt
    {
        uname -a
        lscpu
        lscpu -e
        free -g
        echo "thp: $(cat /sys/kernel/mm/transparent_hugepage/enabled) shmem: $(cat /sys/kernel/mm/transparent_hugepage/shmem_enabled)"
        findmnt /dev/shm
        rustc --version
        gcc --version
        clang --version
        java -version
        cmake --version
    } >"$res/system.txt" 2>&1
}

# isolate CPUs 2 to 5 from the scheduler, timer ticks, RCU callbacks and IRQs, then reboot
isolate() {
    sudo mkdir -p /etc/default/grub.d
    # shellcheck disable=SC2016 # grub's own variable, expanded by grub
    printf '%s\n' 'GRUB_CMDLINE_LINUX_DEFAULT="$GRUB_CMDLINE_LINUX_DEFAULT isolcpus=nohz,domain,managed_irq,2-5 nohz_full=2-5 rcu_nocbs=2-5 irqaffinity=0,1 nowatchdog nmi_watchdog=0 transparent_hugepage=never hugepagesz=2M hugepages=1024"' |
        sudo tee /etc/default/grub.d/99-x86lab-isolation.cfg >/dev/null
    sudo update-grub 2>&1 | tee "$res/update-grub.log"
    sudo grep -q 'isolcpus=' /boot/grub/grub.cfg
    sudo systemd-run --on-active=3 /bin/systemctl reboot
}

huge8() {
    sudo sysctl -q -w vm.nr_hugepages=1024
    sudo mkdir -p /mnt/huge2m
    mountpoint -q /mnt/huge2m || sudo mount -t hugetlbfs -o "pagesize=2M,size=2G,uid=$(id -u),gid=$(id -g)" none /mnt/huge2m
}

pin_irqs() {
    # Managed IRQs can reject writes. Others move only when they next fire.
    sudo bash -eu <<'IRQ'
for irq in /proc/irq/[0-9]*; do
    echo 0,1 >"$irq/smp_affinity_list" || echo "fixed IRQ $irq" >&2
done
IRQ
}

tune8_runtime() {
    local service
    for service in irqbalance snapd.socket snapd unattended-upgrades snap.amazon-ssm-agent.amazon-ssm-agent.service \
        apt-daily.timer apt-daily-upgrade.timer man-db.timer fstrim.timer e2scrub_all.timer; do
        if systemctl is-active --quiet "$service"; then sudo systemctl stop "$service"; fi
    done
    pin_irqs
    echo 3 | sudo tee /sys/devices/virtual/workqueue/cpumask >/dev/null
    sudo sysctl -q -w kernel.watchdog=0 vm.stat_interval=120 kernel.numa_balancing=0
    sudo swapoff -a
    # Sample host gaps on CPU 5 and trace scheduling and interrupts on 2-5.
    sudo bash -eu <<'TRACE'
cd /sys/kernel/tracing
echo 0 >tracing_on
echo mono >trace_clock
echo 3c >tracing_cpumask
echo 5 >osnoise/cpus
echo OSNOISE_WORKLOAD >osnoise/options
echo osnoise >current_tracer
grep -qw OSNOISE_WORKLOAD osnoise/options
grep -Fq '[mono]' trace_clock
echo 1 >events/irq/enable
echo 1 >events/irq_vectors/enable
echo 1 >events/sched/sched_switch/enable
echo 1 >events/osnoise/enable
TRACE
}

case ${1:?phase} in
    bootstrap) bootstrap ;;
    isolate) isolate ;;
    notice) spot_notice ;;
    tune) tune8_runtime ;;
    matrix)
        # Keep the byte stream separate from package installers and build logs.
        if [[ ${LAB_STREAM:-} == 1 ]]; then exec 3>&1 4<&0 >&2 </dev/null; fi
        sudo mount -o remount,huge=never /dev/shm
        huge8
        exec bash "$lab/ergo-aeron/scripts/x86-lab/matrix.sh"
        ;;
    *) exit 2 ;;
esac
