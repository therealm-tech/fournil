#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Bump Fournil's version, commit, tag, then ask before pushing: the tag publishes every image.

Usage:
  scripts/release.sh app (<version> | --major | --minor | --patch) [--dry-run]

Examples:
  scripts/release.sh app --minor            # 0.3.2 -> 0.4.0
  scripts/release.sh app 1.0.0-rc1          # a release candidate: images, no release page
  scripts/release.sh app --patch --dry-run  # say what would happen, change nothing
EOF
}

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

usage_error() {
  printf '%s\n\n' "$*" >&2
  usage >&2
  exit 1
}

# Whether version $1 comes after $2: a release comes after its release candidates.
comes_after() {
  local next="${1%%-*}" last="${2%%-*}"
  if [[ "$next" != "$last" ]]; then
    [[ "$(printf '%s\n%s\n' "$last" "$next" | sort --version-sort | tail -n 1)" == "$next" ]]
  elif [[ "$2" != *-* ]]; then
    return 1
  elif [[ "$1" != *-* ]]; then
    return 0
  else
    [[ "$1" != "$2" && "$(printf '%s\n%s\n' "$2" "$1" | sort --version-sort | tail -n 1)" == "$1" ]]
  fi
}

manifest=fournil/Cargo.toml
semver='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'

artefact=""
target=""
bump=""
dry_run=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h | --help)
      usage
      exit 0
      ;;
    --major | --minor | --patch)
      [[ -z "$bump" && -z "$target" ]] || usage_error "give one version or one bump flag."
      bump="${1#--}"
      ;;
    --dry-run) dry_run=true ;;
    app)
      [[ -z "$artefact" ]] || usage_error "name the artefact once."
      artefact=app
      ;;
    chart) die "this repository has no chart." ;;
    -*) usage_error "unknown option: $1" ;;
    *)
      [[ -n "$artefact" ]] || usage_error "name the artefact first: app."
      [[ -z "$bump" && -z "$target" ]] || usage_error "give one version or one bump flag."
      [[ "$1" =~ $semver ]] || usage_error "$1 is not a version: X.Y.Z or X.Y.Z-rcN."
      target="$1"
      ;;
  esac
  shift
done
[[ "$artefact" == app ]] || usage_error "name the artefact: app."
[[ -n "$bump" || -n "$target" ]] || usage_error "give a version or a bump flag."

cd "$(git rev-parse --show-toplevel)"

current="$(sed -nE 's/^version = "([^"]+)"$/\1/p' "$manifest")"
[[ "$current" =~ $semver ]] || die "$manifest holds no version this script can read."

if [[ -n "$bump" ]]; then
  [[ "$current" != *-* ]] || die "$current is a prerelease: give the version instead of --$bump."
  IFS=. read -r major minor patch <<< "$current"
  case "$bump" in
    major) target="$((major + 1)).0.0" ;;
    minor) target="$major.$((minor + 1)).0" ;;
    patch) target="$major.$minor.$((patch + 1))" ;;
  esac
fi
tag="v$target"
subject="release $tag"

if "$dry_run"; then
  printf 'artefact: app\nversion:  %s -> %s\ncommit:   %s\ntag:      %s\n' "$current" "$target" "$subject" "$tag"
  exit 0
fi

[[ -z "$(git status --porcelain)" ]] || die "the working tree is not clean: commit or stash first."
remote_head="$(git symbolic-ref --quiet --short refs/remotes/origin/HEAD || echo origin/main)"
default_branch="${remote_head#origin/}"
branch="$(git symbolic-ref --quiet --short HEAD || true)"
[[ "$branch" == "$default_branch" ]] || die "release from $default_branch, not from ${branch:-a detached HEAD}."
git fetch --quiet --tags origin
[[ "$(git rev-parse HEAD)" == "$(git rev-parse "origin/$default_branch")" ]] ||
  die "$branch differs from origin/$default_branch: release only what is merged, pull first."
! git rev-parse --quiet --verify "refs/tags/$tag" > /dev/null || die "$tag exists already."
comes_after "$target" "$current" || die "$target does not come after $current."

# Until the commit, a failure leaves the files as they were.
trap 'git checkout --quiet HEAD -- "$manifest" Cargo.lock' ERR

awk -v version="$target" '
  !done && /^version = "[^"]*"$/ { print "version = \"" version "\""; done = 1; next }
  { print }
' "$manifest" > "$manifest.new"
mv "$manifest.new" "$manifest"
cargo update --workspace --quiet

git add "$manifest" Cargo.lock
git commit --quiet --message "$subject"
trap 'printf "the commit of %s is made but not tagged: undo it with git reset --hard HEAD~1.\n" "$tag" >&2' ERR
git tag --annotate "$tag" --message "$subject"
trap - ERR
printf 'committed "%s" and tagged %s.\n' "$subject" "$tag"

reply=""
if [[ -t 0 ]]; then
  printf 'push %s and %s to origin? this publishes the release. [y/N] ' "$branch" "$tag"
  read -r reply
fi
if [[ "$reply" == y || "$reply" == Y ]]; then
  git push --atomic origin "$branch" "$tag"
else
  printf 'not pushed. to publish later:\n  git push --atomic origin %s %s\n' "$branch" "$tag"
fi
