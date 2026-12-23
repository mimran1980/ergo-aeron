#!/bin/bash
# Offline. Replace the service boundary before calling any lab function.
set -eu
cd "$(dirname "$0")"
# shellcheck source-path=SCRIPTDIR
source ./lab.sh
run=20261222-101010
ec2() {
    case $1 in
        describe-*) [[ $* == *"Name=tag:owner,Values=ergon-lab"* && $* == *"Name=tag:run,Values=$run"* ]] || return 2 ;;
        *) echo "unexpected operation $1" >&2; return 2 ;;
    esac
    if [[ $1 == describe-nat-gateways && $2 != --filter ]]; then return 2; fi
    if [[ $1 == "$failure" ]]; then return 1; fi
}
failure=
teardown
for failure in describe-images describe-volumes; do
    if report=$(teardown 2>&1); then exit 1; fi
    [[ $report == *"NOT verified"* ]]
done
failure=
for status in 0 1 130; do
    result=0
    report=$( (created=1; trap cleanup EXIT; exit "$status") ) || result=$?
    [[ $result == "$status" && $report == *"teardown verified"* ]]
done
echo 'offline teardown checks passed'

[[ $(limit matrix) == 5400 && $max_hours == 2 ]]
spot_limit() { echo "$quota"; }
ec2() {
    case $1 in
        describe-instances) printf 'c7a.2xlarge\tc7a.2xlarge\n' ;;
        describe-spot-instance-requests) echo c7a.2xlarge ;;
        describe-instance-types) echo 8 ;;
        *) return 1 ;;
    esac
}
quota=40.0
check_quota
for quota in 39.0 None; do
    if check_quota >/dev/null 2>&1; then exit 1; fi
done
echo 'offline quota and deadline checks passed'
