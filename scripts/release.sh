#!/usr/bin/env bash
set -euo pipefail

if [ -d "${HOME:-}/.cargo/bin" ]; then
  export PATH="${HOME}/.cargo/bin:${PATH}"
fi

usage() {
  cat <<'EOF'
Usage:
  ./scripts/release.sh <version> [--push] [--skip-checks]

Examples:
  ./scripts/release.sh 0.1.1
  ./scripts/release.sh 0.1.1 --push

What it does:
  1. Verifies a clean git working tree and a matching `## [<version>]` section in CHANGELOG.md
  2. Updates workspace + internal crate versions in Cargo.toml (5 locations) and syncs Cargo.lock
  3. Runs cargo fmt, clippy, test, and baekji-protocol publish dry-run (unless --skip-checks)
  4. Creates a release commit and annotated `v<version>` tag
  5. With --push, pushes main and `v<version>` to origin (triggering GitHub Release, crates.io, and Homebrew Tap)
EOF
}

if [ "$#" -lt 1 ]; then
  usage >&2
  exit 2
fi

RAW_VERSION=""
DO_PUSH=0
SKIP_CHECKS=0

for arg in "$@"; do
  case "${arg}" in
    -h|--help)
      usage
      exit 0
      ;;
    --push)
      DO_PUSH=1
      ;;
    --skip-checks)
      SKIP_CHECKS=1
      ;;
    -*)
      echo "error: unknown flag '${arg}'" >&2
      usage >&2
      exit 2
      ;;
    *)
      if [ -n "${RAW_VERSION}" ]; then
        echo "error: unexpected extra argument '${arg}'" >&2
        usage >&2
        exit 2
      fi
      RAW_VERSION="${arg}"
      ;;
  esac
done

VERSION="${RAW_VERSION#v}"
TAG="v${VERSION}"

if ! [[ "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "error: invalid SemVer version '${RAW_VERSION}' (expected e.g. 0.1.1)" >&2
  exit 1
fi

REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "${REPO_ROOT}"

DIRTY_OTHER="$(git status --porcelain | awk '$2 != "CHANGELOG.md" {print}')"
if [ -n "${DIRTY_OTHER}" ]; then
  echo "error: git working tree has uncommitted changes outside CHANGELOG.md." >&2
  echo "Commit or stash them before releasing:" >&2
  echo "${DIRTY_OTHER}" >&2
  exit 1
fi

if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
  echo "error: tag '${TAG}' already exists locally." >&2
  exit 1
fi

if ! grep -qE "^## \[${VERSION//./\\.}\]" CHANGELOG.md; then
  echo "error: CHANGELOG.md is missing a '## [${VERSION}]' section." >&2
  echo "Add release notes for ${VERSION} to CHANGELOG.md, commit it, and re-run." >&2
  exit 1
fi

python3 - "${VERSION}" <<'PY'
import re, sys, tomllib

new_ver = sys.argv[1]
with open("Cargo.toml", encoding="utf-8") as f:
    text = f.read()

text, n_pkg = re.subn(
    r'(\[workspace\.package\]\n(?:[^\[]*?\n)?version\s*=\s*")[^"]+(")',
    rf'\g<1>{new_ver}\g<2>',
    text,
    count=1,
)
if n_pkg != 1:
    sys.exit("error: failed to update [workspace.package] version in Cargo.toml")

for crate in ("baekji-protocol", "baekji-providers", "baekji-tools", "baekji-core"):
    text, n = re.subn(
        rf'^({re.escape(crate)}\s*=\s*\{{[^}}]*version\s*=\s*")[^"]+(")',
        rf'\g<1>{new_ver}\g<2>',
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if n != 1:
        sys.exit(f"error: failed to update {crate} version in Cargo.toml")

with open("Cargo.toml", "w", encoding="utf-8") as f:
    f.write(text)

with open("Cargo.toml", "rb") as f:
    data = tomllib.load(f)

assert data["workspace"]["package"]["version"] == new_ver
for crate in ("baekji-protocol", "baekji-providers", "baekji-tools", "baekji-core"):
    assert data["workspace"]["dependencies"][crate]["version"] == new_ver

print(f"Updated Cargo.toml (workspace + 4 internal crates) to {new_ver}")
PY

echo "Syncing Cargo.lock..."
cargo metadata --format-version 1 >/dev/null

if [ "${SKIP_CHECKS}" -eq 0 ]; then
  echo "Running release verification checks..."
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  cargo publish --dry-run -p baekji-protocol --allow-dirty
fi

git add Cargo.toml Cargo.lock CHANGELOG.md
if git diff --cached --quiet; then
  echo "error: Cargo.toml and Cargo.lock already had version ${VERSION}; nothing to commit." >&2
  exit 1
fi

git commit -m "chore(release): ${TAG} 릴리스"
git tag -a "${TAG}" -m "Release ${TAG}"

echo ""
echo "Created commit and annotated tag ${TAG}."

if [ "${DO_PUSH}" -eq 1 ]; then
  git push origin HEAD:main
  git push origin "${TAG}"
  echo "Pushed main and ${TAG} to origin."
else
  echo "Review with: git show --stat HEAD"
  echo "Push with:   git push origin HEAD:main && git push origin ${TAG}"
fi
