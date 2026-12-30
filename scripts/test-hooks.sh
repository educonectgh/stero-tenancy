#!/usr/bin/env bash
set -euo pipefail
root=$PWD
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
git init -q -b main "$dir/local"
git init -q --bare "$dir/remote"
cd "$dir/local"
git config user.name Fixture
git config user.email fixture@example.invalid
git remote add origin "$dir/remote"
mkdir .husky scripts
cp "$root"/.husky/{pre-commit,commit-msg,pre-push} .husky/
cp "$root/scripts/verify.sh" scripts/
"$root/node_modules/.bin/husky"
echo /target/ > .gitignore
# Exercise the real full runner and its cache with a tiny final stage.
sed '/^step Formatting and toolchains/,$d' "$root/scripts/ci.sh" > scripts/ci.sh
cat >> scripts/ci.sh <<'EOF'
echo "$input" >> "$cache/runs"
test -f pass
mv "$tmp/key" "$cache/passed"
EOF
mkdir -p tests/support
cp "$root/tests/support/containers.sh" tests/support/
git add .
git commit -qm 'chore: fixture'
echo docs > README.md
git add README.md
if git commit -qm 'invalid title'; then exit 1; fi
git commit -qm 'docs(readme): update' -m 'body'
[[ $(git log -1 --format=%s) == 'docs(readme): update [skip ci]' ]]
[[ $(git log -1 --format=%b) == body ]]
git commit --amend --no-edit -q
[[ $(git log -1 --format=%s) == 'docs(readme): update [skip ci]' ]]
echo 'fn  bad() {}' > file.rs
git add file.rs
echo 'fn good() {}' > file.rs
if git commit -qm 'fix: bad format'; then exit 1; fi
git add file.rs
echo 'fn  bad() {}' > file.rs
git commit -qm 'feat!: staged only'
grep -Fx 'fn  bad() {}' file.rs
touch pass
if git push origin main; then exit 1; fi
test ! -f target/verify/passed
git add pass
git commit -qm 'fix: pass'
git push origin main
git push origin main:second
test "$(wc -l < target/verify/runs)" = 2
git push origin :second
test "$(wc -l < target/verify/runs)" = 2
echo 'Hook smoke tests passed'
