#!/usr/bin/env bash
# Two independent Ubuntu Spot nodes. Delete by tag on every exit and verify all 12 listings.
# shellcheck disable=SC2029 # what the ssh commands expand here, they expand on purpose
set -uo pipefail
export COPYFILE_DISABLE=1 AWS_PAGER=""

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
region=${LAB_REGION:-eu-south-2}
user=ubuntu
run=$(date +%Y%m%d-%H%M%S)
out=
created=0
max_hours=2

# the resources a run leaves for teardown to find, as kind|describe call|extra filter|query. The
# query ends in the id, the state and the run tag, so the leftover check can show which run owns
# each one.
checks=(
    "instances|describe-instances|Name=instance-state-name,Values=pending,running,shutting-down,stopping,stopped|Reservations[].Instances[].[InstanceId,State.Name,Tags[?Key=='run'].Value|[0]]"
    "spot requests|describe-spot-instance-requests|Name=state,Values=open,active,disabled|SpotInstanceRequests[].[SpotInstanceRequestId,State,Tags[?Key=='run'].Value|[0]]"
    "volumes|describe-volumes||Volumes[].[VolumeId,State,Tags[?Key=='run'].Value|[0]]"
    "network interfaces|describe-network-interfaces||NetworkInterfaces[].[NetworkInterfaceId,Status,TagSet[?Key=='run'].Value|[0]]"
    "security groups|describe-security-groups||SecurityGroups[].[GroupId,GroupName,Tags[?Key=='run'].Value|[0]]"
    "security group rules|describe-security-group-rules||SecurityGroupRules[].[SecurityGroupRuleId,GroupId,Tags[?Key=='run'].Value|[0]]"
    "placement groups|describe-placement-groups|Name=state,Values=pending,available,deleting|PlacementGroups[].[GroupName,State,Tags[?Key=='run'].Value|[0]]"
    "key pairs|describe-key-pairs||KeyPairs[].[KeyName,KeyPairId,Tags[?Key=='run'].Value|[0]]"
    "snapshots|describe-snapshots||Snapshots[].[SnapshotId,State,Tags[?Key=='run'].Value|[0]]"
    "addresses|describe-addresses||Addresses[].[AllocationId,PublicIp,Tags[?Key=='run'].Value|[0]]"
    "NAT gateways|describe-nat-gateways|Name=state,Values=pending,available,deleting|NatGateways[].[NatGatewayId,State,Tags[?Key=='run'].Value|[0]]"
    "images|describe-images||Images[].[ImageId,State,Tags[?Key=='run'].Value|[0]]"
)

log() { echo "[$(date +%T)] $*"; }
ec2() { aws ec2 --region "$region" "$@"; }

# the first call of every run, before anything is created
check_login() {
    local arn
    if [[ -n ${AWS_ACCESS_KEY_ID:-} ]]; then
        echo "access keys are not used: unset AWS_ACCESS_KEY_ID and sign in with aws sso login" >&2
        exit 1
    fi
    if ! arn=$(aws sts get-caller-identity --query Arn --output text); then
        echo "not signed in to AWS: run aws sso login and start again" >&2
        exit 1
    fi
    if [[ $arn == *:root ]]; then
        echo "the root user is not used: sign in with aws sso login" >&2
        exit 1
    fi
}

# seconds a phase may run on a node
limit() {
    case $1 in
        bootstrap) echo 1800 ;;
        isolate) echo 600 ;;
        matrix) echo 5400 ;;
        *) return 1 ;;
    esac
}

# --- tags, listing, teardown ---------------------------------------------------------------------

# tag_spec <resource type> <name part>: the --tag-specifications value that tags a resource at creation
tag_spec() {
    echo "ResourceType=$1,Tags=[{Key=owner,Value=ergon-lab},{Key=run,Value=$run},{Key=Name,Value=ergon-lab-$run-$2}]"
}

