# Perl with the judge and the modules that the scored projects need.
# docker build --build-arg MODULES="Moo ..." -t freecg-perl .
FROM perl@sha256:b4d45eeb88baa3e4f9d59bee90f2e6e88950cd5595f993ea93a68362fe3316d7
ARG MODULES
COPY Judge.xs Judge.pm Makefile.PL /build/
RUN cd /build && perl Makefile.PL && make && make install
RUN cpanm --notest $MODULES
