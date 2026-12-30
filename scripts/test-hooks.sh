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
cp "$root"/scripts/{verify,affected,ci}.sh scripts/
mkdir -p tests/support
cp "$root/tests/support/containers.sh" tests/support/
"$root/node_modules/.bin/husky"
echo /target/ > .gitignore
# Fail loudly if a doc push calls Cargo or tries to provision a fixture.
mkdir "$dir/bin"
printf '%s\n' '#!/bin/sh' 'echo "$*" >> "$calls"' 'exit 23' > "$dir/bin/cargo"
chmod +x "$dir/bin/cargo"
ln -s cargo "$dir/bin/podman"
export calls=$dir/calls PATH="$dir/bin:$PATH"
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
git push origin main
test ! -e "$calls"
mkdir src
echo 'fn  bad() {}' > src/queue.rs
git add src/queue.rs
echo 'fn good() {}' > src/queue.rs
if git commit -qm 'fix: bad format'; then exit 1; fi
git add src/queue.rs
echo 'fn  bad() {}' > src/queue.rs
git commit -qm 'feat!: staged only'
grep -Fx 'fn  bad() {}' src/queue.rs
echo second >> README.md
git commit -qm 'docs: second commit' README.md
if git push origin main; then exit 1; fi
grep -q 'clippy .*durable_admission' "$calls"
git push origin HEAD:second 2>/dev/null && exit 1
git push origin origin/main:refs/heads/second
git push origin :second
test "$(wc -l < "$calls")" = 2
git mv src/queue.rs archived.md
git commit -qm 'chore: move queue source'
if ./scripts/verify.sh range HEAD HEAD~; then exit 1; fi
test "$(wc -l < "$calls")" = 3
grep -q 'clippy .*durable_admission' <(tail -1 "$calls")
echo 'Hook smoke tests passed'
