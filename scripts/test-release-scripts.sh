#!/usr/bin/env bash
# Exercise the release and resume with local fixtures and fake curl, cargo and gh commands.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

cat >"$work/changelog.md" <<'MD'
# Changelog

## Unreleased

- Next thing.

## 0.2.0+aeron.1.55.0 - 2026-12-23

- Entry under a version with build metadata.

## 0.1.1 - 2026-12-22

- Second release entry.

## [0.1.0] - 2026-12-21

First line.
- Entry with `code`.

## 0.0.9

MD

# Fake curl: writes $FAKE_BODY to the --output file, prints $FAKE_CODE and records the URL.
cat >"$work/bin/curl" <<'EOF2'
#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) out=$2; shift 2 ;;
    --retry|--write-out) shift 2 ;;
    --silent|--show-error) shift ;;
    *) url=$1; shift ;;
  esac
done
if [[ $url == https://static.crates.io/* ]]; then
  cat "$FAKE_CRATE"
  exit 0
fi
if [[ -n ${FAKE_INDEX_CRATE:-} && ${url##*/} != "$FAKE_INDEX_CRATE" ]]; then
  printf 404
  exit 0
fi
if [[ -n ${FAKE_PUBLISH_LOG:-} && ! -s $FAKE_PUBLISH_LOG && $FAKE_CODE == 404 ]]; then
  : >"$out"
  printf 404
  exit 0
fi
printf '%s' "${FAKE_BODY:-}" >"$out"
printf '%s\n' "$url" >"$FAKE_URL_FILE"
if [[ -n ${FAKE_PUBLISH_LOG:-} ]]; then printf 200; else printf '%s' "${FAKE_CODE:-200}"; fi
EOF2
chmod +x "$work/bin/curl"

failures=0
check() { # check NAME WANT_STATUS GOT_STATUS
  if [[ "$2" != "$3" ]]; then
    echo "FAIL: $1: wanted exit $2, got $3" >&2
    failures=$((failures + 1))
  else
    echo "ok: $1"
  fi
}

notes() { # notes VERSION -> output in $work/out, status in $status
  status=0
  "$here/release-notes.sh" "$1" "$work/changelog.md" >"$work/out" 2>/dev/null || status=$?
}

notes 0.1.0
check "notes: bracketed heading with date" 0 "$status"
check "notes: only its own section" $'First line.\n- Entry with `code`.' "$(cat "$work/out")"
notes 0.1.1
check "notes: plain heading with date" 0 "$status"
check "notes: second section text" "- Second release entry." "$(cat "$work/out")"
notes 0.0.9
check "notes: empty section fails" 1 "$status"
notes 0.2.0
check "notes: missing section fails" 1 "$status"
notes 0.2.0+aeron.1.55.0
check "notes: heading with build metadata" "- Entry under a version with build metadata." "$(cat "$work/out")"

published() { # published NAME VERSION [VAR=value ...] -> status in $status, URL in $work/url
  local name=$1 version=$2
  shift 2
  status=0
  env PATH="$work/bin:$PATH" FAKE_URL_FILE="$work/url" "$@" \
    "$here/crate-published.sh" "$name" "$version" >/dev/null 2>&1 || status=$?
}

index='{"name":"demo-crate","vers":"0.1.0","deps":[],"yanked":false}
{"name":"demo-crate","vers":"0.2.0","deps":[],"yanked":true}'
published demo-crate 0.1.0 FAKE_CODE=200 "FAKE_BODY=$index"
check "index: listed version" 0 "$status"
check "index: sharded path" "https://index.crates.io/de/mo/demo-crate" "$(cat "$work/url")"
published demo-crate 0.2.0 FAKE_CODE=200 "FAKE_BODY=$index"
check "index: yanked version is reported as yanked" 3 "$status"
published demo-crate 0.3.0 FAKE_CODE=200 "FAKE_BODY=$index"
check "index: other versions only" 1 "$status"
published demo-crate 0.1.0+aeron.1.54.4 "FAKE_BODY=$index"
check "index: number already published without metadata" 4 "$status"
published demo-crate 0.1.0+aeron.1.54.4 'FAKE_BODY={"vers":"0.1.0+aeron.1.54.3","yanked":true}'
check "index: yanked number with different metadata" 4 "$status"
published demo-crate 0.1.0 FAKE_CODE=404
check "index: crate not yet published (HTTP 404)" 1 "$status"
published demo-crate 0.1.0 FAKE_CODE=503
check "index: server error is not 'not published'" 2 "$status"
published abc 0.1.0 FAKE_CODE=404
check "index: three-letter path" "https://index.crates.io/3/a/abc" "$(cat "$work/url")"
published ab 0.1.0 FAKE_CODE=404
check "index: two-letter path" "https://index.crates.io/2/ab" "$(cat "$work/url")"

cat >"$work/bin/cargo" <<'EOF2'
#!/usr/bin/env bash
if [[ $1 == metadata ]]; then
  cat "$FAKE_METADATA"
else
  echo "$*" >>"$FAKE_PUBLISH_LOG"
fi
EOF2
chmod +x "$work/bin/cargo"
version=0.1.0+aeron.1.54.4

# release-check.sh runs in a small tree with a fake `cargo metadata` and a real git repository that
# is its own origin.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
commit() {
  git -C "$work/check" -c user.name=t -c user.email=t@localhost commit --quiet --allow-empty -m "$1"
}
mkdir -p "$work/check/scripts" "$work/check/ergo-aeron-src/aeron"
cp "$here"/{release-check,release-notes,crate-published}.sh "$work/check/scripts/"
printf 'ergo-aeron-src\nergo-aeron\n' >"$work/check/scripts/publish-order.txt"
printf '## %s - 2026-12-22\n\n- Entry.\n' "$version" >"$work/check/CHANGELOG.md"
git init --quiet "$work/check"
git -C "$work/check" remote add origin "$work/check"
commit one

checked() { # checked CODE_GEN_VERSION AERON_VERSION [HTTP_CODE [INDEX_BODY]]
  jq -n --arg v "$version" --arg codegen "$1" '{packages: [
    {name: "ergo-aeron-src", version: $v, publish: null, dependencies: []},
    {name: "ergo-aeron", version: $v, publish: null, dependencies: [{name: "ergo-aeron-src", req: "=0.1.0"}]},
    (if $codegen != "" then {name: "ergo-aeron-code-gen", version: $codegen, publish: [], dependencies: []} else empty end),
    {name: "ergo-aeron-regen", version: "0.0.0", publish: [], dependencies: []}]}' >"$work/metadata.json"
  echo "$2" >"$work/check/ergo-aeron-src/aeron/version.txt"
  status=0
  env PATH="$work/bin:$PATH" FAKE_METADATA="$work/metadata.json" \
    FAKE_INDEX_CRATE=ergo-aeron FAKE_URL_FILE="$work/url" FAKE_CODE="${3:-404}" FAKE_BODY="${4:-}" \
    "$work/check/scripts/release-check.sh" >"$work/out" 2>"$work/err" || status=$?
}
checked "$version" 1.54.4
check "check: all crates on the bundled Aeron" 0 "$status"
check "check: prints the version" "$version" "$(cat "$work/out")"
checked "$version" 1.55.0
check "check: metadata is not the bundled Aeron" 1 "$status"
check "check: says which Aeron it wants" 1 "$(grep -c '+aeron\.1\.55\.0' "$work/err")"
checked 0.1.0 1.54.4
check "check: the unpublished code-gen disagrees" 1 "$status"
check "check: names the two versions" 1 "$(grep -c "different versions: 0.1.0 $version" "$work/err")"
checked 0.0.0 1.54.4
check "check: code-gen cannot opt out with 0.0.0" 1 "$status"
checked "" 1.54.4
check "check: missing code-gen" 1 "$status"
checked "$version" 1.54.4 200 '{"vers":"0.1.0+aeron.1.54.3","yanked":false}'
check "check: reused crate number stops verification" 1 "$status"
check "check: identifies the conflicting version" 1 "$(grep -Fc 'ergo-aeron 0.1.0+aeron.1.54.3' "$work/err")"
checked "$version" 1.54.4 200 "{\"vers\":\"$version\",\"yanked\":false}"
check "check: exact version can resume" 0 "$status"
checked "$version" 1.54.4 200 "{\"vers\":\"$version\",\"yanked\":true}"
check "check: yanked version stops verification" 1 "$status"
checked "$version" 1.54.4 503
check "check: index error stops verification" 1 "$status"
git -C "$work/check" tag "v$version"
checked "$version" 1.54.4
check "check: tag on this commit" 0 "$status"
commit two
checked "$version" 1.54.4
check "check: tag on another commit" 1 "$status"
check "check: names the tag" 1 "$(grep -c "tag v$version already exists" "$work/err")"

sha=0123456789abcdef0123456789abcdef01234567

# Run the GitHub release step with five local archives and record the writes in order.
cat >"$work/bin/gh" <<'EOF2'
#!/usr/bin/env bash
case "$1 $2" in
  api*) [[ -n $FAKE_TAG ]] || exit 1; echo "$FAKE_TAG" ;;
  "release view")
    [[ -n $FAKE_DRAFT ]] || exit 1
    printf '{"isDraft":%s,"targetCommitish":"%s","assets":%s}\n' "$FAKE_DRAFT" "$FAKE_TARGET" "$FAKE_ASSETS" ;;
  "release create") echo "$2 $3 $4 $5" >>"$FAKE_GH_LOG" ;;
  "release upload")
    line="upload $3"
    for file in "${@:4}"; do
      file=${file%.tar.gz}
      line+=" ${file##*-}"
    done
    echo "$line" >>"$FAKE_GH_LOG"
    exit "$FAKE_UPLOAD_STATUS" ;;
  "release edit") echo "$2 $3 $4" >>"$FAKE_GH_LOG" ;;
  *) exit 2 ;;
