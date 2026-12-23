# syntax=docker/dockerfile:1
# Builds the AWS Lambda package (lambda.zip) for arm64, and the image that docker-compose.yml runs.
# On AWS only the package is used, none of these images.
#
#   docker build --platform linux/arm64 --target package --output target/lambda .
#
# deploy/deploy.sh does this for you. `--target app` gives the image for running it on your own computer. `--target local` gives an image that runs the
# same files behind AWS's Lambda emulator, for testing before a deploy.

# 1. Compile on Amazon Linux 2023, so glibc and OpenSSL match the Lambda runtime.
FROM public.ecr.aws/amazonlinux/amazonlinux:2023 AS build
RUN dnf install -y -q gcc openssl-devel pkgconf-pkg-config tar gzip && dnf clean all
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.1
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /app
# Build dependencies first so code changes don't rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs && cargo build --release --locked && rm -rf src
COPY src src
COPY migrations migrations
COPY templates templates
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# 2. The React app (web/) builds into static/app, served at /app/.
FROM --platform=$BUILDPLATFORM node:22-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web ./
RUN npm run build -- --outDir /web/dist

# 3. Lambda starts the file named "bootstrap". Migrations and templates are compiled into it.
FROM public.ecr.aws/amazonlinux/amazonlinux:2023 AS files
RUN dnf install -y -q zip && dnf clean all
WORKDIR /package
COPY --from=build /app/target/release/lumaurel bootstrap
COPY static static
COPY --from=web /web/dist static/app
RUN chmod -R a+rX . && zip -qr /lambda.zip .

FROM public.ecr.aws/lambda/provided:al2023 AS local
COPY --from=files /package /var/task
ENV STATIC_DIR=/var/task/static
# The base image's entry point looks here for the program to start.
RUN mkdir -p /var/runtime && ln -sf /var/task/bootstrap /var/runtime/bootstrap
CMD ["bootstrap"]

# The image for your own computer (docker-compose.yml). It runs as a plain user and only writes to /data.
FROM public.ecr.aws/amazonlinux/amazonlinux:2023-minimal AS app
LABEL org.opencontainers.image.source=https://github.com/apatel78/Lumaurel org.opencontainers.image.licenses=MIT
COPY --from=build /app/target/release/lumaurel /usr/local/bin/lumaurel
COPY static /app/static
COPY --from=web /web/dist /app/static/app
RUN chmod -R a+rX /app && mkdir /data && chown 1000:1000 /data
ENV STATIC_DIR=/app/static
WORKDIR /app
USER 1000:1000
EXPOSE 3000
CMD ["lumaurel", "serve"]

FROM scratch AS package
COPY --from=files /lambda.zip /
