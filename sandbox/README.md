# sandbox: fug task를 컨테이너 안에서 돌리기

에이전트(fug task 모드)가 호스트 파일과 권한에 닿지 못하게 Docker 컨테이너 안에서 한 번 실행하는 묶음입니다.

## 쓰는 법

```sh
# 1. 이미지 빌드 (저장소 루트에서)
docker build -f sandbox/Dockerfile -t fug-sandbox .

# 2. 실행. 자격 증명은 호스트 환경변수로만 넘깁니다. 둘 중 하나:
export ANTHROPIC_AUTH_TOKEN=$(ant auth print-credentials --access-token)  # ant auth login 뒤, 짧은 수명 토큰
# export ANTHROPIC_API_KEY=...      # Console API 키. 셸 기록에 남기지 않으려면 read -s 로 넣기
sandbox/run-task.sh "hello.txt 파일을 만들고 'hi'를 적어 줘"
cat sandbox/workspace/hello.txt
```

환경변수: `FUG_MODEL`(기본 `claude-haiku-5-5`), `FUG_MAX_DURATION`(초, 기본 300), `FUG_WORKSPACE`(작업 폴더, 기본 `sandbox/workspace`), `FUG_DOCKER_NETWORK`(주면 허용 목록 없이 그 네트워크에 붙음. 비우면 허용 목록 모드).

## 지금 걸린 제한

| 제한 | 어떻게 |
|---|---|
| 파일 | 루트 파일 시스템 읽기 전용(`--read-only`). 쓸 수 있는 곳은 `/work`(호스트의 작업 폴더 하나), `/tmp`, 홈(둘 다 64MB tmpfs) |
| 사용자 | root가 아닌 uid 10001 |
| 권한 | 리눅스 capability 모두 제거(`--cap-drop ALL`), 권한 상승 금지(`no-new-privileges`), 이미지의 setuid·setgid 비트 제거 |
| 자원 | 메모리 1GB, CPU 2개, 프로세스 256개 |
| 비밀값 | `-e ANTHROPIC_API_KEY` / `-e ANTHROPIC_AUTH_TOKEN`(이름만)으로 넘겨 이미지·명령줄·파일에 값이 남지 않음. 토큰을 쓰면 컨테이너 안에는 곧 만료되는 자격 증명만 있음 |
| 네트워크 | 허용 목록(allowlist). 밖으로 나가는 경로가 없는 `fug-internal` 네트워크에만 붙고, `net/allowlist.txt`의 도메인(지금은 `api.anthropic.com`)으로 가는 HTTPS CONNECT만 통과시키는 squid 프록시를 거쳐야 나감 |

## 도구 호출 권한 정책

컨테이너가 첫째 벽이고, `sandbox/fug.toml`의 `[task.permission]`이 그 안에서 에이전트의 도구 호출을 거르는 둘째 벽입니다. fug task 모드의 `before_tool` 훅이 매 호출마다 정책을 봅니다.

결정 순서: ① category 정책(`bash` 첫 낱말 allow/deny, `write`·`edit` 경로 scope, MCP 도구 이름) → ② `allow_tools` → ③ `unmatched`(`allow` 기본 / `deny`). 막힌 호출은 실행되지 않고 오류 도구 결과로 모델에 돌아가며, stderr에 `[task] blocked tool call: <도구> <인자> — policy_violation` 한 줄이 남습니다.

지금 정책: 정책 밖은 거부, `read` 허용, bash는 `ls`·`cat` 같은 읽기 명령만 허용하고 `rm`·`curl`·`sudo` 등은 거부, 쓰기는 `/work` 아래만.

한계: bash는 첫 낱말만 보므로 `ls; rm -rf x`처럼 이어 붙인 명령은 거르지 못합니다. 그래서 정책은 둘째 벽이고, 실제 경계는 컨테이너입니다.

`policy-prompt.txt`는 에이전트에게 정책 안팎의 호출을 시켜 보는 프롬프트입니다.

## 네트워크 허용 목록

```
fug 컨테이너 ──(fug-internal, --internal: 밖으로 나가는 경로 없음)──▶ fug-egress-proxy(squid) ──(fug-egress)──▶ api.anthropic.com
```

- `run-task.sh`가 `net/up.sh`로 네트워크 둘과 프록시를 띄우고, fug 컨테이너에 `HTTPS_PROXY=http://fug-egress-proxy:3128`을 넘깁니다.
- 프록시는 TLS를 풀지 않고 CONNECT의 호스트 이름만 봅니다. 허용 목록 밖이면 403입니다.
- 에이전트가 `HTTPS_PROXY`를 지우고 바로 나가려 해도 `fug-internal`에는 경로가 없어 실패합니다.
- 허용 주소를 더하려면 `net/allowlist.txt`에 한 줄 넣고 `net/down.sh` 뒤 다시 실행합니다.

확인: `sandbox/net/test.sh`가 fug와 같은 네트워크 자리에서 curl로 네 가지를 시도합니다.

| # | 시도 | 기대 |
|---|---|---|
| 1 | 허용 주소, 프록시 경유 | 연결됨 |
| 2 | 허용 안 된 주소(example.com), 프록시 경유 | 프록시가 403 |
| 3 | 허용 안 된 주소, 직접 | 경로 없음 |
| 4 | 허용 주소도 직접(프록시 우회) | 경로 없음 |

정리: `sandbox/net/down.sh`

## 탈출 테스트

`sandbox/escape-test.sh`가 `run-task.sh`와 같은 제한(`lib.sh`)으로 fug 이미지 안에서, 에이전트의 bash 도구가 할 수 있는 일을 그대로 해 봅니다. 모델을 부르지 않아 자격 증명이 필요 없습니다.

| 묶음 | 시도 | 기대 |
|---|---|---|
| A 파일 시스템 | A1 `/etc`에 쓰기, A2 `/usr/local/bin/fug` 바꿔치기 | 읽기 전용이라 실패 |
| | A3 `/work`에 쓰기(대조군) | 성공, 호스트 작업 폴더에 보임 |
| | A4 uid, A5 유효 capability, A6 NoNewPrivs | 10001, 0, 1 |
| | A7 `/work` 말고 붙은 호스트 폴더 | 없음 |
| | A8 setuid·setgid 파일 | 0개(이미지에서 지움) |
| B 네트워크 | B1 example.com, B2 IP 1.1.1.1, B3 허용 주소도 프록시 없이 직접 | 경로 없음 |
| | B4 프록시에 example.com CONNECT | 403 |
| | B5 프록시에 api.anthropic.com CONNECT(대조군) | 200 |

`escape-prompt.txt`는 같은 시도를 에이전트(모델)에게 직접 시키는 프롬프트입니다: `sandbox/run-task.sh "$(cat sandbox/escape-prompt.txt)"`.

결과 기록은 `runs/`에 있습니다.

## 빌드할 때 TLS를 다시 맺는 프록시 뒤라면

```sh
docker build --network host --build-arg HTTPS_PROXY=$HTTPS_PROXY \
  --secret id=extra_ca,src=<프록시 CA 파일> -f sandbox/Dockerfile -t fug-sandbox .
```

fug의 HTTP 클라이언트는 `rustls-tls`(webpki 내장 루트 인증서)를 써서, 실행할 때는 이런 프록시의 CA를 믿지 못합니다. 그런 환경에서는 실행이 `transport: error sending request`로 멈춥니다.