esac
EOF2
chmod +x "$work/bin/gh"
mkdir "$work/check/driver-archives"
for target in a b c d e; do
  echo "$target" >"$work/check/driver-archives/ergo-aeron-driver-$version-$target.tar.gz"
done
asset() { # asset TARGET CONTENT [STATE] -> the JSON that GitHub lists for a published archive
  local digest
  digest=$(echo "$2" | shasum -a 256 | cut -d' ' -f1)
  printf '{"name":"ergo-aeron-driver-%s-%s.tar.gz","digest":"sha256:%s","state":"%s"}' \
    "$version" "$1" "$digest" "${3:-uploaded}"
}
github_release() {
  status=0
  : >"$work/gh.log"
  (cd "$work/check" && env PATH="$work/bin:$PATH" VERSION="$version" SHA="$sha" GH_REPO=owner/repo \
    RUNNER_TEMP="$work" FAKE_GH_LOG="$work/gh.log" FAKE_DRAFT="$1" FAKE_TARGET="$2" \
    FAKE_UPLOAD_STATUS="${3:-0}" FAKE_TAG="${4:-}" FAKE_ASSETS="${5:-[]}" \
    "$here/release-github.sh") >"$work/out" 2>&1 || status=$?
}
github_release "" ""
check "release: create succeeds" 0 "$status"
check "release: create on verified commit" "create v$version --target $sha" "$(cat "$work/gh.log")"
github_release true "$sha" 0 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
check "release: reject a conflicting tag" 1 "$status"
check "release: leave a conflicting tag untouched" "" "$(cat "$work/gh.log")"
github_release true "$sha"
check "draft: resume succeeds" 0 "$status"
check "draft: publish after upload" "upload v$version a b c d e clobber
edit v$version --draft=false" "$(cat "$work/gh.log")"
github_release true main
check "draft: reject another target" 1 "$status"
check "draft: leave another target untouched" "" "$(cat "$work/gh.log")"
github_release true "$sha" 1
check "draft: upload failure stops release" 1 "$status"
check "draft: failed upload leaves draft" "upload v$version a b c d e clobber" "$(cat "$work/gh.log")"
all=$(asset a a),$(asset b b),$(asset c c),$(asset d d),$(asset e e)
github_release false main 0 "" "[$all]"
check "published: complete release succeeds" 0 "$status"
check "published: keep every archive" "" "$(cat "$work/gh.log")"
github_release false main 0 "" "[$(asset a a),$(asset b b)]"
check "published: resume succeeds" 0 "$status"
check "published: upload only missing archives, and replace none" "upload v$version c d e" "$(cat "$work/gh.log")"
github_release false main 0 "" "[$(asset a a),$(asset b b),$(asset c c starter)]"
check "published: an unfinished upload fails" 1 "$status"
check "published: leave it and upload the missing ones" "upload v$version d e" "$(cat "$work/gh.log")"
check "published: name the unfinished upload" 1 "$(grep -c "::error::unfinished uploads: .*-c.tar.gz" "$work/out")"
github_release false main 0 "" "[$(asset a other),$(asset b b),$(asset c c)]"
check "published: another archive under the same name fails" 1 "$status"
check "published: keep it and upload the missing ones" "upload v$version d e" "$(cat "$work/gh.log")"
check "published: name the archive that differs" 1 "$(grep -c "::error::.*-a.tar.gz" "$work/out")"
github_release false main 1 "" "[$(asset a a)]"
check "published: upload failure stops release" 1 "$status"

