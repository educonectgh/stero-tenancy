#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
export RUSTUP_TOOLCHAIN=1.100.1
mode=${1:-}
if [[ $mode == full ]]; then
    # Include lock acquisition and source export in the budget. Reserve the
    # last ten seconds for fixture cleanup before forcing termination.
    exec timeout --kill-after=10s 1790s bash "$0" full-timed "${2:-HEAD}"
fi
stage=$mode
scratch=$(mktemp -d)
finish() {
    status=${1:-$?}
    rm -rf -- "$scratch"
    if ((status)); then
        if [[ $mode == push ]]; then return "$status"; fi
        echo "Failed: $stage (${SECONDS}s). Reproduce: ./scripts/verify.sh $mode" >&2
    else
        echo "$mode passed (${SECONDS}s)"
    fi
}
trap finish EXIT
trap 'exit 143' TERM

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
            scripts/*.sh|tests/support/native_admission.sh|tests/support/server_runtime.sh|tests/support/containers.sh|examples/deployment_lab.sh) bash -n "$scratch/input" ;;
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

# Keep the base outside the exported tree. A new branch can have an empty base.
save_required_tests() {
    local entry
    entry=$(git ls-tree "$1" -- scripts/required-tests.txt)
    : > "$scratch/required-tests"
    if [[ -n $entry ]]; then
        git show "$1:scripts/required-tests.txt" > "$scratch/required-tests"
    fi
}

lock_cache() {
    cache=$PWD/target/verify
    mkdir -p "$cache"
    # Exports and generated installer binaries must not change under another run.
    exec 9>"$cache/lock"
    flock 9
}

cargo_impact() {
    local base=$1 path found=false
    while IFS= read -r -d '' path; do
        case "$path" in Cargo.toml|Cargo.lock|src/lib.rs) found=true ;; esac
    done < "$scratch/paths"
    $found || return 1
    mkdir "$scratch/cargo-base" "$scratch/cargo-base/src"
    for path in Cargo.toml Cargo.lock src/lib.rs; do
        git show "$base:$path" > "$scratch/cargo-base/$path" || return 1
    done
}

revision() {
    local impact_base=
    local tree cache source
    tree=$(git rev-parse --verify "$1^{tree}")
    mode="$level $*"
    stage="exporting $tree"
    if [[ $level == range ]]; then
        save_required_tests "$2"
        if cargo_impact "$2" 2>/dev/null; then impact_base=$scratch/cargo-base; fi
    fi
    lock_cache
    export_dir=$(mktemp -d "$cache/source.XXXXXXXX")
    trap 'status=$?; rm -rf -- "$export_dir"; finish "$status"; exit "$status"' EXIT
    git archive "$tree" | tar -x -C "$export_dir"
    # Keep Cargo paths and unchanged mtimes stable. Refresh bytes and permissions
    # from this exact tree, pruning deletions and leftovers from failed runs.
    source=$cache/$level-source
    [[ ! -L $source ]] || { echo "Refusing symlinked export: $source" >&2; exit 1; }
    mkdir -p "$source"
    rsync -rlpc --delete --exclude=/target -- "$export_dir/" "$source/"
    ln -sfnT "$PWD/target" "$source/target"
    stage="$level for $tree"
    (
        while IFS= read -r var; do unset "$var"; done < <(git rev-parse --local-env-vars)
        # Husky prepends a relative Node bin path. Full uses only system tools.
        export PATH=${PATH#node_modules/.bin:}
        cd "$source"
        if [[ $level == full ]]; then
            bash scripts/ci.sh full "$cache" "$tree" 2>&1 | tee "$cache/manual.log"
        else
            check_files worktree
            bash scripts/ci.sh standard "$cache" "$scratch/paths" "$scratch/required-tests" "${impact_base:-}"
        fi
    ) </dev/null 9>&-
    rm -rf -- "$export_dir"
    trap finish EXIT
    exec 9>&-
}

case $mode in
    quick) quick ;;
    standard)
        lock_cache
        git diff --check HEAD
        { git diff --name-only -z --no-renames HEAD; git ls-files --others --exclude-standard -z; } > "$scratch/paths"
        check_files worktree
        save_required_tests HEAD
        bash scripts/ci.sh standard "$cache" "$scratch/paths" "$scratch/required-tests" 9>&-
        ;;
    full-timed) level=full; revision "${2:-HEAD}" ;;
    range)
        level=range
        mode="range $2 $3"
        git diff --check "$3" "$2"
        git diff --name-only --no-renames -z "$3" "$2" > "$scratch/paths"
        if [[ -s $scratch/paths ]]; then revision "$2" "$3"; fi
        ;;
    push)
        # Consume every ref before a child process can read Git's input.
        remote_name=${2:-origin}
        declare -A seen=()
        cat > "$scratch/refs"
        while read -r ref oid _remote old; do
            [[ $oid =~ ^0+$ ]] && continue
            if [[ $old =~ ^0+$ ]]; then
                # New branch. Compare with the fork point, or check the whole tree.
                old=$(git merge-base "$oid" "refs/remotes/$remote_name/main" 2>/dev/null ||
                    git hash-object -t tree --stdin </dev/null)
            fi
            # Distinct refs may carry identical before/after trees in one push.
            base_tree=$(git rev-parse --verify "$old^{tree}")
            tip_tree=$(git rev-parse --verify "$oid^{tree}")
            key="$base_tree:$tip_tree"
            [[ ${seen[$key]:-} ]] && continue
            seen[$key]=1
            stage="Standard for $ref"
            echo "$stage ($old..$oid)"
            ./scripts/verify.sh range "$oid" "$old" </dev/null
        done < "$scratch/refs"
        ;;
    *) echo "Usage: $0 quick|standard|full [revision]" >&2; exit 2 ;;
esac
