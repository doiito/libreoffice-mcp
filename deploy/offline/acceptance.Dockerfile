# Only the acceptance fixture uses a container. LibreOffice still requires
# Firecracker + KVM and never runs through this fixture.
ARG BASE_IMAGE
FROM ${BASE_IMAGE} AS tools
FROM scratch
COPY --from=tools /bin/busybox /bin/busybox
COPY --from=tools /bin/busybox /bin/sh
COPY --from=tools /lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
ENV PATH=/bin
USER 10000:10000
CMD ["/bin/busybox", "sleep", "900"]
