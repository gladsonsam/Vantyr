FROM freeradius/freeradius-server:3.2.11-alpine@sha256:3573f5701d8e47d88016f2e306444f4e0b2860a09720a4f17f4cc068fe85c316

# Keep the maintained EAP, TLS and proxy engines. Only Vantyr's closed virtual
# servers are enabled; no sample account or default localhost secret is used.
RUN rm -f /etc/raddb/sites-enabled/default /etc/raddb/sites-enabled/inner-tunnel
COPY eap.conf /etc/raddb/mods-available/eap
COPY sites.conf /etc/raddb/sites-enabled/vantyr
COPY clients.conf /etc/raddb/clients.conf
COPY proxy.conf /etc/raddb/proxy.conf
COPY inner-reply.conf /etc/raddb/mods-available/vantyr_inner_reply
COPY inner-reply-filter /etc/raddb/mods-config/attr_filter/vantyr-inner-reply
RUN ln -s ../mods-available/vantyr_inner_reply /etc/raddb/mods-enabled/vantyr_inner_reply

# Files in /run/vantyr-radius are generated privately by setup. Missing files
# fail startup; the public image's demonstration certificates are never used.
# Shipped configuration is public; generated credentials remain mode0600 in
# the private runtime mount. Remove the upstream demonstration identities.
RUN rm -f /opt/etc/raddb/certs/*.key /opt/etc/raddb/certs/*.pem /opt/etc/raddb/certs/*.p12 /opt/etc/raddb/certs/*.der \
    && chmod -R a+rX /opt/etc/raddb \
    && mkdir -p /opt/var/run/radiusd /opt/var/log/radius \
    && chown -R 10001:10001 /opt/var/run/radiusd /opt/var/log/radius
USER 10001:10001
CMD ["radiusd"]
