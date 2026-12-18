# Copy only the public Java runtime/toolchain from the local trusted image.
# No IdentityBench executable, source tree, fixture data, or operator artifacts.
ARG NATIVE_IMAGE=identitybench-v6-public-dev:isolation
FROM ${NATIVE_IMAGE} AS jdk
FROM debian:bookworm-slim
COPY --from=jdk /usr/lib/jvm /usr/lib/jvm
COPY --from=jdk /etc/java-17-openjdk /etc/java-17-openjdk
COPY --from=jdk /etc/ssl/certs /etc/ssl/certs
RUN java_bin="$(find /usr/lib/jvm -path '*/bin/java' -type f | head -n 1)" && \
    javac_bin="$(find /usr/lib/jvm -path '*/bin/javac' -type f | head -n 1)" && \
    test -n "$java_bin" && test -n "$javac_bin" && \
    ln -s "$java_bin" /usr/local/bin/java && ln -s "$javac_bin" /usr/local/bin/javac && \
    java -version && javac -version
ENV HOME=/nonexistent TMPDIR=/tmp
USER 65531:65531
WORKDIR /tmp
