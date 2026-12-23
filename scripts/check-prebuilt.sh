#!/usr/bin/env bash
# Check one staged or unpacked payload, or every release artifact before packaging or publishing.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if [[ $# == 0 ]]; then
    mapfile -t crates < <(awk '/^ergo-aeron-sys-/ { print $1 }' scripts/publish-order.txt)
else
    crates=("$@")
fi

(( ${#crates[@]} > 0 )) || { echo "empty prebuilt inventory" >&2; exit 1; }
for crate in "${crates[@]}"; do
    case $crate in
        *-windows-msvc*) prefix='' suffix=lib ;;
        *) prefix=lib suffix=a ;;
    esac
    for lib in aeron aeron_driver aeron_archive_c_client; do
        archive=$crate/lib/$prefix${lib}_static.$suffix
        if [[ ! -s $archive ]]; then
            echo "missing or empty $archive" >&2
            exit 1
        fi
    done
    # The driver library carries Aeron's aeronmd.c under the name aeronmd_main. A byte search,
    # because the release job checks every target's archives on Linux, where nm cannot read Mach-O.
    driver=$crate/lib/${prefix}aeron_driver_static.$suffix
    LC_ALL=C grep -aq aeronmd_main "$driver" || {
        echo "$driver has no aeronmd_main" >&2
        exit 1
    }
    # Include the driver's transport headers and all their transitive includes.
    headers=0
    while read -r _ path; do
        case "$path" in
            *.h) cmp "ergo-aeron-src/aeron/$path" "$crate/include/$path"; headers=$((headers + 1)) ;;
            version.txt) cmp "ergo-aeron-src/aeron/$path" "$crate/include/$path" ;;
        esac
    done < ergo-aeron-sys/build/headers.manifest
    (( headers > 0 )) || { echo "empty header inventory" >&2; exit 1; }
    cmp ergo-aeron-src/aeron/LICENSE "$crate/include/LICENSE"
done
