ARG BUILD_JOBS=2
ARG UBUNTU=ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
ARG RUST=rust:1.100-bookworm@sha256:06c6f058ead65e977c85a8efe6896e543d0785db44c185831733b58ec74084cd
ARG NODE=node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202

ARG PDFIUM_VERSION=7947
ARG PDFIUM_SHA256_ARM64=4af22363364962975d823979d07769581a4ca5d9a0d4a4117a06e5bb6d2c8e2d
ARG PDFIUM_SHA256_X64=f73d69d309fe1f33cc7269dcc99be31ec44e1cf608e31d7e2fcc6545fc2f9323
ARG POPPLER_VERSION=26.07.0
ARG POPPLER_SHA256=304832f48f8a47fdca90c6b6d1f684e68f37c10c9a0726f345f4ca9df4ca01e2
ARG MUPDF_VERSION=1.28.0
ARG MUPDF_SHA256=21c7f064903154f1c3a7458bee81f130fc36f9b5147ea13328f9980e02d2dea2
ARG GHOSTSCRIPT_VERSION=10.07.1
ARG GHOSTSCRIPT_TAG=gs10071
ARG GHOSTSCRIPT_SHA256=2fc74362f9be6fae1b0a65d38fdcfd4f0b518cc3b07c5581fb661eb4d2e15251
ARG PDFBOX_VERSION=3.0.8
ARG PDFBOX_SHA256=f6b3a80c39747ff0ef5d06708bc03882152403de58dbef4a1fbffbee568eceb1
ARG JAI_IMAGEIO_VERSION=1.4.0
ARG JAI_IMAGEIO_CORE_SHA256=8ad3c68e9efffb10ac87ff8bc589adf64b04a729c5194c079efd0643607fd72a
ARG JAI_IMAGEIO_JPEG2000_SHA256=07fb6e3a3040122b846c5e52520033175c3251e2ec8830df82f87cb21f388bb1
ARG SERENITY_COMMIT=e22c1f2df8bdf7dc3ff6f39460d72aaf0c8bbaa5
ARG ADOBE_ICC_SHA256=92043b7c3ca5a25a0f6975d0cdc57db60a67dcb9ebdfb15b16267311beb58f94

