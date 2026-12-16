# run-task.sh와 escape-test.sh가 같이 쓰는 컨테이너 제한. 두 스크립트가 같은 조건에서 도는 것을 보장합니다.
# 쓰기 전에 HERE, WORKSPACE를 정하고 source 합니다. 결과는 배열 SANDBOX_ARGS.

IMAGE="${FUG_IMAGE:-fug-sandbox}"

sandbox_args() {
  local net_args=()
  if [ -z "${FUG_DOCKER_NETWORK:-}" ]; then
    "$HERE/net/up.sh" >&2
    net_args=(--network fug-internal -e HTTPS_PROXY=http://fug-egress-proxy:3128)
  else
    net_args=(--network "$FUG_DOCKER_NETWORK")
  fi
  SANDBOX_ARGS=(
    --rm
    --read-only
    --tmpfs /tmp:rw,size=64m
    --tmpfs /home/agent:rw,size=64m,uid=10001,gid=10001
    --cap-drop ALL
    --security-opt no-new-privileges
    --pids-limit 256
    --memory 1g --cpus 2
    "${net_args[@]}"
    -v "$WORKSPACE":/work
  )
}
