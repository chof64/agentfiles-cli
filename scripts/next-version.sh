#!/usr/bin/env bash
set -euo pipefail

ref="${1:-HEAD}"

last_tag=$(git tag --merged "$ref" --sort=-v:refname | awk '/^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found { print; found=1 }')
range="${last_tag:+${last_tag}..}${ref}"

re_merge='^Merge pull request #[0-9]+ '
re_major='^[a-z]+(\([^)]+\))?!:'
re_minor='^feat(\([^)]+\))?:'
re_patch='^(fix|perf)(\([^)]+\))?:'

bump=""
while IFS= read -r sha; do
  subject=$(git show -s --format='%s' "$sha")
  body=$(git show -s --format='%b' "$sha")

  if [[ "$subject" =~ $re_merge ]]; then
    title=$(awk 'NF { sub(/\r$/, ""); print; exit }' <<<"$body")
  else
    title="$subject"
  fi

  if [[ "$title" =~ $re_major ]] || grep -Eq '^BREAKING[ -]CHANGE:' <<<"$body"; then
    bump="major"
    break
  elif [[ "$title" =~ $re_minor ]]; then
    bump="minor"
  elif [[ "$title" =~ $re_patch ]] && [[ -z "$bump" ]]; then
    bump="patch"
  fi
done < <(git rev-list "$range")

if [[ -z "$bump" ]]; then
  echo "No releasable commits since ${last_tag:-initial commit}; skipping release." >&2
  exit 0
fi

if [[ -z "$last_tag" ]]; then
  if [[ "$bump" == "major" ]]; then
    next_version="1.0.0"
  else
    next_version="0.1.0"
  fi
else
  IFS='.' read -r major minor patch <<<"${last_tag#v}"
  case "$bump" in
    major) next_version="$((major + 1)).0.0" ;;
    minor) next_version="${major}.$((minor + 1)).0" ;;
    patch) next_version="${major}.${minor}.$((patch + 1))" ;;
  esac
fi

echo "Computed release v${next_version} (from ${last_tag:-none}, bump=${bump})" >&2
echo "$next_version"