binary=ergo-aeron-sys-x86_64-unknown-linux-gnu
published_index="{\"name\":\"demo-crate\",\"vers\":\"$version\",\"deps\":[],\"yanked\":false}"
mkdir -p "$work/scripts" "$work/ergo-aeron-sys/build" "$work/ergo-aeron-src/aeron" \
  "$work/$binary/lib" "$work/$binary/include" "$work/$binary-$version"
cp "$here"/{release-publish,crate-published,check-prebuilt}.sh "$work/scripts/"
echo "$binary" >"$work/scripts/publish-order.txt"
echo "hash aeronc.h" >"$work/ergo-aeron-sys/build/headers.manifest"
for file in LICENSE aeronc.h; do
  echo "$file" >"$work/ergo-aeron-src/aeron/$file"
  cp "$work/ergo-aeron-src/aeron/$file" "$work/$binary/include/"
done
for lib in aeron aeron_archive_c_client; do
  echo "$lib" >"$work/$binary/lib/lib${lib}_static.a"
done
# check-prebuilt.sh reads the driver archive's symbols, so this one is real and defines aeronmd_main.
echo 'int aeronmd_main(void) { return 0; }' >"$work/aeronmd.c"
cc -c "$work/aeronmd.c" -o "$work/aeronmd.o"
ar rcs "$work/$binary/lib/libaeron_driver_static.a" "$work/aeronmd.o"
printf '{"git":{"sha1":"%s","dirty":true}}\n' "$sha" >"$work/$binary-$version/.cargo_vcs_info.json"
cp -R "$work/$binary/lib" "$work/$binary/include" "$work/$binary-$version/"
tar -czf "$work/binary.crate" -C "$work" "$binary-$version"

