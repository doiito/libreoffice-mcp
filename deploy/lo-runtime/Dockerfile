# Payload for a LO-enabled minimal Linux guest under Firecracker/KVM.
# This image is a rootfs build input, not the document execution sandbox.
FROM debian@sha256:3783cc01769c7b2b1b83a5c5ad96c815348e28ed7da68e2e3687004faa906251
ARG LIBREOFFICE_VERSION=4:7.4.7-1+deb12u14
ARG DEJAVU_VERSION=2.37-6
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
       libreoffice-writer="${LIBREOFFICE_VERSION}" fonts-dejavu-core="${DEJAVU_VERSION}" \
    && dpkg-query -W -f='${binary:Package}\t${Version}\n' > /usr/share/lomcp-runtime-packages.tsv \
    && rm -rf /var/lib/apt/lists/*
ENV SAL_USE_VCLPLUGIN=svp
ENTRYPOINT ["/usr/bin/soffice"]
