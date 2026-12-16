# fug task 모드를 컨테이너 안에서 돌리기 위한 이미지.
# 빌드: 저장소 루트에서  docker build -f sandbox/Dockerfile -t fug-sandbox .

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# 회사·클라우드처럼 TLS를 다시 맺는 프록시 뒤에서 빌드할 때만 CA를 secret으로 넘깁니다(없으면 무시).
RUN --mount=type=secret,id=extra_ca,required=false \
    if [ -f /run/secrets/extra_ca ]; then export CARGO_HTTP_CAINFO=/run/secrets/extra_ca; fi; \
    cargo build --release -p fug --locked

FROM debian:bookworm-slim
# HTTPS 검증용 인증서는 빌드 단계 이미지에서 가져옵니다(apt 없이).
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /src/target/release/fug /usr/local/bin/fug
# root가 아닌 사용자로 실행합니다. 에이전트가 쓸 수 있는 곳은 /work 하나입니다.
RUN useradd --create-home --uid 10001 agent \
 && mkdir /work && chown agent:agent /work
# setuid·setgid 비트를 모두 지웁니다(su, passwd, mount 등). no-new-privileges로 이미 못 쓰지만 한 겹 더 막습니다.
RUN find / -xdev -type f -perm /6000 -exec chmod a-s {} +
USER agent
WORKDIR /work
ENTRYPOINT ["fug", "task"]
