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
cp "$root"/scripts/{verify.sh,affected.sh,ci.sh,test-selection.sh,required-tests.txt} scripts/
cp "$root/scripts/cargo-impact.py" scripts/
mkdir -p tests/support
cp "$root/tests/support/containers.sh" tests/support/
"$root/node_modules/.bin/husky"
echo /target/ > .gitignore
# Fail loudly if a doc push calls Cargo or tries to provision a fixture.
mkdir "$dir/bin"
printf '%s\n' '#!/bin/sh' 'echo "$*" >> "$calls"' 'exit 23' > "$dir/bin/cargo"
chmod +x "$dir/bin/cargo"
ln -s cargo "$dir/bin/podman"
ln -s cargo "$dir/bin/gh"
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
git push origin main > "$dir/initial" 2>&1
[[ $(grep -cx 'Selector checks passed' "$dir/initial") == 1 ]]

# Quick reads the index. Outgoing Standard must test the committed scripts,
# even if the working copy would fail. Stale untracked exports must disappear.
echo 'if' >> scripts/affected.sh
git add scripts/affected.sh
git restore --worktree --source=HEAD scripts/affected.sh
if ./scripts/verify.sh quick; then exit 1; fi
echo '# verification edit' >> scripts/affected.sh
git add scripts/affected.sh
git commit -qm 'test: change verification only'
echo 'exit 29' >> scripts/test-selection.sh
if ./scripts/verify.sh standard; then exit 1; fi
touch target/verify/range-source/stale
git push origin main > "$dir/outgoing" 2>&1
[[ $(grep -cx 'Selector checks passed' "$dir/outgoing") == 1 ]]
test ! -e target/verify/range-source/stale
git restore scripts/test-selection.sh
# Two tips with identical trees and the same base need one verification.
git commit -qm 'chore: same tree' --allow-empty
base=$(git rev-parse HEAD~2)
printf 'refs/heads/%s %s refs/heads/%s %s\n' \
    a "$(git rev-parse HEAD)" a "$base" b "$(git rev-parse HEAD~)" b "$base" |
    ./scripts/verify.sh push origin > "$dir/duplicate"
[[ $(grep -cx 'Selector checks passed' "$dir/duplicate") == 1 ]]
sed -i '1d' scripts/required-tests.txt
if ./scripts/verify.sh standard; then exit 1; fi
git restore scripts/required-tests.txt
for row in 'bad suite filter' 'default suite' 'default domains feat_01_'; do
    echo "$row" >> scripts/required-tests.txt
    if bash scripts/test-selection.sh; then exit 1; fi
    git restore scripts/required-tests.txt
done
echo 'docs only' >> README.md
./scripts/verify.sh standard > "$dir/docs"
if grep -q 'Selector checks passed' "$dir/docs"; then exit 1; fi
# A queued Standard must make its selection after acquiring the lock.
export real_flock
real_flock=$(command -v flock)
export lock_waiting=$dir/lock-waiting
mkfifo "$lock_waiting"
cat > "$dir/bin/flock" <<'STUB'
#!/bin/sh
echo waiting > "$lock_waiting"
exec "$real_flock" "$@"
STUB
chmod +x "$dir/bin/flock"
exec 8>target/verify/lock
"$real_flock" 8
./scripts/verify.sh standard > "$dir/queued" 2>&1 8>&- &
queued=$!
read -r -t 10 _ <> "$lock_waiting"
sed -i '1d' scripts/required-tests.txt
exec 8>&-
status=0
wait "$queued" || status=$?
rm "$dir/bin/flock"
if ./scripts/verify.sh standard > "$dir/fresh" 2>&1; then exit 1; fi
grep -q 'Required test removed:' "$dir/fresh"
if ((status == 0)); then
    echo 'Queued Standard accepted a removed required test' >&2
    exit 1
fi
grep -q 'Required test removed:' "$dir/queued"
git restore scripts/required-tests.txt
git restore README.md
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

# Both families must reach Clippy before either continues. A failing PostgreSQL
# worker must fail Standard, while the other worker finishes both flavors.
export rendezvous=$dir/ready
mkfifo "$rendezvous"
cat > "$dir/bin/cargo" <<'STUB'
#!/bin/sh
set -eu
echo "$*" >> "$calls"
case "$*" in
    'clippy --locked --features postgres '*) echo ready > "$rendezvous" ;;
    'clippy --locked --features mysql '*) read -r _ < "$rendezvous" ;;
    'build --locked --features postgres --example postgres_fleet_fixture') ;;
    'test --locked --features mysql --test mysql_isolation -- --ignored') ;;
    'clippy --locked --features redis '*) ;;
    'test --locked --features redis '*)
        trap 'echo cancelled >> "$calls"; exit 143' TERM
        echo running > "$rendezvous"
        sleep 5 ;;
    *) exit 24 ;;
esac
STUB
rm "$dir/bin/podman"
cat > "$dir/bin/podman" <<'STUB'
#!/bin/sh
set -eu
case "$1" in
    run)
        for image do :; done
        image=${image##*/}
        echo "${image%%:*}-$$" ;;
    port) echo 127.0.0.1:12345 ;;
    exec)
        case "$*" in
            *'psql -Xq'*) exit 23 ;;
        esac ;;
    rm)
        for id do :; done
        echo "cleanup $id" >> "$calls" ;;
    *) exit 24 ;;
esac
STUB
chmod +x "$dir/bin/podman"
echo 'echo "replica $1" >> "$calls"' > tests/support/test_mysql_replica.sh
touch tests/support/enable_postgres_tls.sh
touch tests/support/postgres_lab.sql
printf '%s\0' tests/support/{enable_postgres_tls,test_mysql_replica}.sh > "$dir/paths"
status=0
timeout 15s bash scripts/ci.sh standard "$dir/cache" "$dir/paths" > "$dir/services" 2>&1 || status=$?
[[ $status == 23 ]]
[[ $(grep -cx 'Selector checks passed' "$dir/services") == 1 ]]
[[ $(grep -c '^clippy --locked --features mysql ' "$calls") == 1 ]]
grep -qx 'replica mysql' "$calls"
grep -qx 'replica mariadb' "$calls"
[[ $(grep -c '^cleanup postgres-' "$calls") == 1 ]]
[[ $(grep -c '^cleanup mysql-' "$calls") == 1 ]]
[[ $(grep -c '^cleanup mariadb-' "$calls") == 1 ]]

# Signal only the CI parent while a foreground test is using a live fixture.
printf '%s\0' src/resources/store.rs > "$dir/cancel-paths"
bash scripts/ci.sh standard "$dir/cache" "$dir/cancel-paths" > "$dir/cancel" 2>&1 &
ci_pid=$!
if ! read -r -t 10 _ <> "$rendezvous"; then
    kill -TERM "$ci_pid"
    wait "$ci_pid" || :
    cat "$dir/cancel" >&2
    exit 1
fi
kill -TERM "$ci_pid"
status=0
wait "$ci_pid" || status=$?
[[ $status == 143 ]]
grep -qx cancelled "$calls"
[[ $(grep -c '^cleanup redis-' "$calls") == 1 ]]
test ! -e target/verify/passed
echo 'Hook smoke tests passed'
