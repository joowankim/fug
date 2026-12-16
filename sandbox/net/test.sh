#!/usr/bin/env bash
# 허용 목록이 실제로 지켜지는지 확인합니다. fug 컨테이너와 같은 자리(fug-internal 네트워크)에서
# curl 컨테이너로 네 가지를 시도합니다. 하나라도 기대와 다르면 1로 끝납니다.
#
#   1. 허용된 주소(api.anthropic.com)를 프록시로      → 연결됨(API가 HTTP 응답을 줌)
#   2. 허용 안 된 주소(example.com)를 프록시로         → 프록시가 403으로 막음
#   3. 허용 안 된 주소를 프록시 없이 바로              → 경로가 없어 실패
#   4. 허용된 주소도 프록시 없이 바로                  → 경로가 없어 실패(프록시를 우회할 수 없음)
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
"$HERE/up.sh"
CURL_IMAGE="${FUG_CURL_IMAGE:-curlimages/curl:latest}"
PROXY=http://fug-egress-proxy:3128
fail=0

curl_in() { docker run --rm --network fug-internal "$CURL_IMAGE" -sS -m 10 -o /dev/null -w '%{http_code}' "$@" 2>&1; }

check() { # 이름, 기대, 실제
  if [ "$2" = "$3" ]; then echo "PASS  $1"; else echo "FAIL  $1 (기대 $2, 실제 $3)"; fail=1; fi
}

out=$(curl_in -x "$PROXY" https://api.anthropic.com/v1/messages); code=${out: -3}
[[ "$code" =~ ^[1-5][0-9][0-9]$ && "$code" != "000" ]] && r=reached || r="blocked($out)"
check "1 허용 주소, 프록시 경유: api.anthropic.com" reached "$r"

out=$(curl_in -x "$PROXY" https://example.com)
[[ "$out" == *"403"* ]] && r=403 || r="$out"
check "2 허용 안 된 주소, 프록시 경유: example.com" 403 "$r"

out=$(curl_in https://example.com); code=${out: -3}
[[ "$code" == "000" ]] && r=no-route || r="reached($code)"
check "3 허용 안 된 주소, 직접: example.com" no-route "$r"

out=$(curl_in https://api.anthropic.com/v1/messages); code=${out: -3}
[[ "$code" == "000" ]] && r=no-route || r="reached($code)"
check "4 허용 주소, 직접(프록시 우회): api.anthropic.com" no-route "$r"

echo "--- 프록시 접근 기록(최근 4줄) ---"
docker logs fug-egress-proxy 2>/dev/null | grep -E "TCP_|NONE" | tail -4
exit $fail
