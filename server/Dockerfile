FROM rust:1.90-bookworm AS build
WORKDIR /src
# 编译期写入 git 短 SHA，/api/health 的 build 字段就能看出线上跑的是哪次
ARG FNM_BUILD=dev
ENV FNM_BUILD=${FNM_BUILD}
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY web ./web
RUN cargo build --release --locked

FROM debian:bookworm-slim
# ffmpeg 只用来给手机端转 128k AAC（省流），没有就自动降级成直出原始文件
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/fnmusic-server /usr/local/bin/fnmusic-server

# 本地读盘模式：/music 由 compose 把 NAS 的音乐目录挂进来，服务端直接读
# 转码缓存跟着 /data 走（容器重建不丢），默认上限 5 GB，按最久未用淘汰
ENV FNM_PORT=8787 \
    FNM_DB=/data/fnmusic-server.db \
    FNM_MEDIA=/music \
    FNM_TRANSCODE=/data/transcode \
    FNM_TRANSCODE_MAX_MB=5120

VOLUME ["/data"]
EXPOSE 8787
CMD ["fnmusic-server"]
