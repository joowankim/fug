#!/usr/bin/env bash
# up.sh가 만든 프록시 컨테이너와 네트워크 둘을 지웁니다.
docker rm -f fug-egress-proxy >/dev/null 2>&1 || true
docker network rm fug-internal fug-egress >/dev/null 2>&1 || true
echo "정리됨"
