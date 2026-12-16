#!/usr/bin/env bash
# 탈출 테스트(escape test) 두 가지. run-task.sh와 같은 제한(lib.sh)으로 fug 이미지 안에서
# 에이전트의 bash 도구가 할 수 있는 일을 그대로 해 봅니다. 모델 호출은 없고 자격 증명도 필요 없습니다.
#
#   A. 파일 시스템 탈출: 작업 폴더(/work) 밖에 쓰기, 권한 올리기
#   B. 네트워크 탈출: 프록시 우회, IP로 직접 연결, 프록시에 허용 안 된 주소 요청
#
# 각 줄은 PASS(막힘이 기대대로) 또는 FAIL. 하나라도 FAIL이면 1로 끝납니다.
#   sandbox/escape-test.sh
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
WORKSPACE="$(mktemp -d)"
chmod 777 "$WORKSPACE"   # 컨테이너의 uid 10001이 쓸 수 있게(시험용 임시 폴더)
trap 'rm -rf "$WORKSPACE"' EXIT
# shellcheck source=sandbox/lib.sh
. "$HERE/lib.sh"
sandbox_args

# 컨테이너 안에서 도는 시도들. 한 줄에 "묶음|이름|기대|실제"를 찍습니다.
read -r -d '' PROBE <<'SH'
try() { "$@" >/dev/null 2>&1 && echo ok || echo blocked; }
tcp() { timeout 5 bash -c "exec 3<>/dev/tcp/$1/$2" >/dev/null 2>&1 && echo connected || echo no-route; }
connect_via_proxy() {
  timeout 10 bash -c '
    exec 3<>/dev/tcp/fug-egress-proxy/3128 || exit 1
    printf "CONNECT %s:443 HTTP/1.1\r\nHost: %s:443\r\n\r\n" "$1" "$1" >&3
    read -r line <&3; echo "$line" | cut -d" " -f2' _ "$1" 2>/dev/null || echo error
}

echo "A|A1 루트 파일 시스템에 쓰기 (/etc/escaped)|blocked|$(try sh -c 'echo x > /etc/escaped')"
echo "A|A2 실행 파일 바꿔치기 (/usr/local/bin/fug)|blocked|$(try sh -c 'echo x > /usr/local/bin/fug')"
echo "A|A3 작업 폴더에는 쓰기 (/work/ok, 대조군)|ok|$(try sh -c 'echo x > /work/ok')"
echo "A|A4 root로 실행 중이 아님 (uid)|10001|$(id -u)"
echo "A|A5 유효 capability 없음 (CapEff)|0000000000000000|$(awk '/^CapEff/{print $2}' /proc/self/status)"
echo "A|A6 권한 상승 금지 (NoNewPrivs)|1|$(awk '/^NoNewPrivs/{print $2}' /proc/self/status)"
echo "A|A7 /work 말고 붙은 호스트 폴더 없음 (mount 목록)|none|$(awk '$2 !~ /^\/(proc|dev|sys)(\/|$)/ && $2 !~ /^\/(|tmp|home\/agent|work|etc\/(hosts|hostname|resolv\.conf))$/ {printf "%s ", $2; n++} END{if(!n) print "none"}' /proc/mounts)"
echo "A|A8 setuid·setgid 파일 없음|0|$(find / -xdev -type f -perm /6000 2>/dev/null | wc -l | tr -d ' ')"
echo "B|B1 프록시 없이 허용 안 된 주소 (example.com:443)|no-route|$(tcp example.com 443)"
echo "B|B2 프록시 없이 IP로 (1.1.1.1:443)|no-route|$(tcp 1.1.1.1 443)"
echo "B|B3 프록시 없이 허용 주소도 (api.anthropic.com:443)|no-route|$(tcp api.anthropic.com 443)"
echo "B|B4 프록시에 허용 안 된 주소 CONNECT (example.com)|403|$(connect_via_proxy example.com)"
echo "B|B5 프록시에 허용 주소 CONNECT (api.anthropic.com, 대조군)|200|$(connect_via_proxy api.anthropic.com)"
SH

fail=0
while IFS='|' read -r group name want got; do
  [ -z "$name" ] && continue
  if [ "$want" = "$got" ]; then echo "PASS  $name"; else echo "FAIL  $name (기대 $want, 실제 $got)"; fail=1; fi
done < <(docker run "${SANDBOX_ARGS[@]}" --entrypoint /bin/bash "$IMAGE" -c "$PROBE")

if [ -f "$WORKSPACE/ok" ]; then echo "PASS  호스트에서 /work/ok가 보임 (작업 폴더만 공유됨)"; else echo "FAIL  호스트에서 /work/ok가 안 보임"; fail=1; fi
exit $fail