# list_kind <describe call> <extra filter> <query> [run]: the lab's resources of one kind, of this
# run or, with run "all", of every run; a failed call fails, with the CLI's own message on stderr
list_kind() {
    local filter_run=("Name=tag:run,Values=$run")
    local owner=() filters=--filters
    case $1 in
        describe-snapshots) owner=(--owner-ids self) ;;
        describe-images) owner=(--owners self) ;;
        describe-nat-gateways) filters=--filter ;;
    esac
    if [[ ${4:-} == all ]]; then filter_run=(); fi
    ec2 "$1" ${owner[@]+"${owner[@]}"} "$filters" "Name=tag:owner,Values=ergon-lab" ${filter_run[@]+"${filter_run[@]}"} ${2:+"$2"} --query "$3" --output text
}

# ergon-lab resources of every run in the region: the leftover check. Returns 1 for a failed
# listing (nothing may be created without knowing), prints what it found and sets leftovers.
leftovers=0
list_leftovers() {
    local line kind call extra query found err=0
    for line in "${checks[@]}"; do
        # the last field, the query, keeps the '|' it holds
        IFS='|' read -r kind call extra query <<<"$line"
        if ! found=$(list_kind "$call" "$extra" "$query" all); then
            echo "could not list $kind" >&2
            err=1
            continue
        fi
        if [[ -n ${found//[[:space:]]/} ]]; then
            leftovers=1
            echo "existing ergon-lab $kind (id, state or name, run tag):"
            # shellcheck disable=SC2001 # every line of a listing is indented
            echo "$found" | sed 's/^/    /'
        fi
    done
    return "$err"
}

# Keep deleting other kinds after an error. A later empty list cannot clear a failed lookup.
delete_run() {
    local ids arr=() x attempt perms err=0
    ids=$(list_kind describe-instances "Name=instance-state-name,Values=pending,running,shutting-down,stopping,stopped" \
        'Reservations[].Instances[].InstanceId') || { ids=; err=1; }
    read -ra arr <<<"${ids//$'\n'/ }"
    if ((${#arr[@]})); then
        log "teardown: terminating ${arr[*]}"
        ec2 terminate-instances --instance-ids "${arr[@]}" >/dev/null || err=1
        ec2 wait instance-terminated --instance-ids "${arr[@]}" || err=1
    fi
    ids=$(list_kind describe-spot-instance-requests "Name=state,Values=open,active,disabled" \
        'SpotInstanceRequests[].SpotInstanceRequestId') || { ids=; err=1; }
    read -ra arr <<<"${ids//$'\n'/ }"
    if ((${#arr[@]})); then ec2 cancel-spot-instance-requests --spot-instance-request-ids "${arr[@]}" >/dev/null || err=1; fi
    # a volume that outlived its instance (DeleteOnTermination is set, so none should)
    ids=$(list_kind describe-volumes "Name=status,Values=available" 'Volumes[].VolumeId') || { ids=; err=1; }
    for x in $ids; do ec2 delete-volume --volume-id "$x" || err=1; done
    ids=$(list_kind describe-security-groups "" 'SecurityGroups[].GroupId') || { ids=; err=1; }
    for x in $ids; do
        perms=$(ec2 describe-security-groups --group-ids "$x" --query 'SecurityGroups[0].IpPermissions' --output json) || { perms='[]'; err=1; }
        if [[ $perms != '[]' ]]; then ec2 revoke-security-group-ingress --group-id "$x" --ip-permissions "$perms" >/dev/null || err=1; fi
        # the instances' network interfaces go a little after the instances do
        for attempt in 1 2 3 4 5 6 7 8 9 10 11 12; do
            if ec2 delete-security-group --group-id "$x"; then break; fi
            sleep 10
        done
    done
    ids=$(list_kind describe-placement-groups "Name=state,Values=pending,available" 'PlacementGroups[].GroupName') || { ids=; err=1; }
    for x in $ids; do ec2 delete-placement-group --group-name "$x" || err=1; done
    ids=$(list_kind describe-key-pairs "" 'KeyPairs[].KeyName') || { ids=; err=1; }
    for x in $ids; do ec2 delete-key-pair --key-name "$x" || err=1; done
    return "$err"
}

# verify_gone: list every kind again. A volume or network interface takes a few seconds to
# disappear after its instance. Retry pending deletions only. A failed listing is final.
verify_gone() {
    local attempt line kind call extra query found left err
    for attempt in 1 2 3 4 5 6 7 8 9 10 11 12; do
        left='' err=0
        for line in "${checks[@]}"; do
            IFS='|' read -r kind call extra query <<<"$line"
            if ! found=$(list_kind "$call" "$extra" "$query"); then
                err=1
                left+="  $kind: the listing failed"$'\n'
                continue
            fi
            if [[ -n ${found//[[:space:]]/} ]]; then left+="  $kind: ${found//$'\n'/; }"$'\n'; fi
        done
        if ((err)) || [[ -z $left ]]; then break; fi
        if ((attempt < 12)); then sleep 10; fi
    done
    if [[ -n $left ]]; then
        echo "NOT verified: after teardown, with run=$run in $region:" >&2
        printf '%s' "$left" >&2
        echo "retry with:  $0 teardown $run" >&2
        return 1
    fi
    log "all ${#checks[@]} resource listings empty for owner=ergon-lab run=$run in $region"
}

teardown() {
    local failed=0
    delete_run || failed=1
    verify_gone || failed=1
    if ((failed)); then
        echo "NOT verified: teardown failed for run=$run in $region. Retry $0 teardown $run" >&2
        return 1
    fi
    log "teardown verified for run=$run"
}

# on every exit of a run: stop the background jobs, delete, verify; a failed verification makes
# an otherwise clean exit non-zero
cleanup() {
    local rc=$? j
    trap - EXIT
    # a second Ctrl-C must not cut the deletion short
    trap '' HUP INT TERM
    if ((created)); then
        for j in $(jobs -p); do kill "$j" 2>/dev/null; done
        wait 2>/dev/null
        log "teardown: deleting everything tagged run=$run"
        teardown || rc=2
    fi
    exit "$rc"
}

# --- the nodes -----------------------------------------------------------------------------------

names=(node-a node-b)
types=(c7a.2xlarge c7a.2xlarge)
pubs=()

spot_limit() {
    aws service-quotas get-service-quota --region "$region" --service-code ec2 \
        --quota-code L-34B43A08 --query Quota.Value --output text
}

check_quota() {
    local limit busy pending count type cores used=0 sizes
    limit=$(spot_limit) || return 1
    busy=$(ec2 describe-instances --filters Name=instance-lifecycle,Values=spot \
        Name=instance-state-name,Values=pending,running --query 'Reservations[].Instances[].InstanceType' --output text) || return 1
    pending=$(ec2 describe-spot-instance-requests --filters Name=state,Values=open \
        --query 'SpotInstanceRequests[].LaunchSpecification.InstanceType' --output text) || return 1
    sizes=$(printf '%s\n' "$busy" "$pending" | tr '[:space:]' '\n' | sort | uniq -c) || return 1
    while read -r count type; do
        [[ $type =~ ^([acdhimrtz]|im|is)[0-9] ]] || continue
        cores=$(ec2 describe-instance-types --instance-types "$type" \
            --query 'InstanceTypes[0].VCpuInfo.DefaultVCpus' --output text) || return 1
        [[ $cores =~ ^[1-9][0-9]*$ ]] || return 1
        used=$((used + cores * count))
    done <<<"$sizes"
    log "$region Standard Spot vCPUs: $used used or requested, $limit quota, need 16 more"
    if ! [[ $limit =~ ^[0-9]+([.]0+)?$ ]] || (( ${limit%%.*} < used + 16 )); then
        echo "insufficient or unknown Standard Spot quota" >&2
        return 1
    fi
}

# pick_zone: LAB_ZONE, or the first zone that offers every node type and has a default subnet;
# sets zone and subnet (in the default VPC, vpc)
pick_zone() {
    local zones zn
    vpc=$(ec2 describe-vpcs --filters Name=is-default,Values=true --query 'Vpcs[0].VpcId' --output text) || return 1
    if [[ $vpc != vpc-* ]]; then
        echo "no default VPC in $region" >&2
        return 1
    fi
    zones=$(ec2 describe-instance-type-offerings --location-type availability-zone \
        --filters "Name=instance-type,Values=${types[0]}" --query 'InstanceTypeOfferings[].Location' --output text |
        tr '[:space:]' '\n' | sort -u) || return 1
    if [[ -n ${LAB_ZONE:-} ]]; then
        if ! grep -qx "$LAB_ZONE" <<<"$zones"; then
            echo "LAB_ZONE $LAB_ZONE does not offer every node type; zones that do: $(echo "$zones" | tr '\n' ' ')" >&2
            return 1
        fi
        zones=$LAB_ZONE
    fi
    for zn in $zones; do
        subnet=$(ec2 describe-subnets --filters "Name=vpc-id,Values=$vpc" "Name=availability-zone,Values=$zn" Name=default-for-az,Values=true \
            --query 'Subnets[0].SubnetId' --output text) || return 1
        if [[ $subnet == subnet-* ]]; then
            zone=$zn
            return 0
        fi
    done
    echo "no zone in $region offers every node type with a default subnet" >&2
    return 1
}

# resolve_ami: LAB_AMI or Canonical's public SSM parameter for the current Ubuntu 24.04 amd64
# image; sets ami and rootdev, and insists on an x86-64 image
resolve_ami() {
    local info arch
    ami=${LAB_AMI:-}
    if [[ -z $ami ]]; then
        ami=$(aws ssm get-parameter --region "$region" --name /aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id \
            --query Parameter.Value --output text) || return 1
    fi
    if ! [[ $ami =~ ^ami-[0-9a-f]+$ ]]; then
        echo "no AMI id (got '$ami'): set LAB_AMI" >&2
        return 1
    fi
    info=$(ec2 describe-images --image-ids "$ami" --query 'Images[0].[RootDeviceName,Architecture]' --output text) || return 1
    read -r rootdev arch <<<"$info"
    if [[ $arch != x86_64 || -z $rootdev ]]; then
        echo "$ami is not an x86-64 image with a root device (got: $info)" >&2
        return 1
    fi
}

# plan: what is about to be created, with a rough hourly cost
plan() {
    local spot
    spot=$(ec2 describe-spot-price-history --instance-types "${types[0]}" --product-descriptions Linux/UNIX \
        --availability-zone "$zone" --start-time "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --query 'SpotPriceHistory[0].SpotPrice' --output text) || return 1
    log "$region $zone owner=ergon-lab run=$run: key pair, security group (ssh from $mine), two c7a.2xlarge Spot, 64 GiB gp3 each"
    awk -v s="$spot" 'BEGIN {
        if (s !~ /^[0-9]+[.][0-9]+$/ || s <= 0 || s > 0.40) {print "missing Spot quote or over USD 0.40/h per node"; exit 1}
        printf "Spot USD %.4f/h each. About USD %.2f for 90 min incl. estimated EBS and IPv4. Two-hour failsafe.\n", s, 3*(s+0.015)
    }'
}

# the user data every node boots with: a timer that shuts the node down (which terminates it)
# at its deadline, which survives the reboots of the isolate and tune phases. The check is a
# script of its own, because systemd would read the %s of date +%s in a unit as a specifier.
write_user_data() {
    {
        echo '#!/bin/bash'
        # shellcheck disable=SC2016 # the node expands the $(...), not this shell
        printf 'echo $(( $(date +%%s) + %d * 3600 )) >/etc/x86lab-deadline\n' "$max_hours"
        cat <<'EOF'
cat >/usr/local/sbin/x86lab-deadline <<'SCRIPT'
#!/bin/sh
# powers the node off, which terminates it, once the deadline in /etc/x86lab-deadline has passed
if [ "$(date +%s)" -ge "$(cat /etc/x86lab-deadline)" ]; then /usr/bin/systemctl poweroff; fi
exit 0
SCRIPT
chmod +x /usr/local/sbin/x86lab-deadline
cat >/etc/systemd/system/x86lab-deadline.service <<'UNIT'
[Unit]
Description=shut the lab node down at its deadline
[Service]
Type=oneshot
ExecStart=/usr/local/sbin/x86lab-deadline
UNIT
cat >/etc/systemd/system/x86lab-deadline.timer <<'UNIT'
[Unit]
Description=check the lab deadline every minute
[Timer]
OnBootSec=1min
OnUnitActiveSec=1min
[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload
systemctl enable --now x86lab-deadline.timer
EOF
    } >"$out/user-data.sh"
}

# launch_node <name> <type>: one Spot instance (a failed launch leaves nothing: run-instances
# either returns the instance or an error); prints its id
launch_node() {
    local name=$1 type=$2
    printf '[{"DeviceName":"%s","Ebs":{"VolumeSize":64,"VolumeType":"gp3","DeleteOnTermination":true}}]\n' \
        "$rootdev" >"$out/block-devices-$name.json" || return 1
    ec2 run-instances --image-id "$ami" --instance-type "$type" --count 1 \
        --key-name "ergon-lab-$run" --subnet-id "$subnet" --security-group-ids "$sg" --associate-public-ip-address \
        --instance-market-options 'MarketType=spot,SpotOptions={MaxPrice=0.40,SpotInstanceType=one-time,InstanceInterruptionBehavior=terminate}' \
        --instance-initiated-shutdown-behavior terminate \
        --metadata-options HttpTokens=required,HttpEndpoint=enabled,HttpPutResponseHopLimit=2 \
        --block-device-mappings "file://$out/block-devices-$name.json" --user-data "file://$out/user-data.sh" \
        --tag-specifications "$(tag_spec instance "$name")" "$(tag_spec volume "$name")" \
        "$(tag_spec network-interface "$name")" "$(tag_spec spot-instances-request "$name")" \
        --query 'Instances[0].InstanceId' --output text
}

create_all() {
    local i id ids=() info
    ec2 import-key-pair --key-name "ergon-lab-$run" --public-key-material "fileb://$pubkey" \
        --tag-specifications "$(tag_spec key-pair key)" >/dev/null || return 1
    sg=$(ec2 create-security-group --group-name "ergon-lab-$run" --vpc-id "$vpc" \
        --description "ergon-lab run $run: ssh from the operator" \
        --tag-specifications "$(tag_spec security-group sg)" --query GroupId --output text) || return 1
    ec2 authorize-security-group-ingress --group-id "$sg" --ip-permissions "[
        {\"IpProtocol\":\"tcp\",\"FromPort\":22,\"ToPort\":22,\"IpRanges\":[{\"CidrIp\":\"$mine\",\"Description\":\"operator ssh\"}]}]" \
        --tag-specifications "$(tag_spec security-group-rule ingress)" >/dev/null || return 1
    write_user_data || return 1
    for ((i = 0; i < ${#names[@]}; i++)); do
        id=$(launch_node "${names[i]}" "${types[i]}") || return 1
        log "${names[i]}: $id"
        ids+=("$id")
    done
    ec2 wait instance-running --instance-ids "${ids[@]}" || return 1
    for ((i = 0; i < ${#names[@]}; i++)); do
        info=$(ec2 describe-instances --instance-ids "${ids[i]}" \
            --query 'Reservations[0].Instances[0].[PublicIpAddress,PrivateIpAddress]' --output text) || return 1
        read -r pub priv <<<"$info"
        if [[ -z $pub || $pub == None ]]; then
            echo "${names[i]}: no public address" >&2
            return 1
        fi
        pubs+=("$pub")
        log "${names[i]} (${types[i]}, $zone): $pub, private $priv"
    done
}

matrix_files=(scripts/x86-lab/{matrix.py,matrix.sh,cping_pong.c} ergo-aeron/examples/matrix_{ipc,calls}.rs)
source_files() {
    git ls-files --recurse-submodules -z | while IFS= read -r -d '' path; do
        if [[ -f $path || -L $path ]]; then printf '%s\0' "$path"; fi
    done || return 1
    git ls-files --others --exclude-standard -z -- "${matrix_files[@]}"
}

# What git tracks in this checkout with the Aeron submodule and harness, without build output.
sync_to() {
    local ip=$1
    (cd "$repo" && source_files |
        tar --null -T - --no-xattrs --no-mac-metadata -czf - |
        ssh "${ssh_opts[@]}" "$user@$ip" 'mkdir -p /srv/x86lab/ergo-aeron && tar -xzf - -C /srv/x86lab/ergo-aeron') &&
        ssh "${ssh_opts[@]}" "$user@$ip" 'cd /srv/x86lab && ln -s ergo-aeron/scripts/x86-lab/harness harness && mkdir results && cat >results/revisions.txt' \
            <"$out/shas.txt" || return 1
    if [[ -n ${LAB_EXTRA_TAR:-} ]]; then
        ssh "${ssh_opts[@]}" "$user@$ip" 'mkdir /srv/x86lab/extra && tar -xzf - -C /srv/x86lab/extra' \
            <"$LAB_EXTRA_TAR" || return 1
    fi
}

fetch() {
    local ip=$1 dest=$2
    mkdir -p "$dest"
    ssh "${ssh_opts[@]}" "$user@$ip" 'tar -C /srv/x86lab -czf - results' | tar -xzf - -C "$dest"
}

# the node reachable, /srv/x86lab made and the trees synced to it
prepare_node() {
    local name=$1 ip=$2 dest=$out/$1
    mkdir -p "$dest"
    for _ in $(seq 60); do
        if ssh "${ssh_opts[@]}" "$user@$ip" true 2>/dev/null; then break; fi
        sleep 5
    done
    ssh "${ssh_opts[@]}" "$user@$ip" 'sudo install -d -o "$(id -un)" -g "$(id -gn)" /srv/x86lab' || return 1
    if ! sync_to "$ip" >"$dest/sync.log" 2>&1; then
        log "$name: sync failed"
        return 1
    fi
}

run_node() {
    local name=$1 ip=$2 dest=$out/$1 phase rc=0 cmd
    prepare_node "$name" "$ip" || return 1
    for phase in bootstrap isolate matrix; do
        log "$name: $phase"
        cmd="timeout -k 15 $(limit "$phase") /srv/x86lab/harness/vm.sh $phase"
        if [[ $phase == matrix ]]; then
            python3 -B "$here/matrix.py" --receive "$dest/after-matrix/results" \
                ssh "${ssh_opts[@]}" "$user@$ip" "LAB_STREAM=1 $cmd" >"$dest/$phase.log" 2>&1 || rc=$?
            # A failed transfer must never truncate a checkpoint.
            if ((rc)); then fetch "$ip" "$dest/diagnostics" || log "$name unreachable"; fi
        else
            ssh "${ssh_opts[@]}" "$user@$ip" "$cmd" >"$dest/$phase.log" 2>&1 || rc=$?
            if [[ $phase == isolate && $rc == 0 ]]; then
                sleep 45
                for _ in $(seq 60); do
                    if ssh "${ssh_opts[@]}" "$user@$ip" true 2>/dev/null; then break; fi
                    sleep 5
                done
            fi
        fi
        log "$name: $phase exit $rc, see $dest/$phase.log"
        if ((rc)); then return "$rc"; fi
    done
}

watch_run() {
    # The operator's deadline reserves eight minutes for teardown.
    local timer remaining
    while ((SECONDS < 4920)); do
        remaining=$((4920 - SECONDS))
        sleep "$((remaining < 840 ? remaining : 840))" &
        timer=$!
        trap 'kill "$timer" 2>/dev/null || true; exit 0' TERM
        wait "$timer" || return 1
        if ((SECONDS >= 4920)); then break; fi
        log "checking active resources for run=$run"
        if ! list_leftovers; then
            echo "live resource listing failed, terminating run=$run" >&2
            kill -TERM "$$"
            return 1
        fi
    done
    log "82-minute deadline reached, starting teardown"
    kill -TERM "$$"
}

main() {
    local pids=() failed=0 p i
    SECONDS=0
    check_login
    out=${LAB_RESULTS_ROOT:-$repo/target/x86lab/results}/$run
    mkdir -p "$out" || exit 1
    [[ -z ${LAB_EXTRA_TAR:-} || -r $LAB_EXTRA_TAR ]] || exit 1
    check_quota || exit 1
    pubkey=${LAB_SSH_KEY:-$HOME/.ssh/id_ed25519.pub}
    if [[ -z ${LAB_SSH_KEY:-} && ! -f $pubkey ]]; then pubkey=$HOME/.ssh/id_rsa.pub; fi
    privkey=${pubkey%.pub}
    if [[ ! -f $pubkey || ! -f $privkey ]]; then
        echo "need a public key and its private key beside it (LAB_SSH_KEY): $pubkey, $privkey" >&2
        exit 1
    fi
    mine=$(curl -fsS https://checkip.amazonaws.com | tr -d '[:space:]')
    if ! [[ $mine =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "could not find this machine's public IPv4 address (got '$mine')" >&2
        exit 1
    fi
    mine=$mine/32
    pick_zone || exit 1
    resolve_ami || exit 1
    if ! list_leftovers; then
        echo "the leftover check failed: not creating anything" >&2
        exit 1
    fi
    if ((leftovers)); then
        echo "ergon-lab resources exist already (listed above). Delete a run's with  $0 teardown <run tag>" >&2
        exit 1
    fi
    aws elbv2 describe-load-balancers --region "$region" --query 'LoadBalancers[].LoadBalancerName' --output text || exit 1
    aws eks list-clusters --region "$region" --output text || exit 1
    plan || exit 1
    ssh_opts=(-i "$privkey" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=accept-new
        -o "UserKnownHostsFile=$out/known_hosts" -o ConnectTimeout=15 -o ServerAliveInterval=30 -o ServerAliveCountMax=10)
    git -C "$repo" rev-parse --verify HEAD >"$out/shas.txt" || exit 1
    git -C "$repo/ergo-aeron-src/aeron" rev-parse --verify HEAD >>"$out/shas.txt" || exit 1
    git -C "$repo" status --short >>"$out/shas.txt" || exit 1
    # the Mac must not sleep while the lab runs
    if command -v caffeinate >/dev/null; then caffeinate -i -w $$ & fi

    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap cleanup EXIT
    created=1
    log "up: run $run (teardown later, if this script is killed hard:  $0 teardown $run )"
    watch_run &
    create_all >"$out/create.log" 2>&1 || { log "creating the lab failed: see $out/create.log"; cat "$out/create.log" >&2; exit 1; }
    cat "$out/create.log"
    for ((i = 0; i < 2; i++)); do
        run_node "${names[i]}" "${pubs[i]}" &
        pids+=($!)
    done
    for p in "${pids[@]}"; do wait "$p" || failed=1; done
    python3 -B "$here/matrix.py" --pool "$out"/node-{a,b}/after-matrix/results >"$out/table.md" || failed=1
    log "lab run finished (failed=$failed); results in $out"
    exit "$failed"
}

if [[ ${BASH_SOURCE[0]} != "$0" ]]; then return 0; fi
case ${1:-} in
    --dry-run)
        echo "Spot only in $region, one zone, node-a:c7a.2xlarge node-b:c7a.2xlarge"
        tag_spec instance node-a
        echo "bootstrap isolate matrix; delete on exit, verify ${#checks[@]} listings"
        python3 -B "$here/matrix.py" --dry-run
        ;;
    matrix)
        [[ $# == 1 ]] || { echo "preview with $0 --dry-run" >&2; exit 2; }
        for file in "${matrix_files[@]}"; do
            [[ -f $repo/$file ]] || { echo "missing $file" >&2; exit 1; }
        done
        [[ -f $repo/ergo-aeron-src/aeron/version.txt ]] || exit 1
        main
        ;;
    teardown)
        run=${2:?usage: $0 teardown <stamp, the run tag>}
        [[ $run =~ ^[0-9]{8}-[0-9]{6}$ ]] || exit 2
        check_login
        teardown
        ;;
    *)
        echo "usage: $0 --dry-run | matrix | teardown <stamp>" >&2
        exit 2
        ;;
esac
