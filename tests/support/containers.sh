# Sourced by the local fixture runners.
containers=()
cleanup() {
    for container in "${containers[@]}"; do
        podman rm -fv --time 0 "$container" >/dev/null || true
    done
}
trap cleanup EXIT
trap 'exit 143' TERM
start() {
    local image=$1 port_number=$2 password="$3=${4:-lab_root}"
    shift 3
    if (($#)); then shift; fi
    id=$(podman run --pull=never -d -p "127.0.0.1::$port_number" -e "$password" "$@" "docker.io/library/$image")
    containers+=("$id")
    port=$(podman port "$id" "$port_number/tcp")
    port=${port##*:}
}
ready() {
    for _ in {1..90}; do
        if "$@" >/dev/null 2>&1; then return; fi
        sleep 1
    done
    echo "Disposable database did not start" >&2
    exit 1
}
