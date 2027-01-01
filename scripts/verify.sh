#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
export RUSTUP_TOOLCHAIN=1.100.1
mode=${1:-}
if [[ $mode == full ]]; then
    # Include lock acquisition and source export in the budget. Reserve the
    # last ten seconds for fixture cleanup before forcing termination.
    exec timeout --kill-after=10s 890s bash "$0" full-timed "${2:-HEAD}"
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

revision() {
    local tree cache
    tree=$(git rev-parse --verify "$1^{tree}")
    mode="$level $*"
    stage="exporting $tree"
    cache=$PWD/target/verify
    mkdir -p "$cache"
    # Serialize access to the installer fixtures' shared target/debug binaries.
    exec 9>"$cache/lock"
    flock 9
    export_dir=$(mktemp -d "$cache/source.XXXXXXXX")
    trap 'status=$?; rm -rf -- "$export_dir"; finish "$status"; exit "$status"' EXIT
    git archive "$tree" | tar -x -C "$export_dir"
    source=$export_dir
    if [[ $level == full ]]; then
        # Keep Cargo's source paths and unchanged mtimes stable across runs.
        # Refresh from Git and discard files left by an earlier run.
        source=$cache/full-source
        mkdir -p "$source"
        rsync -rlpc --delete --exclude=/target -- "$export_dir/" "$source/"
    fi
    ln -sfnT "$PWD/target" "$source/target"
    stage="$level for $tree"
    (
        unset $(git rev-parse --local-env-vars)
        # Husky prepends a relative Node bin path. Full uses only system tools.
        export PATH=${PATH#node_modules/.bin:}
        cd "$source"
        if [[ $level == full ]]; then
            bash scripts/ci.sh full "$cache" "$tree" 2>&1 | tee "$cache/manual.log"
        else
            check_files worktree
            bash scripts/ci.sh standard "$cache" "$scratch/paths"
        fi
    ) </dev/null 9>&-
    rm -rf -- "$export_dir"
    trap finish EXIT
    exec 9>&-
}

case $mode in
    quick) quick ;;
    standard)
        git diff --check HEAD
        { git diff --name-only -z --no-renames HEAD; git ls-files --others --exclude-standard -z; } > "$scratch/paths"
        check_files worktree
        bash scripts/ci.sh standard "$PWD/target/verify" "$scratch/paths"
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
        while read -r ref oid remote old; do
            [[ $oid =~ ^0+$ ]] && continue
            if [[ $old =~ ^0+$ ]]; then
                # New branch. Compare with the fork point, or check the whole tree.
                old=$(git merge-base "$oid" "refs/remotes/$remote_name/main" 2>/dev/null ||
                    git hash-object -t tree --stdin </dev/null)
            fi
            key="$old:$oid"
            [[ ${seen[$key]:-} ]] && continue
            seen[$key]=1
            stage="Standard for $ref"
            echo "$stage ($old..$oid)"
            ./scripts/verify.sh range "$oid" "$old" </dev/null
        done < "$scratch/refs"
        ;;
    *) echo "Usage: $0 quick|standard|full [revision]" >&2; exit 2 ;;
esac
