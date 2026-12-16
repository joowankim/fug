#!/usr/bin/env bash
# 허용 목록 네트워크를 띄웁니다(여러 번 불러도 됩니다).
#
#   fug-internal : --internal 네트워크. 밖으로 나가는 경로(라우트)가 없어서, 여기에만 붙은 컨테이너는
#                  프록시를 거치지 않으면 인터넷에 닿지 못합니다.
#   fug-egress   : 일반 bridge 네트워크. 프록시만 여기에도 붙어 밖으로 나갑니다.
#   fug-egress-proxy : squid. allowlist.txt의 도메인으로 가는 HTTPS CONNECT만 통과시킵니다.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
PROXY_IMAGE="${FUG_PROXY_IMAGE:-ubuntu/squid:latest}"

docker network inspect fug-internal >/dev/null 2>&1 || docker network create --internal fug-internal >/dev/null
docker network inspect fug-egress >/dev/null 2>&1 || docker network create fug-egress >/dev/null

if [ "$(docker inspect -f '{{.State.Running}}' fug-egress-proxy 2>/dev/null || true)" != "true" ]; then
  docker rm -f fug-egress-proxy >/dev/null 2>&1 || true
  docker run -d --name fug-egress-proxy \
    --network fug-egress \
    -v "$HERE/squid.conf":/etc/squid/squid.conf:ro \
    -v "$HERE/allowlist.txt":/etc/squid/allowlist.txt:ro \
    "$PROXY_IMAGE" >/dev/null
  docker network connect fug-internal fug-egress-proxy
  # squid가 포트를 열 때까지 잠깐 기다립니다.
  for _ in $(seq 1 20); do
    docker logs fug-egress-proxy 2>&1 | grep -q "Accepting HTTP" && break
    sleep 0.5
  done
fi
echo "fug-egress-proxy 준비됨 (허용: $(tr '\n' ' ' < "$HERE/allowlist.txt"))"
