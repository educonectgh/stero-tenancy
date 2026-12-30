#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
export RUSTUP_TOOLCHAIN=1.100.1
mode=${1:-}
stage=$mode
scratch=$(mktemp -d)
finish() {
    status=${1:-$?}
    rm -rf -- "$scratch"
    if ((status)); then
        echo "Failed: $stage (${SECONDS}s). Reproduce: ./scripts/verify.sh $mode" >&2
    else
        echo "$mode passed (${SECONDS}s)"
    fi
}
trap finish EXIT

check_files() {
    while IFS= read -r -d '' path; do
        stage="checking $path"
        if [[ $1 == staged ]]; then
            git cat-file blob ":$path" > "$scratch/input"
        else
            [[ -f $path ]] || continue
            cat -- "$path" > "$scratch/input"
        fi
        case "$path" in
            *.rs)
                rustfmt --edition 2024 --config skip_children=true --emit stdout < "$scratch/input" > "$scratch/formatted"
                diff -u --label "$path" --label "rustfmt $path" "$scratch/input" "$scratch/formatted"
                ;;
            scripts/*.sh|tests/support/native_admission.sh) bash -n "$scratch/input" ;;
            *.sh|.husky/*) sh -n "$scratch/input" ;;
            package*.json) node -e 'JSON.parse(require("fs").readFileSync(0,"utf8"))' < "$scratch/input" ;;
        esac
    done < "$scratch/paths"
}
quick() {
    git diff --cached --check
    git diff --cached --name-only -z --diff-filter=ACMRT > "$scratch/paths"
    check_files staged
}

full() {
    local tree cache
    tree=$(git rev-parse --verify "$1^{tree}")
    mode="full $1"
    stage="exporting $tree"
    cache=$PWD/target/verify
    mkdir -p "$cache"
    # Serialize access to the installer fixtures' shared target/debug binaries.
    exec 9>"$cache/lock"
    flock 9
    source=$(mktemp -d "$cache/source.XXXXXXXX")
    trap 'status=$?; rm -rf -- "$source"; finish "$status"; exit "$status"' EXIT
    git archive "$tree" | tar -x -C "$source"
    ln -s "$PWD/target" "$source/target"
    stage="local CI for $tree"
    (
        unset $(git rev-parse --local-env-vars)
        cd "$source"
        bash scripts/ci.sh full "$cache" "$tree"
    ) </dev/null
    rm -rf -- "$source"
    trap finish EXIT
    exec 9>&-
}

case $mode in
    quick) quick ;;
    standard)
        quick
        git diff --check
        { git diff --name-only -z --no-renames HEAD; git ls-files --others --exclude-standard -z; } > "$scratch/paths"
        check_files worktree
        bash scripts/ci.sh standard "$PWD/target/verify" "$scratch/paths"
        ;;
    full) full "${2:-HEAD}" ;;
    push)
        # Consume every ref before a child process can read Git's input.
        cat > "$scratch/refs"
        while read -r ref oid remote old; do
            [[ $oid =~ ^0+$ ]] && continue
            full "$oid"
        done < "$scratch/refs"
        ;;
    *) echo "Usage: $0 quick|standard|full [revision]" >&2; exit 2 ;;
esac
