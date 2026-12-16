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

환경변수: `FUG_MODEL`(기본 `claude-sonnet-4-5`), `FUG_MAX_DURATION`(초, 기본 300), `FUG_WORKSPACE`(작업 폴더, 기본 `sandbox/workspace`), `FUG_DOCKER_NETWORK`(기본 `bridge`).

## 지금 걸린 제한

| 제한 | 어떻게 |
|---|---|
| 파일 | 루트 파일 시스템 읽기 전용(`--read-only`). 쓸 수 있는 곳은 `/work`(호스트의 작업 폴더 하나), `/tmp`, 홈(둘 다 64MB tmpfs) |
| 사용자 | root가 아닌 uid 10001 |
| 권한 | 리눅스 capability 모두 제거(`--cap-drop ALL`), 권한 상승 금지(`no-new-privileges`) |
| 자원 | 메모리 1GB, CPU 2개, 프로세스 256개 |
| 비밀값 | `-e ANTHROPIC_API_KEY` / `-e ANTHROPIC_AUTH_TOKEN`(이름만)으로 넘겨 이미지·명령줄·파일에 값이 남지 않음. 토큰을 쓰면 컨테이너 안에는 곧 만료되는 자격 증명만 있음 |
| 네트워크 | **아직 제한 없음.** 모델 API 주소만 허용하는 것은 다음 단계 |

## 빌드할 때 TLS를 다시 맺는 프록시 뒤라면

```sh
docker build --network host --build-arg HTTPS_PROXY=$HTTPS_PROXY \
  --secret id=extra_ca,src=<프록시 CA 파일> -f sandbox/Dockerfile -t fug-sandbox .
```

fug의 HTTP 클라이언트는 `rustls-tls`(webpki 내장 루트 인증서)를 써서, 실행할 때는 이런 프록시의 CA를 믿지 못합니다. 그런 환경에서는 실행이 `transport: error sending request`로 멈춥니다.