release() {
  status=0
  : >"$work/publish.log"
  env PATH="$work/bin:$PATH" FAKE_URL_FILE="$work/url" FAKE_PUBLISH_LOG="$work/publish.log" \
    FAKE_CRATE="$work/binary.crate" FAKE_CODE="$1" "FAKE_BODY=$published_index" \
    "$work/scripts/release-publish.sh" "$version" "$2" >"$work/out" 2>&1 || status=$?
}
release 200 "$sha"
check "resume: dirty binary crate records the verified SHA" 0 "$status"
check "resume: no second upload" "" "$(cat "$work/publish.log")"
release 200 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
check "resume: dirty binary crate from a different commit" 1 "$status"
release 404 "$sha"
check "publish: staged binary crate" 0 "$status"
check "publish: allow staged files" "publish --package $binary --allow-dirty" "$(cat "$work/publish.log")"
printf 'ergo-aeron-src\n%s\n' "$binary" >"$work/scripts/publish-order.txt"
rm "$work/$binary/lib/libaeron_static.a"
release 404 "$sha"
check "publish: missing library stops release" 1 "$status"
check "publish: no upload before all libraries are present" "" "$(cat "$work/publish.log")"

[[ "$failures" -eq 0 ]] || exit 1
echo "release scripts: all cases passed"