FROM ${UBUNTU} AS base

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libfreetype6 \
    libjpeg62 \
    libpng16-16t64 \
    libtiff6 \
    libopenjp2-7 \
    libfontconfig1 \
    liblcms2-2 \
    poppler-data \
    && rm -rf /var/lib/apt/lists/*

FROM --platform=$BUILDPLATFORM ${UBUNTU} AS source-download-base

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    xz-utils \
    && rm -rf /var/lib/apt/lists/*

FROM source-download-base AS pdfium-source

ARG TARGETARCH
ARG PDFIUM_VERSION
ARG PDFIUM_SHA256_ARM64
ARG PDFIUM_SHA256_X64
RUN if [ "$TARGETARCH" = "arm64" ]; then arch=arm64; sha="$PDFIUM_SHA256_ARM64"; else arch=x64; sha="$PDFIUM_SHA256_X64"; fi && \
    curl -fL -o /tmp/pdfium.tgz \
    "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F${PDFIUM_VERSION}/pdfium-linux-${arch}.tgz" && \
    echo "$sha  /tmp/pdfium.tgz" | sha256sum -c - && \
    mkdir -p /opt/pdfium && \
    tar -xzf /tmp/pdfium.tgz -C /opt/pdfium && \
    rm /tmp/pdfium.tgz

FROM ${RUST} AS rust-build

COPY --from=pdfium-source /opt/pdfium /opt/pdfium

FROM rust-build AS pdfium

ARG BUILD_JOBS
WORKDIR /build/pdfium
COPY src/pdfium/Cargo.toml ./
COPY Cargo.lock ./
COPY src/pdfium/src ./src

RUN cp /opt/pdfium/lib/libpdfium.so /usr/lib/ && ldconfig
RUN cargo build --release -j "$BUILD_JOBS"

FROM rust-build AS server

ARG BUILD_JOBS
WORKDIR /build/server
COPY src/protocol.rs /build/protocol.rs
COPY src/server/Cargo.toml ./
COPY src/server/src ./src
RUN cargo build --release -j "$BUILD_JOBS"

FROM source-download-base AS poppler-source

ARG POPPLER_VERSION
ARG POPPLER_SHA256
WORKDIR /build
RUN curl -fL -o poppler.tar.xz \
    "https://poppler.freedesktop.org/poppler-${POPPLER_VERSION}.tar.xz" \
    && echo "$POPPLER_SHA256  poppler.tar.xz" | sha256sum -c - \
    && tar -xf poppler.tar.xz \
    && mv "poppler-${POPPLER_VERSION}" poppler \
    && rm poppler.tar.xz

FROM base AS poppler-build

ARG BUILD_JOBS
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    cmake \
    pkg-config \
    libboost-dev \
    libfontconfig1-dev \
    libfreetype6-dev \
    libjpeg-dev \
    liblcms2-dev \
    libopenjp2-7-dev \
    libpng-dev \
    libtiff-dev \
    zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

COPY --from=poppler-source /build/poppler /build/poppler

WORKDIR /build/poppler
RUN cmake -S . -B build \
    -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_SHARED_LIBS=OFF \
    -DBUILD_GTK_TESTS=OFF \
    -DBUILD_QT5_TESTS=OFF \
    -DBUILD_QT6_TESTS=OFF \
    -DBUILD_CPP_TESTS=OFF \
    -DBUILD_MANUAL_TESTS=OFF \
    -DENABLE_CPP=OFF \
    -DENABLE_GLIB=OFF \
    -DENABLE_QT5=OFF \
    -DENABLE_QT6=OFF \
    -DENABLE_LIBCURL=OFF \
    -DENABLE_NSS3=OFF \
    -DENABLE_GPGME=OFF \
    && cmake --build build --target pdftoppm -j"$BUILD_JOBS"

FROM source-download-base AS mupdf-source

ARG MUPDF_VERSION
ARG MUPDF_SHA256
WORKDIR /build
RUN curl -fL -o mupdf.tar.gz \
    "https://mupdf.com/downloads/archive/mupdf-${MUPDF_VERSION}-source.tar.gz" \
    && echo "$MUPDF_SHA256  mupdf.tar.gz" | sha256sum -c - \
    && tar -xzf mupdf.tar.gz \
    && mv "mupdf-${MUPDF_VERSION}-source" mupdf \
    && rm mupdf.tar.gz

FROM base AS mupdf-build

ARG BUILD_JOBS
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    libfreetype6-dev \
    libjpeg-dev \
    libharfbuzz-dev \
    zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*

COPY --from=mupdf-source /build/mupdf /build/mupdf

WORKDIR /build/mupdf
RUN make HAVE_X11=no HAVE_GLUT=no -j"$BUILD_JOBS"

FROM source-download-base AS ghostscript-source

ARG GHOSTSCRIPT_VERSION
ARG GHOSTSCRIPT_TAG
ARG GHOSTSCRIPT_SHA256
WORKDIR /build
RUN curl -fL -o gs.tar.gz \
    "https://github.com/ArtifexSoftware/ghostpdl-downloads/releases/download/${GHOSTSCRIPT_TAG}/ghostscript-${GHOSTSCRIPT_VERSION}.tar.gz" \
    && echo "$GHOSTSCRIPT_SHA256  gs.tar.gz" | sha256sum -c - \
    && tar -xzf gs.tar.gz \
    && mv "ghostscript-${GHOSTSCRIPT_VERSION}" ghostscript \
    && rm gs.tar.gz

FROM base AS ghostscript-build

ARG BUILD_JOBS
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    libfreetype6-dev \
    libjpeg-dev \
    libpng-dev \
    libtiff-dev \
    && rm -rf /var/lib/apt/lists/*

COPY --from=ghostscript-source /build/ghostscript /build/ghostscript

WORKDIR /build/ghostscript
RUN ./configure && make -j"$BUILD_JOBS"

FROM ${NODE} AS pdfjs

WORKDIR /opt/pdfjs
COPY src/pdfjs/package.json src/pdfjs/package-lock.json* ./
RUN npm ci --ignore-scripts
COPY src/pdfjs/pdfjs_render.mjs ./

FROM base AS pdfbox-download

RUN apt-get update && apt-get install -y --no-install-recommends curl default-jdk-headless \
    && rm -rf /var/lib/apt/lists/*
ARG PDFBOX_VERSION
ARG PDFBOX_SHA256
ARG JAI_IMAGEIO_VERSION
ARG JAI_IMAGEIO_CORE_SHA256
ARG JAI_IMAGEIO_JPEG2000_SHA256
RUN curl -fL -o /tmp/pdfbox.jar \
    "https://archive.apache.org/dist/pdfbox/${PDFBOX_VERSION}/pdfbox-app-${PDFBOX_VERSION}.jar" && \
    curl -fL -o /tmp/jai-imageio-core.jar \
    "https://repo1.maven.org/maven2/com/github/jai-imageio/jai-imageio-core/${JAI_IMAGEIO_VERSION}/jai-imageio-core-${JAI_IMAGEIO_VERSION}.jar" && \
    curl -fL -o /tmp/jai-imageio-jpeg2000.jar \
    "https://repo1.maven.org/maven2/com/github/jai-imageio/jai-imageio-jpeg2000/${JAI_IMAGEIO_VERSION}/jai-imageio-jpeg2000-${JAI_IMAGEIO_VERSION}.jar" && \
    printf '%s  %s\n' \
        "$PDFBOX_SHA256" /tmp/pdfbox.jar \
        "$JAI_IMAGEIO_CORE_SHA256" /tmp/jai-imageio-core.jar \
        "$JAI_IMAGEIO_JPEG2000_SHA256" /tmp/jai-imageio-jpeg2000.jar \
        | sha256sum -c -

COPY src/pdfbox/PdfboxWorker.java /build/pdfbox/PdfboxWorker.java
RUN javac -cp /tmp/pdfbox.jar -d /build/pdfbox/classes /build/pdfbox/PdfboxWorker.java

FROM source-download-base AS adobe-icc-download

ARG ADOBE_ICC_SHA256
RUN curl -fL -o /tmp/adobe-icc-profiles.zip \
    "https://download.adobe.com/pub/adobe/iccprofiles/win/AdobeICCProfilesCS4Win_end-user.zip" \
    && echo "$ADOBE_ICC_SHA256  /tmp/adobe-icc-profiles.zip" | sha256sum -c -

FROM ${UBUNTU} AS lagom-build

ARG BUILD_JOBS
ARG SERENITY_COMMIT
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    cmake \
    git \
    ninja-build \
    pkg-config \
    clang \
    libgl1-mesa-dev \
    libpulse-dev \
    libssl-dev \
    ca-certificates \
    unzip \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
RUN git init serenity \
    && cd serenity \
    && git remote add origin https://github.com/SerenityOS/serenity.git \
    && git fetch --depth 1 origin "$SERENITY_COMMIT" \
    && git checkout --detach FETCH_HEAD

COPY docker/serenity-scale.patch /tmp/serenity-scale.patch
RUN cd serenity && git apply /tmp/serenity-scale.patch
COPY --from=adobe-icc-download /tmp/adobe-icc-profiles.zip /build/serenity/Build/caches/AdobeICCProfiles/adobe-icc-profiles.zip

WORKDIR /build/serenity/Build/lagom
RUN cmake -GNinja -S /build/serenity/Meta/Lagom -B . \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_C_COMPILER=clang \
    -DCMAKE_CXX_COMPILER=clang++ \
    -DBUILD_LAGOM=ON \
    -DBUILD_SHARED_LIBS=OFF \
    -DENABLE_LAGOM_LIBWEB=OFF \
    -DENABLE_LAGOM_LADYBIRD=OFF \
    -DENABLE_COMMONMARK_SPEC_DOWNLOAD=OFF
RUN ninja -j "$BUILD_JOBS" pdf

FROM base AS final

RUN apt-get update && apt-get install -y --no-install-recommends \
    default-jre-headless \
    fontconfig \
    fonts-dejavu-core \
    fonts-noto-cjk \
    fonts-urw-base35 \
    && rm -rf /var/lib/apt/lists/* \
    && fc-cache -f

COPY --from=pdfjs /usr/local/bin/node /usr/local/bin/node

RUN mkdir -p /opt/bin

COPY --from=server /build/server/target/release/sitro-server /opt/bin/sitro-server
COPY --from=pdfium /build/pdfium/target/release/pdfium /opt/bin/pdfium
COPY --from=pdfium /usr/lib/libpdfium.so /usr/lib/libpdfium.so
COPY --from=poppler-build /build/poppler/build/utils/pdftoppm /opt/bin/pdftoppm
COPY --from=mupdf-build /build/mupdf/build/release/mutool /opt/bin/mutool
COPY --from=ghostscript-build /build/ghostscript/bin/gs /opt/bin/gs
COPY --from=ghostscript-build /build/ghostscript/Resource /opt/ghostscript/Resource
COPY --from=ghostscript-build /build/ghostscript/iccprofiles /opt/ghostscript/iccprofiles
COPY --from=pdfjs /opt/pdfjs /opt/pdfjs
COPY --from=pdfbox-download /tmp/pdfbox.jar /opt/pdfbox/pdfbox.jar
COPY --from=pdfbox-download /tmp/jai-imageio-core.jar /opt/pdfbox/jai-imageio-core.jar
COPY --from=pdfbox-download /tmp/jai-imageio-jpeg2000.jar /opt/pdfbox/jai-imageio-jpeg2000.jar
COPY --from=pdfbox-download /build/pdfbox/classes/PdfboxWorker.class /opt/pdfbox/PdfboxWorker.class
COPY --from=lagom-build /build/serenity/Build/lagom/bin/pdf /opt/bin/serenity-pdf
COPY --from=lagom-build /build/serenity/Build/lagom/Root/res /opt/serenity/res

RUN ldconfig

ARG PDFIUM_VERSION
ARG POPPLER_VERSION
ARG MUPDF_VERSION
ARG GHOSTSCRIPT_VERSION
ARG PDFBOX_VERSION
ARG SERENITY_COMMIT
RUN mkdir -p /opt/sitro && { \
        echo "pdfium chromium/${PDFIUM_VERSION}"; \
        echo "mupdf ${MUPDF_VERSION}"; \
        echo "poppler ${POPPLER_VERSION}"; \
        echo "ghostscript ${GHOSTSCRIPT_VERSION}"; \
        echo "pdfbox ${PDFBOX_VERSION}"; \
        echo "pdfjs $(node -p 'require("/opt/pdfjs/node_modules/pdfjs-dist/package.json").version')"; \
        echo "serenity ${SERENITY_COMMIT}"; \
        echo "java $(java -version 2>&1 | head -n 1)"; \
        echo "node $(node --version)"; \
    } > /opt/sitro/versions.txt

ENV GS_LIB=/opt/ghostscript/Resource/Init:/opt/ghostscript/Resource/Font:/opt/ghostscript/iccprofiles
ENV PATH="/opt/bin:${PATH}"

RUN useradd --system --create-home --uid 10001 sitro
USER sitro

LABEL org.opencontainers.image.title="sitro-backends" \
    org.opencontainers.image.description="The PDF rendering backends used by sitro" \
    org.opencontainers.image.source="https://github.com/LaurenzV/sitro"

ENTRYPOINT ["/opt/bin/sitro-server"]
