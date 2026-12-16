#!/usr/bin/env bash
# 컨테이너 안에서 fug task를 한 번 돌립니다.
#
#   ANTHROPIC_API_KEY=... sandbox/run-task.sh "프롬프트"
#   ANTHROPIC_AUTH_TOKEN=$(ant auth print-credentials --access-token) sandbox/run-task.sh "프롬프트"
#
# - 자격 증명은 `-e ANTHROPIC_API_KEY`, `-e ANTHROPIC_AUTH_TOKEN`(값 없이 이름만)으로 넘겨서, 명령줄·이미지·파일에 남지 않고
#   호스트 환경변수에서 컨테이너 환경변수로만 옮겨 갑니다.
# - 작업 폴더는 sandbox/workspace 하나만 /work에 붙입니다(bind mount).
# - 루트 파일 시스템은 읽기 전용, 모든 리눅스 capability 제거, 권한 상승 금지, 메모리·CPU·프로세스 수 제한.
# - 네트워크는 기본으로 허용 목록 모드입니다: 밖으로 나가는 경로가 없는 fug-internal에만 붙고,
#   net/allowlist.txt의 도메인만 통과시키는 프록시(fug-egress-proxy)를 거쳐야 나갈 수 있습니다.
#   FUG_DOCKER_NETWORK=bridge 처럼 네트워크를 직접 주면 허용 목록 없이 돕니다.
set -euo pipefail

if [ -z "${ANTHROPIC_API_KEY:-}" ] && [ -z "${ANTHROPIC_AUTH_TOKEN:-}" ]; then
  echo "ANTHROPIC_API_KEY 또는 ANTHROPIC_AUTH_TOKEN 환경변수가 필요합니다" >&2
  exit 2
fi
PROMPT="${1:?프롬프트를 첫 인자로 주세요}"
MODEL="${FUG_MODEL:-claude-haiku-5-5}"
IMAGE="${FUG_IMAGE:-fug-sandbox}"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORKSPACE="${FUG_WORKSPACE:-$HERE/workspace}"
mkdir -p "$WORKSPACE"

NET_ARGS=()
if [ -z "${FUG_DOCKER_NETWORK:-}" ]; then
  "$HERE/net/up.sh" >&2
  NET_ARGS=(--network fug-internal -e HTTPS_PROXY=http://fug-egress-proxy:3128)
else
  NET_ARGS=(--network "$FUG_DOCKER_NETWORK")
fi

exec docker run --rm \
  --read-only \
  --tmpfs /tmp:rw,size=64m \
  --tmpfs /home/agent:rw,size=64m,uid=10001,gid=10001 \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  --pids-limit 256 \
  --memory 1g --cpus 2 \
  "${NET_ARGS[@]}" \
  -v "$WORKSPACE":/work \
  -e ANTHROPIC_API_KEY \
  -e ANTHROPIC_AUTH_TOKEN \
  "$IMAGE" \
  --model "$MODEL" --max-duration "${FUG_MAX_DURATION:-300}" --prompt "$PROMPT"
