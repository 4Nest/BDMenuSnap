# syntax=docker/dockerfile:1

# ---- Stage 1: 编译纯 Rust Linux 无头 + 内嵌 WebUI 二进制 ----
FROM rust:1-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock build.rs ./
COPY assets ./assets
COPY web ./web
COPY src ./src

RUN cargo build --release --locked --no-default-features --features web

# ---- Stage 2: Ubuntu 24.04 运行时（内置 VLC + libbluray-bdj + JRE8 + Xvfb + FFmpeg + BD-J 鼠标补丁）----
FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      ffmpeg \
      optipng \
      vlc-bin \
      vlc-plugin-base \
      vlc-plugin-video-output \
      libvlc5 \
      libbluray2 \
      libbluray-bdj \
      libdvdnav4 \
      libdvdread8 \
      libaacs0 \
      openjdk-8-jdk-headless \
      openjdk-8-jre \
      xvfb \
      libx11-6 \
      libxtst6 \
      python3 \
      fonts-noto-cjk \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /src/target/release/bdmenu-snap /usr/local/bin/bdmenu-snap
COPY patches/bdj_mouse /tmp/bdj_mouse

# 现场编译并注入 BD-J 4K 鼠标增强补丁至容器内 libbluray JAR，随后清理构建临时文件与 JDK
RUN J8=$(ls -d /usr/lib/jvm/java-8-openjdk-* | head -n 1) \
    && python3 /tmp/bdj_mouse/build_patch.py --jar-dir /usr/share/java --jre-dir "$J8" --javac "$J8/bin/javac" \
    && rm -rf /tmp/bdj_mouse \
    && apt-get purge -y --auto-remove openjdk-8-jdk-headless python3 \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /media /shots /app/runtime/bdj_cache /app/runtime/bdj_storage

ENV BDMS_LISTEN="0.0.0.0:8787" \
    BDMS_ROOTS="/media" \
    BDMS_SHOTS_DIR="/shots" \
    BDMS_REGION="A" \
    JAVA_HOME="/usr/lib/jvm/java-8-openjdk-amd64" \
    _JAVA_OPTIONS="-Xms8m -Xmx128m -XX:+UseSerialGC -XX:NewRatio=2 -XX:MaxMetaspaceSize=48m -XX:CompressedClassSpaceSize=32m -XX:ReservedCodeCacheSize=16m -XX:TieredStopAtLevel=1 -XX:CICompilerCount=1 -Xss384k -XX:MinHeapFreeRatio=15 -XX:MaxHeapFreeRatio=35 -Dsun.java2d.d3d=false -Dsun.java2d.noddraw=true -Dsun.java2d.opengl=false -Dhttp.proxyHost=127.0.0.1 -Dhttp.proxyPort=1 -Dhttps.proxyHost=127.0.0.1 -Dhttps.proxyPort=1"

EXPOSE 8787
VOLUME ["/media", "/shots"]

ENTRYPOINT ["bdmenu-snap", "--web"]
