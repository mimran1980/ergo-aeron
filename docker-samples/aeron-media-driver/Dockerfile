FROM eclipse-temurin:21

# The Aeron version ergo-aeron bundles; the build scripts pass it from ergo-aeron-src/aeron/version.txt.
# aeron-all.sha256 must name the same version.
ARG AERON_VERSION=1.54.4

WORKDIR /aeron

COPY aeron-all.sha256 start.sh /aeron/
RUN curl -fsSLO --retry 5 --retry-all-errors \
        https://repo1.maven.org/maven2/io/aeron/aeron-all/${AERON_VERSION}/aeron-all-${AERON_VERSION}.jar \
    && sha256sum -c aeron-all.sha256

# A non-root user, the same as the clients, so they can share the driver's files.
RUN install -d -o 10001 -g 10001 /archive
USER 10001:10001
CMD ["bash", "/aeron/start.sh"]
