#!/usr/bin/env bash
# Renders the picture at the top of the README from real saboteur runs:
#   .github/assets/hero/render.sh
# Writes .github/assets/hero-light.webp and .github/assets/hero-dark.webp.
#
# shop/ has a small Python project: main (base/), a change with its tests (pr/), and the tests after the first run
# (fixed/). answer.json is what Claude Sonnet returned for the prompt of this change, so the render needs no LLM.
#
# Needs python3 with pytest and coverage, Google Chrome or Chromium, and cwebp.
# HERO_KEEP=<dir> also keeps the runs, hero.html and the PNG files there.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
runs=$work/runs
mkdir "$runs" "$work/bin" "$work/shop"

cargo build --quiet --release --locked --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
printf '#!/bin/sh\ncat > /dev/null\ncat "%s"\n' "$here/shop/answer.json" > "$work/bin/saboteur-claude"
chmod +x "$work/bin/saboteur-claude"
export PATH="$root/target/release:$work/bin:$PATH" PYTHONDONTWRITEBYTECODE=1

# No Git setting of the user is read, and the commits are the same on every render.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 \
  GIT_AUTHOR_NAME=Demo GIT_AUTHOR_EMAIL=demo@example.com GIT_AUTHOR_DATE=2026-01-01T00:00:00Z \
  GIT_COMMITTER_NAME=Demo GIT_COMMITTER_EMAIL=demo@example.com GIT_COMMITTER_DATE=2026-01-01T00:00:00Z
cd "$work/shop"
git init -q -b main
cp "$here"/shop/base/*.py .
cp "$root/examples/python.toml" saboteur.toml
git add . && git commit -q -m main
git switch -q -c free-shipping
cp "$here"/shop/pr/*.py .
git commit -q -a -m "free shipping and a coupon"

COVERAGE_FILE=$work/coverage python3 -m coverage run --branch -m pytest -q -p no:cacheprovider > "$runs/pytest.txt"
COVERAGE_FILE=$work/coverage python3 -m coverage report --include=checkout.py --format=total > "$runs/coverage.txt"

# The page shows `--plan plan.json --out report.json`. Only the folder in front of the names is left out.
check() {
  saboteur check --cache-dir "$work/cache" --plan "$runs/plan.json" --out "$runs/report.json" > "$runs/output" 2>&1 || true
  sed "s|$runs/||" "$runs/output" > "$runs/$1"
}
check check.txt
cp "$runs/report.json" "$runs/first-report.json"
cp "$here"/shop/fixed/*.py .
git commit -q -a -m "test the limits"
check pass.txt
cp "$runs/report.json" "$runs/second-report.json"
mv "$runs/first-report.json" "$runs/report.json"

python3 "$here/build.py" "$runs"

chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
for candidate in ${CHROME:-} google-chrome google-chrome-stable chromium; do
  command -v "$candidate" > /dev/null 2>&1 && chrome=$candidate && break
done
for theme in light dark; do
  # shellcheck disable=SC2086
  "$chrome" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=3 ${CHROME_ARGS:-} \
    --window-size=1600,1112 --virtual-time-budget=10000 \
    --screenshot="$work/hero-$theme.png" "file://$here/hero.html?theme=$theme" 2> /dev/null
  cwebp -quiet -q 90 -m 6 "$work/hero-$theme.png" -o "$root/.github/assets/hero-$theme.webp"
done
if [ -n "${HERO_KEEP:-}" ]; then
  mkdir -p "$HERO_KEEP"
  cp -R "$runs" "$work"/hero-*.png "$HERO_KEEP/"
  mv "$here/hero.html" "$HERO_KEEP/"
else
  rm "$here/hero.html"
fi
