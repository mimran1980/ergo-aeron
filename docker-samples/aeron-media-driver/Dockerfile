FROM maven:3.8.6-openjdk-18 AS builder

# The Aeron version ergo-aeron bundles; the build scripts pass it from ergo-aeron-src/aeron/version.txt.
ARG AERON_VERSION=1.54.4

WORKDIR /aeron

RUN git clone --depth 1 --branch ${AERON_VERSION} https://github.com/real-logic/aeron.git . && ./gradlew :aeron-all:jar

FROM eclipse-temurin:21

WORKDIR /aeron
COPY --from=builder /aeron/aeron-all/build/libs/aeron-all*.jar /aeron

COPY start.sh /aeron/

# A non-root user, the same as the clients, so they can share the driver's files.
RUN install -d -o 10001 -g 10001 /archive
USER 10001:10001
CMD ["bash", "/aeron/start.sh"]
